//! Pages with scripts as they are written: small applications, used the
//! way a person would.

use oasis_types::input::{InputEvent, Key, Modifiers};

use super::harness::{Reply, Session, TestServer};

const NONE: Modifiers = Modifiers::NONE;

fn open(html: impl Into<String>) -> (TestServer, Session) {
    let html = html.into();
    let server = TestServer::start(move |req| match req.path() {
        "/" => Reply::html(html.clone()),
        "/api" => Reply::with(
            200,
            &[("Content-Type", "application/json")],
            r#"{"items":[{"id":1,"name":"One"},{"id":2,"name":"Two"}]}"#,
        ),
        "/echo" => Reply::with(
            201,
            &[("X-Kind", req.header("content-type").unwrap_or(""))],
            req.body.clone(),
        ),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    (server, s)
}

/// A page whose script puts its results into `#out`, joined by `|`.
fn results(body: &str, script: &str) -> String {
    let (_server, mut s) = open(format!(
        "{body}<script>var out = []; function show(v) {{ out.push(String(v)); }}\n{script}\n\
         </script>"
    ));
    s.run_for(120);
    s.eval("out.join('|')")
}

impl Session {
    pub(super) fn eval(&self, script: &str) -> String {
        let engine = self.browser.js_engine.as_ref().unwrap();
        let v = engine.eval(script).unwrap_or_else(|e| panic!("{e}"));
        match v {
            oasis_js::JsValue::String(s) => s,
            other => format!("{other:?}"),
        }
    }

    fn console(&self) -> String {
        let lines = self.browser.console_output();
        lines.iter().map(|l| l.message.clone() + "\n").collect()
    }
}

#[test]
fn a_todo_list() {
    let (server, mut s) = open(include_str!("todo.html"));
    s.wait_for("Two");
    assert_eq!(server.requests_to("/api").len(), 1);
    // The field has the focus from the start.
    for title in ["milk", "bread"] {
        title.chars().for_each(|c| s.key(Key::Char(c), NONE));
        s.key(Key::Enter, NONE);
    }
    s.assert_shows("milk");
    s.assert_shows("bread");
    assert_eq!(
        s.eval("$('#count').textContent + $('#new').title.value"),
        "2"
    );
    // Check the first, through the listener on the list.
    s.eval("$('#list input').id = 'box'");
    s.settle();
    s.click_element("box");
    assert_eq!(s.eval("$('#count').textContent"), "1");
    s.click_text("Done");
    s.assert_shows("milk");
    assert!(!s.shows("bread"));
    assert!(s.url().ends_with("/?f=done"), "{}", s.url());
    s.key(Key::Left, Modifiers::ALT);
    s.assert_shows("bread");
    assert_eq!(s.url(), server.url("/"));
    s.eval("$('[data-act=del]').id = 'del'");
    s.settle();
    s.click_element("del");
    assert!(!s.shows("milk"));
    // What was saved is there after a reload, and the state is not lost.
    s.reload();
    s.assert_shows("bread");
    assert!(!s.console().contains("rror"), "{}", s.console());
}

#[test]
fn menus_open_when_hovered() {
    let (_server, mut s) = open(include_str!("todo.html"));
    s.wait_for("Two");
    let hidden = |s: &Session| s.eval("String(getComputedStyle($('#menu')).display)");
    assert_eq!(hidden(&s), "none");
    let (x, y) = s.text_pos("Menu").unwrap();
    s.input(InputEvent::CursorMove { x, y });
    s.settle();
    s.assert_shows("One");
    s.input(InputEvent::CursorMove { x: 400, y: 400 });
    s.run_for(80);
    assert_eq!(hidden(&s), "none");
}

#[test]
fn addresses_and_queries() {
    let got = results(
        "<a id=l href='sub/x?a=1#h'>l</a>",
        "var u = new URL('../b c?q=1&q=2&x=%C3%A9#z', 'https://u:p@Ex.com:8080/d/e/f');
         show(u.href); show(u.origin); show(u.searchParams.getAll('q'));
         show(u.searchParams.get('x'));
         u.searchParams.set('q', 'a&b'); show(u.search); u.hash = ''; show(u.href);
         try { new URL('nope'); } catch (e) { show(e instanceof TypeError); }
         show([...new URLSearchParams({a: 1, b: 'x y'})].join(';'));
         show(new URLSearchParams([['k', 'v']]).has('k'));
         show(l.pathname + l.search + l.hash); show(l.href === location.origin + '/sub/x?a=1#h');",
    );
    assert_eq!(
        got,
        "https://ex.com:8080/d/b%20c?q=1&q=2&x=%C3%A9#z|https://ex.com:8080|1,2|\u{e9}|\
         ?q=a%26b&x=%C3%A9|https://ex.com:8080/d/b%20c?q=a%26b&x=%C3%A9|true|a,1;b,x y|true|\
         /sub/x?a=1#h|true"
    );
}

#[test]
fn form_data_and_requests() {
    let got = results(
        "<form id=f><input name=a value=1><input type=checkbox name=c checked>\
         <select name=s><option>x<option selected>y</select><input name=d value=2 disabled></form>",
        "var d = new FormData(f); show([...d].join(';')); d.append('a', 2); d.delete('s');
         show(d.getAll('a')); show(new URLSearchParams(d));
         (async function() {
           var r = await fetch('/echo', {method: 'POST', body: new URLSearchParams({k: 'v w'})});
           show(r.status + r.headers.get('x-kind') + await r.text());
           r = await fetch('/echo', {method: 'POST', body: d});
           show(/^multipart\\/form-data; boundary=/.test(r.headers.get('X-Kind')));
           show((await r.text()).split('name=\"a\"').length);
           var c = new AbortController(); c.abort();
           await fetch('/api', {signal: c.signal}).catch(function(e) { show(e.name); });
           var x = new XMLHttpRequest(); x.open('GET', '/api'); x.responseType = 'json';
           x.onload = function() { show(x.status + x.response.items[1].name); }; x.send();
         })();",
    );
    assert_eq!(
        got,
        "a,1;c,on;s,y|1,2|a=1&c=on&a=2|\
         201application/x-www-form-urlencoded;charset=UTF-8k=v+w|true|3|AbortError|200Two"
    );
}

#[test]
fn elements_of_templates_classes_and_data() {
    let got = results(
        "<div id=d class='a b' data-user-id=7></div><template id=t><p class=x>hi</p></template>\
         <ul id=u><li>1<li>2</ul>",
        "show(document.querySelectorAll('.x').length);
         var p = t.content.querySelector('p').cloneNode(true); d.append(p, ' tail');
         show(d.innerHTML); show(d.dataset.userId); d.dataset.fooBar = 'q'; delete d.dataset.userId;
         show(d.outerHTML.split('>')[0]); show(d.classList.toggle('a')); d.classList.replace('b', 'c');
         show(d.className); show(p.closest('#d') === d && d.contains(p) && p.matches('.x'));
         show(u.lastElementChild.previousElementSibling.textContent);
         u.insertAdjacentHTML('beforeend', '<li>3'); show(u.children.length);
         [...u.children].reverse().forEach(li => u.appendChild(li)); show(u.textContent);
         show(d instanceof HTMLDivElement && d instanceof HTMLElement && u instanceof Node);
         show(Object.prototype.toString.call(d.style) && (d.style.color = 'red') && d.style.color);
         d.remove(); show(document.getElementById('d'));",
    );
    assert_eq!(
        got,
        "0|<p class=\"x\">hi</p> tail|7|<div id=\"d\" class=\"a b\" data-foo-bar=\"q\"|false|c|\
         true|1|3|321|true|red|null"
    );
}

#[test]
fn tables_numbers_and_dates() {
    let got = results(
        "<table id=t><thead><tr><th>h</table>",
        "var r = t.insertRow(); r.insertCell().textContent = 'b'; r.insertCell(0).textContent = 'a';
         t.insertRow(1).insertCell().textContent = '0';
         show([...t.rows].map(r => r.textContent)); show(r.rowIndex + '' + r.cells[1].cellIndex);
         t.tBodies[0].deleteRow(0); show(t.rows.length);
         try { t.insertRow(9); } catch (e) { show(e.name); }
         show((1234567.891).toLocaleString()); show((-0.001).toLocaleString('en', {
           maximumFractionDigits: 1 }));
         show(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(9.5));
         show(new Intl.NumberFormat('en', { style: 'percent' }).format(.256));
         var d = new Date(Date.UTC(2024, 1, 5, 13, 4, 9)), z = { timeZone: 'UTC' };
         show(d.toLocaleDateString('en-US', z)); show(d.toLocaleString('en-US', z));
         show(d.toLocaleDateString('en', { ...z, weekday: 'long', month: 'short', day: 'numeric' }));
         show(new Intl.DateTimeFormat('en', { ...z, dateStyle: 'medium', timeStyle: 'short' })
           .format(d));
         show(new TextDecoder().decode(new TextEncoder().encode('h\u{e9} \u{1F600}')));
         show(new TextEncoder().encode('\u{e9}').length);",
    );
    assert_eq!(
        got,
        "h,0,ab|21|2|IndexSizeError|1,234,567.891|0|$9.50|26%|2/5/2024|2/5/2024, 1:04:09 PM|\
         Monday, Feb 5|Feb 5, 2024, 1:04 PM|h\u{e9} \u{1F600}|2"
    );
}

#[test]
fn events_bubble_and_run_in_order() {
    let got = results(
        "<div id=o onclick=\"show('attr' + event.type + this.id)\"><button id=b>x</button></div>",
        "o.addEventListener('click', e => show('cap' + e.eventPhase), true);
         b.addEventListener('click', { handleEvent(e) { show('obj' + (e.currentTarget === b)); } });
         b.addEventListener('click', () => show('once'), { once: true });
         document.addEventListener('click', e => { show('doc' + e.target.id); });
         b.click(); b.click();
         var t = new EventTarget(); t.addEventListener('x', e => show(e.detail));
         t.dispatchEvent(new CustomEvent('x', { detail: 5 }));
         class Bus extends EventTarget {}; var bus = new Bus();
         bus.addEventListener('y', e => { e.preventDefault(); });
         show(bus.dispatchEvent(new Event('y', { cancelable: true })));
         Promise.resolve().then(() => show('micro')); queueMicrotask(() => show('micro2'));
         setTimeout((a, b) => show(a + b), '5', 1, 2); show('sync');",
    );
    assert_eq!(
        got,
        "cap1|objtrue|once|attrclicko|docb|cap1|objtrue|attrclicko|docb|5|false|sync|micro|micro2|3"
    );
}

#[test]
fn controls_and_scripts_agree() {
    let (_server, mut s) = open(
        "<form id=f><input id=a name=a><input type=radio name=r id=r1 value=1>\
         <input type=radio name=r id=r2 value=2><select id=s><option value=x>X<option value=y>Y\
         </select></form><script>var log = [];
         for (const t of ['focus', 'blur', 'input', 'change', 'keydown', 'submit'])
           f.addEventListener(t, e => { log.push(t + ':' + (e.key || e.target.id));
             if (t === 'submit') e.preventDefault(); }, true);
         </script>",
    );
    s.click_element("a");
    s.key(Key::Char('q'), NONE);
    assert_eq!(
        s.eval("a.value + a.selectionStart + (document.activeElement === a)"),
        "q1true"
    );
    s.eval("a.value = 'hello'; a.setSelectionRange(1, 3)");
    s.settle();
    s.key(Key::Char('z'), NONE);
    assert_eq!(s.eval("a.value"), "hzlo");
    s.click_element("r2");
    assert_eq!(
        s.eval("f.elements.r.value + f.r.length + r1.checked"),
        "22false"
    );
    s.click_element("s");
    s.key(Key::Down, NONE);
    s.key(Key::Enter, NONE);
    assert_eq!(
        s.eval("s.value + s.selectedIndex + s.options[1].text"),
        "y1Y"
    );
    s.click_element("a");
    s.key(Key::Enter, NONE);
    assert_eq!(
        s.eval("log.join(' ')"),
        "focus:a keydown:q input:a keydown:z input:a change:a blur:a focus:r2 input:r2 \
         change:r2 blur:r2 focus:s keydown:ArrowDown keydown:Enter input:s change:s blur:s \
         focus:a keydown:Enter submit:f"
    );
    // A page can take a key.
    s.eval("a.onkeydown = e => { if (e.key === 'x') e.preventDefault(); }");
    s.key(Key::Char('x'), NONE);
    s.key(Key::Char('y'), NONE);
    assert_eq!(s.eval("a.value.length"), "Int(5)");
}

#[test]
fn places_and_observers() {
    let (_server, mut s) = open(
        "<style>body{margin:0}#b{position:absolute;left:20px;top:900px;width:50px;height:30px}\
         </style><div id=b></div><p id=p>x</p><div style='height:2000px'></div>\
         <script>var log = []; addEventListener('scroll', () => log.push('scroll' + scrollY));
         new MutationObserver(r => log.push(r[0].type + r.length)).observe(p,
           { childList: true, attributes: true }); p.textContent = 'y'; p.title = 't';
         addEventListener('resize', () => log.push('resize' + innerWidth));
         var wide = matchMedia('(min-width: 500px)');
         wide.addEventListener('change', e => log.push('wide' + e.matches));</script>",
    );
    s.run_for(30);
    assert_eq!(
        s.eval(
            "var r = b.getBoundingClientRect(); [r.left, r.top, r.width, b.offsetHeight].join()"
        ),
        "20,900,50,30"
    );
    s.eval("scrollTo(0, 850)");
    s.run_for(60);
    assert_eq!(
        s.eval("b.getBoundingClientRect().top + ',' + pageYOffset"),
        "50,850"
    );
    s.browser.set_window(0, 0, 400, 480);
    s.run_for(60);
    let log = s.eval("log.join(' ')");
    assert!(log.starts_with("childList2"), "{log}");
    assert!(log.contains("scroll850"), "{log}");
    assert!(
        log.contains("resize400") && log.contains("widefalse"),
        "{log}"
    );
}

/// `pushState` cannot make the page look like another site's, and one page
/// cannot fill the history.
#[test]
fn push_state_stays_on_the_site() {
    let (server, mut s) = open("<p>x</p><script>0</script>");
    for url in [
        "https://bank.test/",
        "//bank.test/",
        "vfs://history",
        "data:text/html,x",
    ] {
        let tried = format!(
            "try {{ history.pushState(null, '', '{url}'); 'done' }} catch (e) {{ e.name }}"
        );
        assert_eq!(s.eval(&tried), "SecurityError", "{url}");
    }
    s.settle();
    assert_eq!(s.url(), server.url("/"));
    let _ = s.browser.js_engine.as_ref().unwrap().eval(
        "for (var i = 0; i < 1e4; i++) try { history.pushState(i, '', '/p' + i) } catch (e) {}",
    );
    s.settle();
    assert!(s.browser.nav.history().len() < 100);
    assert!(s.url().starts_with(&server.origin()));
}

/// Text scripts put into controls counts for what a page may hold.
#[test]
fn values_count_against_the_page_budget() {
    let (_server, s) = open("<input id=a><textarea id=t></textarea><script>0</script>");
    let engine = s.browser.js_engine.as_ref().unwrap();
    let _ = engine.eval(
        "var big = 'x'.repeat(1 << 22);
         for (var i = 0; i < 300; i++) {
           var n = document.createElement('textarea'); n.value = big + i; document.body.append(n);
         }",
    );
    let doc = s.browser.js_doc.as_ref().unwrap().borrow();
    let held: usize = (0..doc.nodes.len())
        .filter_map(|n| doc.element(n)?.entered_value().map(str::len))
        .sum();
    assert!(held < 100 << 20, "{held}");
}

/// Scripts see the element that was clicked, not the text in it, so that
/// `e.target.dataset` works in a listener for many.
#[test]
fn clicks_on_text_target_its_element() {
    let (_server, mut s) = open(
        "<table><tr id=head><th data-k=name>Name<th data-k=size>Size</table>\
         <script>var log = []; head.onclick = e => log.push(e.target.dataset.k);
         head.onmouseover = e => log.push(e.target.tagName);</script>",
    );
    s.click_text("Size");
    let (x, y) = s.text_pos("Name").unwrap();
    s.input(InputEvent::CursorMove { x, y });
    s.settle();
    let log = s.eval("log.join()");
    assert!(
        log.starts_with("size") || log.starts_with("TH,size"),
        "{log}"
    );
    assert!(log.ends_with("TH"), "{log}");
}
