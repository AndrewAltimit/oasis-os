//! Random input and random script calls: nothing may panic, and the widget
//! must still work afterwards. Failures print the seed.

use oasis_types::input::{Button, InputEvent, Key, Modifiers};
use oasis_vfs::{MemoryVfs, Vfs};

use crate::BrowserWidget;
use crate::config::BrowserConfig;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len())]
    }
}

const PAGE: &str = "<title>t</title><style>:hover>u{color:red}</style>\
    <form id=f action=/x><input id=a value='h\u{e9}llo w\u{1F600}rld'><input id=p type=password \
    maxlength=3><input id=n type=number min=1 max=9 step=.5><input id=r type=range min=5 max=1>\
    <input id=d type=date required><input id=c type=checkbox><input id=o type=radio name=g>\
    <input type=radio name=g><textarea id=t rows=2>one\ntwo three four five six seven\n\n</textarea>\
    <select id=s><option>x<optgroup label=l><option disabled>y<option>z</optgroup></select>\
    <select id=m multiple size=2><option>1<option>2<option>3</select><select></select>\
    <button id=b>go</button><input type=reset><input type=file></form>\
    <details id=e><summary>s</summary>q</details><label for=c>lab</label><a id=l href='#z'>z</a>\
    <a href=vfs://home/two>two</a><div id=w style='height:40px;overflow:auto'>\
    <p style='height:900px'>in</p></div><canvas id=v></canvas><svg width=9 height=9><path id=y \
    d='M0 0L5 5'/></svg><table id=k><tr><td>1</table><u id=z tabindex=0>u</u>\
    <template id=q><i>i</i></template><p style='height:1200px'>tall</p>";

fn widget(page: &str) -> (BrowserWidget, MemoryVfs) {
    let mut vfs = MemoryVfs::new();
    vfs.mkdir("/home").unwrap();
    vfs.write("/home/one", page.as_bytes()).unwrap();
    vfs.write("/home/two", b"<a href=one>one</a><input autofocus>")
        .unwrap();
    let mut b = BrowserWidget::new(BrowserConfig::default());
    b.set_window(0, 0, 320, 240);
    b.navigate_vfs("vfs://home/one", &vfs);
    (b, vfs)
}

fn paint(b: &mut BrowserWidget) {
    let mut backend = oasis_test_backend::RecordingBackend::new(320, 240);
    b.paint(&mut backend).unwrap();
}

#[test]
fn random_input_does_not_panic() {
    const KEYS: &[Key] = &[
        Key::Tab,
        Key::Enter,
        Key::Escape,
        Key::Space,
        Key::Backspace,
        Key::Delete,
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::Home,
        Key::End,
        Key::PageUp,
        Key::PageDown,
        Key::F(3),
        Key::F(5),
        Key::F(6),
        Key::Char('a'),
        Key::Char('l'),
        Key::Char('f'),
        Key::Char('d'),
        Key::Char('='),
        Key::Char('-'),
        Key::Char('0'),
        Key::Char('b'),
    ];
    const MODS: &[Modifiers] = &[
        Modifiers::NONE,
        Modifiers::NONE,
        Modifiers::NONE,
        Modifiers::SHIFT,
        Modifiers::CTRL,
        Modifiers::ALT,
    ];
    const BUTTONS: &[Button] = &[
        Button::Up,
        Button::Down,
        Button::Left,
        Button::Right,
        Button::Confirm,
        Button::Cancel,
        Button::Square,
        Button::Triangle,
        Button::Start,
        Button::Select,
    ];
    for seed in 1..=12u64 {
        println!("seed {seed}");
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (mut b, vfs) = widget(PAGE);
        for _ in 0..250 {
            let (x, y) = (rng.below(340) as i32 - 10, rng.below(260) as i32 - 10);
            match rng.below(12) {
                0..=3 => {
                    b.handle_key(*rng.pick(KEYS), *rng.pick(MODS), &vfs);
                },
                4 => {
                    let c = *rng.pick(&['x', '\u{e9}', '\u{1F600}', '\u{301}', ' ', '7', '\0']);
                    b.handle_input(&InputEvent::TextInput(c), &vfs);
                },
                5 | 6 => {
                    b.handle_input(&InputEvent::PointerClick { x, y }, &vfs);
                    if rng.below(4) > 0 {
                        b.handle_input(&InputEvent::PointerRelease { x, y }, &vfs);
                    }
                },
                7 => {
                    b.handle_input(&InputEvent::CursorMove { x, y }, &vfs);
                },
                8 => {
                    b.handle_input(&InputEvent::ButtonPress(*rng.pick(BUTTONS)), &vfs);
                },
                9 => match rng.below(6) {
                    0 => b.paste("a\u{1F600}\r\nb\tc\n"),
                    1 => drop(b.copy(true)),
                    2 => b.set_window(0, 0, rng.below(400) as u32, rng.below(300) as u32),
                    3 => b.reload(&vfs),
                    4 => b.toggle_reader_mode(),
                    _ => drop(b.copy(false)),
                },
                10 => b.tick(&vfs),
                _ => paint(&mut b),
            }
        }
        b.set_window(0, 0, 320, 240);
        b.navigate_vfs("vfs://home/one", &vfs);
        paint(&mut b);
        assert_eq!(b.current_url(), Some("vfs://home/one"), "seed {seed}");
    }
}

