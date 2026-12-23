#![allow(clippy::unwrap_used)] // Test code -- unwrap is acceptable.
//! Windows on a screen several times larger than the skin was authored for:
//! they are drawn at the shell chrome's scale, and clicks land on what is
//! drawn. See `docs/window-manager.md`, "Scaled windows".

use oasis_app::harness::{Harness, HarnessOptions, rect_center};
use oasis_app::headless::DrawnText;
use oasis_core::input::Key;
use oasis_core::ipc::{RESOLUTION_CHANGE_REQUEST_PATH, SKIN_CHANGE_REQUEST_PATH};
use oasis_core::vfs::Vfs;

/// The default desktop size and full HD, with the chrome scale a 480x272
/// skin gets there.
const LARGE: [((u32, u32), u32); 2] = [((1280, 720), 2), ((1920, 1080), 3)];

fn boot(skin: &str, res: (u32, u32)) -> Harness {
    let mut opts = HarnessOptions::new(skin);
    opts.resolution = Some(res);
    let mut h = Harness::with_options(opts).unwrap();
    h.settle();
    h
}

/// Post a Settings request.
fn request(h: &mut Harness, path: &str, value: &str) {
    h.vfs_mut().write(path, value.as_bytes()).unwrap();
    h.settle();
}

fn open(h: &mut Harness, title: &str) {
    assert!(h.open_app(title), "{title}");
    h.settle();
}

/// Text drawn inside the content area of window `win`.
fn drawn_in(h: &mut Harness, win: &str) -> Vec<DrawnText> {
    h.render_now();
    let (x, y, w, hh) = h.find_window(win).unwrap().content;
    h.frame_text_calls()
        .iter()
        .filter(|t| t.x >= x && t.y >= y && t.x < x + w as i32 && t.y < y + hh as i32)
        .cloned()
        .collect()
}

fn shows(h: &mut Harness, win: &str, needle: &str) -> bool {
    drawn_in(h, win).iter().any(|t| t.text.contains(needle))
}

/// Click the middle of the first glyph of the text `label` in `win`.
#[track_caller]
fn click_label(h: &mut Harness, win: &str, label: &str) {
    let texts = drawn_in(h, win);
    let t = texts
        .iter()
        .rfind(|t| t.text.trim() == label)
        .unwrap_or_else(|| panic!("no {label:?} in {win}: {texts:?}"));
    let half = i32::from(t.font_size) / 2;
    h.click(t.x + half, t.y + half);
    h.settle();
}

#[test]
fn windows_match_the_chrome_scale() {
    for (res, k) in LARGE {
        let mut h = boot("classic", res);
        open(&mut h, "Calculator");
        let at = &h.state().active_theme;
        assert_eq!(at.ui_scale, k);
        let (bar_font, bottom) = (at.font_small, res.1 - at.bottombar_height);

        let win = h.find_window("Calculator").unwrap();
        assert_eq!(
            (win.content.2, win.content.3),
            (380 * k, 220 * k),
            "{res:?}"
        );
        assert!(win.frame.1 + win.frame.3 as i32 <= bottom as i32, "{res:?}");
        let theme = h.state().skin.theme.build_wm_theme();
        let chrome = h.window_chrome("Calculator").unwrap();
        assert_eq!(chrome.titlebar.unwrap().3, theme.titlebar_height * k);
        assert_eq!(chrome.close.unwrap().2, theme.button_size * k);

        // Same text at the same logical place as at 1x, on a screen that has
        // room for the whole 380x220 window.
        let texts = drawn_in(&mut h, "Calculator");
        let mut small = boot("classic", (640, 480));
        open(&mut small, "Calculator");
        let origin = small.find_window("Calculator").unwrap().content;
        let native = drawn_in(&mut small, "Calculator");
        // (Icon labels hidden behind the window are drawn there too.)
        for label in ["MC", "History", "(empty)", "7", "DEL", "+/-", "="] {
            let find = |texts: &[DrawnText]| {
                let t = texts.iter().rfind(|t| t.text == label);
                t.cloned()
                    .unwrap_or_else(|| panic!("no {label}: {texts:?}"))
            };
            let (t, n) = (find(&texts), find(&native));
            assert_eq!(t.font_size, n.font_size * k as u16, "{label}");
            // Centred labels round to a pixel of their own screen.
            let near = |a: i32, b: i32| (a - b * k as i32).abs() <= k as i32;
            assert!(near(t.x - win.content.0, n.x - origin.0), "{t:?} {n:?}");
            assert!(near(t.y - win.content.1, n.y - origin.1), "{t:?} {n:?}");
        }
        assert!(texts.iter().any(|t| t.font_size == bar_font));
    }
}

#[test]
fn controls_in_scaled_windows_take_clicks() {
    for (res, _) in LARGE {
        let mut h = boot("classic", res);

        open(&mut h, "Calculator");
        for key in ["7", "x", "8", "="] {
            click_label(&mut h, "Calculator", key);
        }
        assert!(shows(&mut h, "Calculator", "56"), "{res:?}");
        assert!(h.close_window("Calculator"));

        open(&mut h, "Settings");
        assert!(!shows(&mut h, "Settings", "1920x1080"));
        click_label(&mut h, "Settings", "Resolution");
        assert!(shows(&mut h, "Settings", "1920x1080"), "{res:?}");
        assert!(h.close_window("Settings"));

        h.vfs_mut().mkdir("/tmp/scaled_dir").unwrap();
        open(&mut h, "File Manager");
        click_label(&mut h, "File Manager", "tmp");
        click_label(&mut h, "File Manager", "tmp");
        assert!(shows(&mut h, "File Manager", "scaled"), "{res:?}");
        assert!(h.close_window("File Manager"));

        open(&mut h, "Games");
        assert!(shows(&mut h, "Games", "Minefield"));
        click_label(&mut h, "Games", "Sliding Puzzle");
        assert!(!shows(&mut h, "Games", "Minefield"), "{res:?}: menu left");
        assert!(shows(&mut h, "Games", "15"), "{res:?}: tiles shown");
    }
}

