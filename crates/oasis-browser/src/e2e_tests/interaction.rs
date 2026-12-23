//! Using the browser: editing text, focus, validation, find in page, the
//! URL bar, zoom, history and loading, with the keys and clicks the shell
//! passes on.

use std::time::Duration;

use oasis_types::input::{InputEvent, Key, Modifiers};

use super::harness::{Reply, Session, TestServer};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;
const ALT: Modifiers = Modifiers::ALT;

/// `html` at `/`, and an echo of what is sent to `/echo`.
fn serve(html: impl Into<String>) -> (TestServer, Session) {
    let html = html.into();
    let server = TestServer::start(move |req| match req.path() {
        "/" => Reply::html(html.clone()),
        "/echo" => Reply::html(format!(
            "<p id=sent>Sent {} {}</p>",
            req.query().unwrap_or(""),
            String::from_utf8_lossy(&req.body)
        )),
        "/slow" => {
            std::thread::sleep(Duration::from_millis(400));
            Reply::html("<p>Slowpoke</p>")
        },
        "/zip" => Reply::with(
            200,
            &[("Content-Type", "application/zip")],
            b"PK\x03\x04\0\0".to_vec(),
        ),
        "/json" => Reply::with(
            200,
            &[("Content-Type", "application/json")],
            "{\"a\":  \"<b onclick=x>\"}",
        ),
        other => Reply::html(format!("<title>T{other}</title><p>Page {other}</p>")),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    (server, s)
}

impl Session {
    fn keys(&mut self, keys: &[(Key, Modifiers)]) {
        for &(key, mods) in keys {
            self.key(key, mods);
        }
    }

    fn typed(&mut self, text: &str) {
        for c in text.chars() {
            let key = if c == ' ' { Key::Space } else { Key::Char(c) };
            self.key(key, NONE);
        }
    }

    fn value(&self, id: &str) -> String {
        let doc = self.browser.document.as_ref().unwrap();
        crate::forms::controls::value(doc, doc.get_element_by_id(id).unwrap())
    }

    fn focus_id(&self) -> String {
        let doc = self.browser.document.as_ref().unwrap();
        let e = self.browser.focused_node.and_then(|n| doc.element(n));
        e.and_then(|e| e.get_attribute("id")).unwrap_or("").into()
    }
}

#[test]
fn text_is_edited_with_the_usual_keys() {
    let (_server, mut s) = serve("<input id=a value='one two three'><textarea id=t></textarea>");
    s.click_element("a");
    s.keys(&[(Key::End, NONE), (Key::Left, NONE), (Key::Backspace, NONE)]);
    assert_eq!(s.value("a"), "one two thre");
    s.keys(&[(Key::Home, NONE), (Key::Delete, NONE), (Key::Right, CTRL)]);
    s.typed("X");
    assert_eq!(s.value("a"), "neX two thre");
    s.key(Key::End, SHIFT);
    assert_eq!(s.browser.copy(false).as_deref(), Some(" two thre"));
    let cut = s.browser.copy(true).unwrap();
    s.key(Key::Home, NONE);
    s.browser.paste(&cut);
    assert_eq!(s.value("a"), " two threneX");
    // A field of one line has spaces for line breaks.
    s.key(Key::Char('a'), CTRL);
    s.browser.paste("p\nq");
    assert_eq!(s.value("a"), "p q");

    s.click_element("t");
    s.browser.paste("p\nq");
    s.key(Key::Enter, NONE);
    s.typed("rs");
    s.keys(&[(Key::Up, NONE), (Key::Home, NONE)]);
    s.typed("0");
    assert_eq!(s.value("t"), "p\n0q\nrs");
}

#[test]
fn a_password_is_not_copied_nor_shown() {
    let (_server, mut s) = serve("<input id=p type=password>");
    s.click_element("p");
    s.typed("secret");
    assert!(!s.shows("secret"));
    s.key(Key::Char('a'), CTRL);
    assert_eq!(s.browser.copy(false), None);
}

#[test]
fn a_click_puts_the_caret_and_a_double_click_selects_a_word() {
    let (_server, mut s) = serve("<input id=a value='alpha beta' style='padding-left:30px'>");
    let area = s
        .browser
        .shown_box(
            s.browser
                .document
                .as_ref()
                .unwrap()
                .get_element_by_id("a")
                .unwrap(),
        )
        .unwrap();
    let start = area.x as i32 + 31;
    let to = oasis_types::backend::bitmap_measure_text("alpha b", 8) as i32;
    let y = (area.y + area.height / 2.0) as i32;
    s.click(start + to, y);
    s.typed("_");
    assert_eq!(s.value("a"), "alpha b_eta");
    s.click(start + 3, y);
    s.click(start + 3, y);
    s.typed("z");
    assert_eq!(s.value("a"), "z b_eta");
}

#[test]
fn tab_visits_what_can_be_used_in_order() {
    let (_server, mut s) = serve(
        "<a id=l href=/x>link</a><input id=hid type=hidden><input id=dis disabled>\
         <fieldset disabled><input id=in></fieldset>\
         <input id=a><input type=radio name=r id=r1><input type=radio name=r id=r2 checked>\
         <button id=b>b</button><div id=d tabindex=0>div</div><p id=neg tabindex=-1>p</p>\
         <input id=first tabindex=1><input id=none style='display:none'>",
    );
    let mut seen = Vec::new();
    for _ in 0..8 {
        s.key(Key::Tab, NONE);
        seen.push(s.focus_id());
    }
    assert_eq!(seen, ["first", "l", "a", "r2", "b", "d", "first", "l"]);
    s.key(Key::Tab, SHIFT);
    assert_eq!(s.focus_id(), "first");
    // Escape leaves a text field before it goes back a page.
    s.key(Key::Escape, NONE);
    assert_eq!(s.focus_id(), "");
}

#[test]
fn a_form_is_filled_in_with_the_keyboard_alone() {
    let (server, mut s) = serve(
        "<form action=/echo method=post><input name=n autofocus>\
         <input type=checkbox name=c><input type=radio name=r value=1 checked>\
         <input type=radio name=r value=2><select name=s><option>A<option disabled>B<option>C\
         </select><input type=range name=v max=10 value=5><input type=number name=q value=1 max=2>\
         <button name=go value=1>Send</button></form>",
    );
    s.typed("me");
    s.keys(&[(Key::Tab, NONE), (Key::Space, NONE)]);
    s.keys(&[(Key::Tab, NONE), (Key::Down, NONE)]);
    // The list is opened, and passes the disabled option.
    s.keys(&[
        (Key::Tab, NONE),
        (Key::Space, NONE),
        (Key::Down, NONE),
        (Key::Enter, NONE),
    ]);
    s.keys(&[(Key::Tab, NONE), (Key::Right, NONE), (Key::Right, NONE)]);
    s.keys(&[(Key::Tab, NONE), (Key::Up, NONE), (Key::Up, NONE)]);
    s.keys(&[(Key::Tab, NONE), (Key::Space, NONE)]);
    let sent = &server.requests_to("/echo")[0];
    assert_eq!(
        String::from_utf8_lossy(&sent.body),
        "n=me&c=on&r=2&s=C&v=7&q=2&go=1"
    );
}

#[test]
fn a_form_with_a_problem_is_not_sent() {
    let (server, mut s) = serve(
        "<form action=/echo><input id=a name=a required><input id=m name=m type=email>\
         <button id=go>Go</button></form><form action=/echo novalidate><input required name=x>\
         <button id=anyway>Any</button></form>",
    );
    s.click_element("go");
    s.assert_shows("Please fill out this field.");
    assert_eq!(s.focus_id(), "a");
    s.typed("x");
    assert!(
        !s.shows("Please fill"),
        "the message goes with the next key"
    );
    s.click_element("m");
    s.typed("nobody");
    s.key(Key::Enter, NONE);
    s.assert_shows("Please enter an email address.");
    assert_eq!(server.requests_to("/echo").len(), 0);
    s.click_element("anyway");
    s.assert_shows("Sent");
}

#[test]
fn reset_and_disabled_buttons() {
    let (server, mut s) = serve(
        "<form action=/echo><input id=a name=a value=old><input type=reset id=r>\
         <button id=off disabled>Off</button></form>",
    );
    s.click_element("a");
    s.typed("er");
    assert_eq!(s.value("a"), "older");
    s.click_element("off");
    s.click_element("r");
    assert_eq!(s.value("a"), "old");
    assert!(server.requests_to("/echo").is_empty());
}

#[test]
fn find_in_page() {
    let filler = "<p>filler</p>".repeat(80);
    let (_server, mut s) = serve(format!(
        "<p>Needle one</p>{filler}<p>a nee<b>dle</b> two</p>"
    ));
    s.key(Key::Char('f'), CTRL);
    s.typed("needle");
    s.assert_shows_status("1 of 2");
    assert_eq!(s.browser.scroll().scroll_y, 0);
    s.key(Key::Enter, NONE);
    s.assert_shows_status("2 of 2");
    assert!(s.browser.scroll().scroll_y > 0, "found across elements");
    s.key(Key::Enter, SHIFT);
    s.assert_shows_status("1 of 2");
    s.typed("x");
    s.assert_shows_status("Not found");
    s.key(Key::Escape, NONE);
    assert!(s.browser.find.is_none() && !s.browser.accepts_text());
}

#[test]
fn words_in_the_url_bar_are_searched_for() {
    let (server, mut s) = serve("<p>Start</p>");
    s.browser.config.features.search_url = server.url("/find?q=%s");
    s.key(Key::Char('l'), CTRL);
    s.typed("two words");
    s.key(Key::Enter, NONE);
    assert_eq!(server.requests_to("/find")[0].query(), Some("q=two+words"));
    // An address without a scheme is still an address.
    s.key(Key::F(6), NONE);
    s.typed(server.origin().trim_start_matches("http://"));
    s.typed("/other");
    s.key(Key::Enter, NONE);
    s.assert_shows("/other");
}

#[test]
fn zoom_makes_the_page_larger_not_narrower() {
    let (_server, mut s) = serve(
        "<style>body{margin:0} #a{width:100px;height:10px;border:1px solid}\
         @media (max-width:500px){#a{height:20px}}</style><div id=a></div><p>text</p>",
    );
    let size = |s: &Session| {
        let doc = s.browser.document.as_ref().unwrap();
        let b = s
            .browser
            .shown_box(doc.get_element_by_id("a").unwrap())
            .unwrap();
        (b.width, b.height)
    };
    assert_eq!(size(&s), (102.0, 12.0));
    let root = |s: &Session| {
        s.browser
            .layout_root
            .as_ref()
            .unwrap()
            .dimensions
            .content
            .width
    };
    assert_eq!(root(&s), 640.0);
    s.key(Key::Char('='), CTRL);
    s.key(Key::Char('='), CTRL);
    // Twice a quarter: 1.5625, so the page is 410 px wide for its rules.
    let (w, h) = size(&s);
    assert_eq!((w, h), (102.0 * 1.5625, 22.0 * 1.5625));
    assert_eq!(root(&s), 640.0, "and fills the window");
    s.key(Key::Char('0'), CTRL);
    assert_eq!(size(&s), (102.0, 12.0));
    // Borders do not vanish.
    for _ in 0..3 {
        s.key(Key::Char('-'), CTRL);
    }
    assert!(size(&s).0 >= 52.0);
}

#[test]
fn the_page_stays_until_the_next_has_arrived() {
    let (server, mut s) = serve("<input id=a><p>Here</p>");
    s.click_element("a");
    s.typed("kept");
    let url = server.url("/");
    s.browser.navigate_vfs(&server.url("/slow"), &s.vfs);
    s.browser.tick(&s.vfs);
    s.snapshot();
    s.assert_shows("Here");
    s.assert_shows_status("Loading");
    s.key(Key::Escape, NONE);
    s.assert_shows_status("Stopped loading");
    assert_eq!((s.url(), s.value("a")), (url.clone(), "kept".into()));
    std::thread::sleep(Duration::from_millis(500));
    s.settle();
    assert_eq!(s.url(), url, "the late answer is ignored");
    assert!(!s.browser.nav.can_go_back());
}

#[test]
fn back_and_forward_with_the_keyboard() {
    let filler = "<p>filler</p>".repeat(80);
    let (_server, mut s) = serve(format!("{filler}<a id=l href=/two>next</a>"));
    s.key(Key::End, NONE);
    s.run_for(50);
    let at = s.browser.scroll().scroll_y;
    s.click_element("l");
    s.assert_shows("/two");
    s.key(Key::Left, ALT);
    assert_eq!(s.browser.scroll().scroll_y, at);
    s.key(Key::Right, ALT);
    s.assert_shows("/two");
    // The same address again is not another entry.
    s.key(Key::F(5), NONE);
    s.browser.navigate_to("/two", &s.vfs);
    s.settle();
    s.key(Key::Left, ALT);
    assert_eq!(s.browser.scroll().scroll_y, at);
}

#[test]
fn bookmarks_and_history_pages() {
    let (server, mut s) = serve("<title>Start</title>x");
    s.open(&server.url("/one"));
    s.key(Key::Char('d'), CTRL);
    assert!(s.browser.nav.is_bookmarked());
    s.key(Key::Char('b'), CTRL);
    s.assert_shows("T/one");
    s.key(Key::Char('h'), CTRL);
    s.assert_shows("Start");
    s.key(Key::Left, ALT);
    s.key(Key::Left, ALT);
    assert_eq!(s.url(), server.url("/one"));
    s.key(Key::Char('d'), CTRL);
    assert!(!s.browser.nav.is_bookmarked());
}

#[test]
fn files_the_browser_cannot_show_say_so() {
    let (server, mut s) = serve("x");
    s.open(&server.url("/zip"));
    s.assert_shows("cannot");
    s.assert_shows("bytes");
    // Data is text, not markup of its site.
    s.open(&server.url("/json"));
    s.assert_shows("onclick=x");
}

#[test]
fn links_to_other_programs_leave_the_page() {
    let (server, mut s) =
        serve("<a id=m href='mailto:a@b.c'>mail</a> <a id=j href='javascript:void(0)'>js</a>");
    s.click_element("m");
    s.assert_shows_status("Cannot open mailto: links");
    s.click_element("j");
    assert_eq!(s.url(), server.url("/"));
    assert!(s.browser.errors().is_empty());
}

#[test]
fn an_error_page_can_be_tried_again() {
    let (server, mut s) = serve("x");
    let dead = {
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/", gone.local_addr().unwrap())
    };
    s.open(&dead);
    s.assert_shows("again");
    s.click_text("again");
    assert_eq!(s.url(), dead);
    s.key(Key::Left, ALT);
    assert_eq!(s.url(), server.url("/"));
}

#[test]
fn the_status_bar_is_seen_and_shows_where_links_go() {
    use oasis_types::backend::SdiCore;
    let (_server, mut s) = serve("<a id=l href=/target>go</a>");
    let (x, y) = s.element_center("l");
    s.input(InputEvent::CursorMove { x, y });
    s.settle();
    s.assert_shows_status("/target");
    // It used to be clipped away with the page.
    let mut pixels = oasis_backend_ue5::Ue5Backend::new(640, 480);
    s.browser.paint(&mut pixels).unwrap();
    let last = pixels.read_pixels(0, 479, 1, 1).unwrap();
    let bg = s.browser.config.status_bar_bg;
    assert_eq!(last[..3], [bg.r, bg.g, bg.b]);
}

/// Without a page, the browser does not ask for frames for ever.
#[test]
fn an_empty_browser_is_idle() {
    let mut s = Session::new();
    s.browser.set_window(0, 0, 300, 200);
    s.settle();
    assert!(!s.browser.wants_frame());
}