/// Every function a page can reach, with every kind of argument: methods
/// and properties of nodes and events, the globals, and the host's own.
#[cfg(feature = "javascript")]
#[test]
fn random_script_calls_do_not_panic() {
    const SCRIPT: &str = r#"
        var state = SEED;
        function below(n) {
          state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n;
        }
        function pick(l) { return l[below(l.length)]; }
        function names(o) {
          var all = [];
          for (; o && o !== Object.prototype && o !== Function.prototype;
               o = Object.getPrototypeOf(o))
            all = all.concat(Object.getOwnPropertyNames(o));
          return all;
        }
        var nodes = ['f','a','p','n','r','d','c','o','t','s','m','b','e','l','w','v','y','k','z','q']
          .map(i => document.getElementById(i) || document.createElement('input'));
        var text = document.createTextNode('t\u00e9'), made = document.createElement('div');
        var things = nodes.concat([document, document.body, document.head, text, made,
          document.createDocumentFragment(), document.documentElement, history, location, performance,
          localStorage, navigator, new URL('http://a/b?c'), new URLSearchParams('a=b'),
          new FormData(), new Headers(), new AbortController(), new Event('x'), made.style,
          made.classList, made.dataset, document.createElement('canvas').getContext('2d'), getSelection(), nodes[1].validity,
          new XMLHttpRequest(), new EventTarget(), nodes[0].elements, nodes[17].rows, Intl, CSS, globalThis,
          new Response('x'), document.cookie, matchMedia('print')]);
        var values = [undefined, null, 0, -1, 1, 1.5, 1e9, -1e10, NaN, Infinity, '', 'x', '#', '\ud800',
          '\u00e9\u{1F600}', 'id', 'value', 'class', 'type', 'div', '*', ':has(a', '[', 'a>b', '<b><i>',
          true, {}, [], ['a', 1], () => 1, Symbol(), 5n, 'http://a/', '//', '2024-13-45', 'click',
          4294967295, 'x'.repeat(5000)];
        // (`length`: native loops over a huge one are out of the watchdog's reach.)
        var skip = /^(length|eval|Function|print|close|constructor|navigator|__oasis_fire_timer)$/;
        for (var i = 0; i < 700; i++) {
          var o = pick(things), args = [];
          for (var n = below(5); n > 0; n--) args.push(below(3) ? pick(values) : pick(things));
          try {
            var name = pick(names(o));
            if (skip.test(name) || (o === globalThis && !/^__oasis|^[a-z]/.test(name))) continue;
            if (/^__oasis/.test(name)) args = args.map(v => below(2) ? below(90) - 5 : v);
            var f1 = o[name];
            if (typeof f1 === 'function') {
              var r = f1.apply(o, args);
              if (r && typeof r === 'object' && below(3) === 0 && things.length < 200) things.push(r);
              if (r && r.catch) r.catch(function() {});
            } else if (o !== globalThis && below(2)) o[name] = pick(values);
          } catch (e) {}
        }"#;
    for seed in 1..=12u32 {
        println!("seed {seed}");
        let (mut b, vfs) = widget(PAGE);
        paint(&mut b);
        for round in 0..3 {
            if let Some(engine) = &b.js_engine {
                let script = SCRIPT.replace("SEED", &(seed * 7919 + round).to_string());
                let _ = engine.eval(&script);
            }
            b.apply_js_dom_mutations();
            b.tick(&vfs);
            paint(&mut b);
            b.handle_key(Key::Tab, Modifiers::NONE, &vfs);
            b.handle_input(&InputEvent::PointerClick { x: 60, y: 60 }, &vfs);
            b.handle_input(&InputEvent::TextInput('q'), &vfs);
            paint(&mut b);
        }
        b.navigate_vfs("vfs://home/two", &vfs);
        paint(&mut b);
    }
}
