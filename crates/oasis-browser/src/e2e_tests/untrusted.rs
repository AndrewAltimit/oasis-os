//! What a page must not get out of the script, form and history APIs: an
//! address that is not its own, the user's private text, or typing and
//! clicks meant for something that is gone.

use std::time::{Duration, Instant};

use oasis_types::input::{Button, InputEvent, Key, Modifiers};

use super::harness::{Reply, Session, TestServer, form_pairs};
use crate::test_utils::{DrawCall, MockBackend};

fn html(body: &str) -> Reply {
    Reply::html(format!("<html><body>{body}</body></html>"))
}

/// A page at `/`, and what is sent anywhere else as text.
fn serve(body: &'static str) -> (TestServer, Session) {
    let server = start(body);
    let mut s = Session::new();
    s.open(&server.url("/"));
    (server, s)
}

/// [`serve`] for a page whose timers never stop: it is ready when it
/// shows `needle`.
fn serve_unsettled(body: &'static str, needle: &str) -> (TestServer, Session) {
    let server = start(body);
    let mut s = Session::new();
    s.open_unsettled(&server.url("/"), needle);
    (server, s)
}

fn start(body: &'static str) -> TestServer {
    TestServer::start(move |req| match req.path() {
        "/" => html(body),
        path => html(&format!("<p>at:{path}</p>")),
    })
}

/// What the browser's own bars show.
fn chrome_text(s: &Session) -> String {
    let mut backend = MockBackend::new();
    s.browser.paint_chrome(&mut backend).unwrap();
    let text = backend.calls.iter().filter_map(|c| match c {
        DrawCall::DrawText { text, .. } => Some(text.as_str()),
        _ => None,
    });
    text.collect::<Vec<_>>().join(" ")
}

