//! Every built-in app keeps its text inside its window at every skin
//! resolution and in the languages with the longest labels: from a cramped
//! 320x200 window (a PSP-size skin's typical app window) up to XGA, under
//! every coverage theme.
//!
//! The window clip hides overflow, so an app whose labels run past its
//! edges still passes the clip audit; it just shows glyphs cut in half.
//! Here a visible text draw must lie inside the content rect.

use std::sync::{Mutex, PoisonError};

use oasis_app_core::testing::{AppHarness, THEMES};
use oasis_apps::{HostInfo, builtin_registry};
use oasis_core::i18n::{Locale, set_ui_locale};
use oasis_test_backend::ClipAuditBackend;
use oasis_vfs::{MemoryVfs, Vfs};

/// The languages drawn, the longest labels among them.
const LOCALES: [Locale; 4] = [
    Locale::English,
    Locale::German,
    Locale::French,
    Locale::Spanish,
];

/// Every combination of language, app, window size and theme, one at a time
/// (the language is the process').
fn for_every_window(
    sizes: &[(u32, u32)],
    mut check: impl FnMut(&str, &ClipAuditBackend, u32, u32),
) {
    static LOCALE: Mutex<()> = Mutex::new(());
    let _guard = LOCALE.lock().unwrap_or_else(PoisonError::into_inner);
    let reg = builtin_registry(&HostInfo::default());
    for locale in LOCALES {
        set_ui_locale(locale);
        for r in reg.iter() {
            for &(w, h) in sizes {
                for theme in THEMES {
                    let vfs = vfs();
                    let app = r.create(&r.to_app_entry().path, &vfs);
                    let mut harness = AppHarness::with_vfs(app, vfs);
                    harness.set_size(w, h).set_theme(theme);
                    harness.frames(3, 16);
                    let what = format!("{} {} {w}x{h} {theme}", locale.code(), r.title);
                    check(&what, &harness.draw(), w, h);
                }
            }
        }
    }
    set_ui_locale(Locale::English);
}

/// Window content sizes checked (smaller windows only need to stay
/// clipped, which the per-app clip audits cover).
const SIZES: &[(u32, u32)] = &[(320, 200), (480, 272), (800, 600), (1024, 768)];

fn vfs() -> MemoryVfs {
    let mut vfs = MemoryVfs::new();
    for d in [
        "/home",
        "/home/user",
        "/home/user/music",
        "/home/user/photos",
    ] {
        vfs.mkdir(d).expect("mkdir");
    }
    let long = "/home/user/a_really_long_file_name_to_overflow_narrow_panes.txt";
    vfs.write(long, b"hello").expect("write");
    vfs
}

#[test]
fn app_text_stays_inside_the_window_at_every_size_and_theme() {
    let mut overflows = Vec::new();
    for_every_window(SIZES, |what, b, w, h| {
        // The harness window sits at (8, 20).
        let (x0, y0) = (8, 20);
        let (x1, y1) = (x0 + w as i32, y0 + h as i32);
        for t in b.texts() {
            if !t.visible || t.text.trim().is_empty() {
                continue;
            }
            // Of the line box (1.2 times the font size) the last sixth is empty.
            let glyphs_h = (t.h * 5).div_ceil(6) as i32;
            let inside = t.x >= x0 && t.x + t.w as i32 <= x1 + 1 && t.y + glyphs_h <= y1;
            if !inside {
                overflows.push(format!("{what}: {:?}", t.text));
            }
        }
    });
    assert!(
        overflows.is_empty(),
        "text past the window edge:\n{}",
        overflows.join("\n")
    );
}

/// No two text runs of a built-in app overlap at the small sizes: a label
/// that does not fit its slot must be cut, not drawn over its neighbour.
#[test]
fn app_text_runs_do_not_overlap_at_small_sizes() {
    let mut overlaps = Vec::new();
    for_every_window(&SIZES[..2], |what, b, _, _| {
        let texts: Vec<_> = b
            .texts()
            .iter()
            .filter(|t| t.visible && !t.text.trim().is_empty())
            .collect();
        for (i, a) in texts.iter().enumerate() {
            for c in &texts[i + 1..] {
                // Shadows / faux bold redraw the same run offset by
                // a pixel or two.
                if a.text == c.text && (a.x - c.x).abs() <= 2 && (a.y - c.y).abs() <= 2 {
                    continue;
                }
                let ox = (a.x + a.w as i32).min(c.x + c.w as i32) - a.x.max(c.x);
                // Ink height (the line box adds leading below the glyphs).
                let (ah, ch) = (i32::from(a.font_size), i32::from(c.font_size));
                let oy = (a.y + ah).min(c.y + ch) - a.y.max(c.y);
                if ox > 2 && oy > 2 {
                    overlaps.push(format!(
                        "{what}: {:?}@({},{}) / {:?}@({},{})",
                        a.text, a.x, a.y, c.text, c.x, c.y
                    ));
                }
            }
        }
    });
    overlaps.dedup();
    assert!(
        overlaps.is_empty(),
        "overlapping text:\n{}",
        overlaps.join("\n")
    );
}