/// The browser lays a page out in logical pixels; hover and clicks reach
/// the links where they are painted.
#[test]
fn browser_takes_the_pointer_at_scale() {
    const PAGE: &str = "<style>a{color:#102030} a:hover{color:#ff0000}</style>\
                        <body><p>one</p><p><a href='vfs://sites/t/b.html'>target</a></p></body>";
    for (res, k) in LARGE {
        let mut h = boot("classic", res);
        h.vfs_mut().mkdir("/sites/t").unwrap();
        h.vfs_mut()
            .write("/sites/t/a.html", PAGE.as_bytes())
            .unwrap();
        h.vfs_mut()
            .write("/sites/t/b.html", b"<p>arrived</p>")
            .unwrap();
        open(&mut h, "Browser");
        let id = h.active_window().unwrap();
        let (cx, cy, cw, _) = h
            .windows()
            .into_iter()
            .find(|w| w.id == id)
            .unwrap()
            .content;

        // Type the address into the (scaled) URL bar.
        let bar = h.state().content.browser.as_ref().unwrap();
        assert_eq!(bar.window_w(), cw / k);
        let bar_mid = bar.config.url_bar_height * k / 2;
        h.click(cx + cw as i32 / 2, cy + bar_mid as i32);
        h.key_with(Key::Char('a'), oasis_core::input::Modifiers::CTRL);
        h.type_text("vfs://sites/t/a.html");
        h.key(Key::Enter);
        h.settle();
        let link = |h: &mut Harness| {
            h.render_now();
            let t = h.frame_text_calls().iter().rfind(|t| t.text == "target");
            t.cloned().unwrap_or_else(|| panic!("{:?}", h.frame_text()))
        };
        let t = link(&mut h);
        let half = i32::from(t.font_size) / 2;
        assert_eq!(t.color.r, 0x10, "not hovered yet");
        // The end of the word: off the link if the pointer is not scaled.
        let x = t.x + half * 7;
        h.move_to(x, t.y + half);
        h.settle();
        assert_eq!(link(&mut h).color.r, 0xff, "{res:?}: hovered");
        h.click(x, t.y + half);
        h.settle();
        h.render_now();
        assert!(h.text_drawn_contains("arrived"), "{res:?}");
    }
}

/// Titlebar buttons work at their scaled size, and a kiosk window fills the
/// screen with content at the same scale.
#[test]
fn scaled_titlebar_buttons_and_fullscreen() {
    let mut h = boot("classic", (1280, 720));
    open(&mut h, "Calculator");
    let (x, y) = rect_center(h.window_chrome("Calculator").unwrap().maximize.unwrap());
    h.click(x, y);
    h.settle();
    assert_eq!(h.find_window("Calculator").unwrap().frame.2, 1280);
    click_label(&mut h, "Calculator", "9");
    h.key(Key::F(11));
    h.settle();
    let win = h.find_window("Calculator").unwrap();
    assert!(win.fullscreen);
    assert_eq!(win.content, (0, 0, 1280, 720));
    click_label(&mut h, "Calculator", "+");
    click_label(&mut h, "Calculator", "9");
    click_label(&mut h, "Calculator", "=");
    assert!(shows(&mut h, "Calculator", "18"));
    h.key(Key::F(11));
    h.settle();
    // The far corner of the button: outside it at 1x.
    let (x, y, w, hh) = h.window_chrome("Calculator").unwrap().close.unwrap();
    h.click(x + w as i32 - 2, y + hh as i32 - 2);
    h.settle();
    assert!(h.find_window("Calculator").is_none());
}

/// Open windows follow the scale through a resolution and a skin change,
/// and stay on screen.
#[test]
fn open_windows_follow_a_scale_change() {
    let mut h = boot("classic", (480, 272));
    open(&mut h, "Calculator");
    let logical = |h: &Harness| {
        let (_, _, w, hh) = h.find_window("Calculator").unwrap().content;
        let k = h.state().active_theme.ui_scale;
        (k, w / k, hh / k)
    };
    let (_, w, hh) = logical(&h);
    request(&mut h, RESOLUTION_CHANGE_REQUEST_PATH, "1280x720");
    assert_eq!(logical(&h), (2, w, hh));
    // The bars, which draw over windows, have grown too.
    let (_, y, _, _) = h.window_chrome("Calculator").unwrap().titlebar.unwrap();
    let (top, _) = h.state().wm.placement_insets();
    assert!(y >= top as i32, "titlebar at {y} under {top}px of bars");
    request(&mut h, SKIN_CHANGE_REQUEST_PATH, "xp");
    assert_eq!(logical(&h), (1, w, hh), "xp is authored for 1024x768");
    request(&mut h, SKIN_CHANGE_REQUEST_PATH, "classic");
    request(&mut h, RESOLUTION_CHANGE_REQUEST_PATH, "480x272");
    assert_eq!(logical(&h).0, 1);
    let (x, y, fw, fh) = h.find_window("Calculator").unwrap().frame;
    assert!(x >= 0 && y >= 0 && x + fw as i32 <= 480 && y + fh as i32 <= 272);
    for key in ["6", "x", "7", "="] {
        click_label(&mut h, "Calculator", key);
    }
    assert!(shows(&mut h, "Calculator", "42"));
}