#[test]
fn the_address_shown_is_of_the_page_shown() {
    // A server that takes its time: the page before stays on the screen.
    let slow = TestServer::start_on("localhost", |_| {
        std::thread::sleep(Duration::from_millis(1500));
        html("arrived")
    });
    let target = slow.url("/bank");
    let server = TestServer::start(move |_| {
        html(&format!(
            "<p>Password?</p><button id=b onclick=\"location='{target}'\">Go</button>"
        ))
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    let (x, y) = s.element_center("b");
    let click = InputEvent::PointerClick { x, y };
    s.browser.handle_input(&click, &s.vfs);
    s.browser.tick(&s.vfs);
    assert!(s.browser.loading_url().is_some_and(|u| u.contains("/bank")));
    let shown = chrome_text(&s);
    assert!(!shown.contains("/bank"), "{shown}");
    // What the user asks for is shown at once.
    s.browser.navigate_to(&slow.url("/typed"), &s.vfs);
    let shown = chrome_text(&s);
    assert!(shown.contains("/typed"), "{shown}");
}

#[test]
fn push_state_cannot_dress_up_or_bloat_the_address() {
    let (_server, mut s) = serve(
        "<p id=o>-</p><script>\
         var out = [];\
         function to(u) { try { history.pushState(0, '', u); out.push('ok'); }\
           catch (e) { out.push(e.name); } }\
         to(location.href.replace('://', '://www.bank.example@'));\
         to('/' + 'x'.repeat(5e6));\
         to('//other.example/');\
         to('/fine');\
         document.getElementById('o').textContent = out.join();</script>",
    );
    s.settle();
    s.assert_shows("SecurityError,SecurityError,SecurityError,ok");
    assert!(s.url().ends_with("/fine"), "{}", s.url());
}

/// History and the list of visited links are not part of the scripts' heap.
#[test]
fn addresses_of_scripts_are_bounded() {
    // The third call is after one with a long address.
    let (_server, s) = serve_unsettled(
        "<p id=o>-</p><script>var n = 0; setInterval(function() {\
         if (n == 2) document.getElementById('o').textContent = 'third';\
         location.hash = n++ ? 'x'.repeat(4e6) : 'short'; }, 1);</script>",
        "third",
    );
    assert!(s.url().ends_with("#short"), "{} bytes", s.url().len());
}

/// `innerHTML` in a handler: the new elements can have the places of the
/// old ones in the document.
#[test]
fn a_click_is_not_for_what_replaced_its_element() {
    let (server, mut s) = serve(
        "<form action=/sent><div id=d><input type=button id=b value=Show onclick=\"\
         document.getElementById('d').innerHTML = \
         '<button id=b>Delete everything</button>'\"></div></form>",
    );
    s.click_element("b");
    s.assert_shows("Delete everything");
    assert!(server.requests_to("/sent").is_empty());
    s.click_element("b");
    s.assert_shows("at:/sent");
}

#[test]
fn a_field_that_replaced_the_focused_element_can_be_typed_in() {
    let (_server, mut s) = serve(
        "<div id=d><input type=button id=b onclick=\"var d = document.getElementById('d');\
         d.innerHTML = '<input id=i>'; d.firstChild.focus()\"></div>\
         <p id=o>-</p><button id=r onclick=\"document.getElementById('o').textContent = \
         'got:' + document.getElementById('i').value\">Read</button>",
    );
    s.click_element("b");
    s.type_str("hello");
    s.click_element("r");
    s.assert_shows("got:hello");
}

#[test]
fn a_removed_field_takes_no_more_typing() {
    let (server, mut s) = serve(
        "<form id=f action=/sent><input id=i name=q></form><script>\
         var i = document.getElementById('i');\
         i.oninput = function() { document.getElementById('f').remove(); };</script>",
    );
    s.click_element("i");
    s.type_str("abc");
    assert!(!s.browser.accepts_text());
    s.press(Button::Confirm);
    assert!(server.requests_to("/sent").is_empty());
}

#[test]
fn keys_do_not_go_to_the_list_of_a_removed_select() {
    let (_server, mut s) = serve(
        "<div id=d><select id=s><option>one<option>two</select></div>\
         <div style='height:3000px'>x</div><script>\
         document.getElementById('s').onclick = function() { setTimeout(function() {\
           document.getElementById('d').innerHTML = 'gone'; }, 50); };</script>",
    );
    s.click_element("s");
    s.wait_for("gone");
    s.key(Key::PageDown, Modifiers::NONE);
    assert!(s.browser.scroll().scroll_y > 0);
}

/// Neither `focus()` nor a listener gets at what is typed in the URL bar,
/// and what is in a password field is not found on the page.
#[test]
fn the_browsers_own_bars_are_not_for_the_page() {
    // "ready-" is written last: the listener and the timer are in place.
    let (_server, mut s) = serve_unsettled(
        "<input id=i><input type=password value=hunter2><p id=o></p><script>\
         document.addEventListener('keydown', function(e) {\
           document.getElementById('o').textContent += e.key; });\
         setInterval(function() { document.getElementById('i').focus(); }, 1);\
         document.getElementById('o').textContent = 'ready-';</script>",
        "ready-",
    );
    s.browser.focus_url_bar();
    for c in "secret".chars() {
        s.browser.tick(&s.vfs);
        std::thread::sleep(Duration::from_millis(3));
        s.browser.handle_input(&InputEvent::TextInput(c), &s.vfs);
    }
    assert_eq!(s.browser.copy(false).as_deref(), Some("secret"));
    s.browser.open_find();
    s.browser.paste("hunter");
    s.browser.tick(&s.vfs);
    assert!(s.browser.find.as_ref().unwrap().matches.is_empty());
    s.snapshot();
    assert!(!s.shows("-s"), "{}", s.content_text());
    assert_eq!(text_of(&s, "i"), "");
}

fn text_of(s: &Session, id: &str) -> String {
    let doc = s.browser.document.as_ref().unwrap();
    crate::forms::controls::value(doc, doc.get_element_by_id(id).unwrap())
}

#[test]
fn a_password_is_not_copied_when_its_field_is_hidden() {
    let (_server, mut s) =
        serve("<input type=password id=p oninput=\"this.style.display = 'none'\">");
    s.click_element("p");
    s.type_str("hunter2");
    assert_eq!(s.browser.copy(false), None);
}

#[test]
fn a_path_typed_in_the_url_bar_is_sent_nowhere() {
    let (server, mut s) = serve("page");
    s.browser.config.features.search_url = server.url("/search?q=%s");
    let before = server.requests().len();
    for path in ["C:\\Users\\me\\secret plan.txt", "~/secret.txt"] {
        s.browser.focus_url_bar();
        s.type_str(path);
        s.press(Button::Confirm);
        s.assert_shows_status("no access");
        s.assert_shows("page");
    }
    assert_eq!(server.requests().len(), before);
}

#[test]
fn a_long_paste_into_a_short_field_is_quick() {
    let (_server, mut s) = serve("<input id=i maxlength=10 autofocus>");
    let start = Instant::now();
    s.browser.paste(&"\u{e9}".repeat(200_000));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(s.browser.copy(false).unwrap().chars().count(), 10);
}

#[test]
fn forms_go_only_where_a_browser_goes() {
    for action in ["javascript:document.title='x'", "mailto:a@b.test"] {
        let page = format!("<form action=\"{action}\"><button id=b>Send</button></form>");
        let server = TestServer::start(move |_| html(&page));
        let mut s = Session::new();
        s.open(&server.url("/"));
        s.click_element("b");
        s.assert_shows("Send");
        assert_eq!(s.url(), server.url("/"), "{action}");
    }
}

#[test]
fn requests_can_be_aborted_and_made_again() {
    let (_server, mut s) = serve(
        "<p id=o>-</p><script>var x = new XMLHttpRequest(), log = [];\
         x.onload = function() { log.push('load ' + x.responseText.indexOf('at:/b')); };\
         x.onabort = function() { log.push('abort'); };\
         x.open('GET', '/a'); x.send(); x.abort();\
         x.open('GET', '/b'); x.send();\
         setTimeout(function() { document.getElementById('o').textContent = log.join(); }, 50);\
         </script>",
    );
    s.wait_for("abort,load");
    assert!(!s.shows("load -1"), "{}", s.content_text());
}

#[test]
fn requests_are_relative_to_the_address_after_push_state() {
    let (server, mut s) = serve(
        "<script>history.pushState(0, '', '/deep/page'); fetch('data');\
         var x = new XMLHttpRequest(); x.open('GET', 'xhr'); x.send();</script>",
    );
    s.settle();
    assert_eq!(server.requests_to("/deep/data").len(), 1);
    assert_eq!(server.requests_to("/deep/xhr").len(), 1);
}

#[test]
fn links_and_forms_are_relative_to_the_base_of_the_page() {
    let server = TestServer::start(|req| match req.path() {
        "/" => Reply::html(
            "<html><head><base href=/sub/></head><body><a href=page>Link</a>\
             <form action=form><button id=b name=a value=1>Send</button></form></body></html>",
        ),
        path => html(&format!("<p>at:{path}</p>")),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.click_text("Link");
    s.assert_shows("at:/sub/page");
    s.open(&server.url("/"));
    s.click_element("b");
    s.assert_shows("at:/sub/form");
}

#[test]
fn going_back_over_pushed_entries_restores_scroll_and_state() {
    let (_server, mut s) = serve(
        "<p id=o>-</p><div style='height:3000px'>x</div><script>\
         onpopstate = function(e) { document.title = 'state ' + JSON.stringify(e.state); };\
         function go() { history.pushState({n: 1}, '', '/one'); scrollTo(0, 0); }</script>\
         <button id=b onclick=\"go()\">Go</button><div style='height:3000px'>y</div>",
    );
    s.browser.scroll.scroll_to(2800);
    s.settle();
    let before = s.browser.scroll().scroll_y;
    s.click_element("b");
    assert_eq!(s.browser.scroll().scroll_y, 0);
    s.press(Button::Cancel);
    assert_eq!(s.browser.scroll().scroll_y, before);
    assert_eq!(s.browser.nav.current_title(), Some("state null"));
    s.browser.go_forward(&s.vfs);
    s.settle();
    assert_eq!(s.browser.nav.current_title(), Some("state {\"n\":1}"));
}

/// The caret and editing go by characters in the order they are stored,
/// also in right-to-left text; what is sent is what was typed.
#[test]
fn text_of_any_script_is_edited_and_sent() {
    let (server, mut s) = serve("<form action=/sent><input id=i name=q maxlength=6></form>");
    s.click_element("i");
    s.type_str("\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
    s.key(Key::Left, Modifiers::NONE);
    s.key(Key::Backspace, Modifiers::NONE);
    s.type_str("\u{1f600}x");
    s.press(Button::Confirm);
    let sent = server.requests_to("/sent");
    let pairs = form_pairs(sent[0].query().unwrap());
    assert_eq!(pairs[0].1, "\u{5e9}\u{5dc}\u{1f600}x\u{5dd}");
}

/// One handler that does many expensive things in the host.
#[test]
fn expensive_host_calls_are_within_the_watchdogs_reach() {
    let rows = "<p class=a>x</p>".repeat(20_000);
    let page = format!(
        "<button id=b onclick=\"for (;;) document.querySelectorAll('p:nth-child(odd) ~ .b')\">\
         Go</button>{rows}"
    );
    let server = TestServer::start(move |_| html(&page));
    let mut s = Session::new();
    s.browser.config.js_max_exec_ms = 200;
    s.open(&server.url("/"));
    let start = Instant::now();
    s.click_element("b");
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "{:?}",
        start.elapsed()
    );
}
