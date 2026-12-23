//! Tests for `widget/input/` -- focus traversal, link cycling,
//! URL-bar editing, and the `styles_geometry_equal` invariant that
//! gates the hover-only-restyle optimization.
//!
//! Higher-level click + scroll behavior is exercised by
//! `browser_tests.rs` against a real `MemoryVfs`. This module covers
//! the small, branch-heavy helpers that are easy to break by edits to
//! `ComputedStyle` or by reorganizing the input dispatch table.
#![allow(clippy::unwrap_used)]

use oasis_types::backend::Color;
use oasis_types::input::{Button, InputEvent};
use oasis_vfs::MemoryVfs;

use super::input::styles_geometry_equal;
use crate::css::values::ComputedStyle;
use crate::css::values::types::BoxShadow;
use crate::forms::TextEdit;
use crate::{BrowserConfig, BrowserWidget, Focus};

// -------------------------------------------------------------------
// `styles_geometry_equal` -- gates hover-only restyle (no relayout)
// -------------------------------------------------------------------

#[test]
fn geometry_equal_default_styles_match() {
    let a = ComputedStyle::default();
    let b = ComputedStyle::default();
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_color_change_only_is_equal() {
    // Color is a pure visual property -- changing it must NOT force
    // a relayout. This is the central invariant the hover-restyle
    // optimization depends on.
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        color: Color::rgb(255, 0, 0),
        ..Default::default()
    };
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_background_color_change_is_equal() {
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        background_color: Color::rgb(0, 0, 255),
        ..Default::default()
    };
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_opacity_change_is_equal() {
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        opacity: 0.5,
        ..Default::default()
    };
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_box_shadow_change_is_equal() {
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        box_shadow: vec![BoxShadow {
            offset_x: 2.0,
            offset_y: 2.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::rgba(0, 0, 0, 64),
            inset: false,
        }],
        ..Default::default()
    };
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_outline_change_is_equal() {
    // Outline doesn't take space in the box model -- it's a visual
    // ring drawn outside the border.
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        outline_width: 2.0,
        outline_color: Color::rgb(255, 200, 0),
        ..Default::default()
    };
    assert!(styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_margin_change_breaks_equality() {
    // Margins are pure box-model -- ANY change forces relayout.
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        margin_top: 8.0,
        ..Default::default()
    };
    assert!(!styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_padding_change_breaks_equality() {
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        padding_left: 4.0,
        ..Default::default()
    };
    assert!(!styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_border_width_change_breaks_equality() {
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        border_top_width: 1.0,
        ..Default::default()
    };
    assert!(!styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_font_size_change_breaks_equality() {
    // Font size affects measured text width => must relayout.
    let a = ComputedStyle::default();
    let mut b = ComputedStyle::default();
    b.font_size += 2.0;
    assert!(!styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_display_change_breaks_equality() {
    use crate::css::values::Display;
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        display: Display::None,
        ..Default::default()
    };
    assert!(!styles_geometry_equal(&a, &b));
}

#[test]
fn geometry_equal_text_align_change_breaks_equality() {
    // text-align changes the position of inline boxes -- relayout.
    use crate::css::values::TextAlign;
    let a = ComputedStyle::default();
    let b = ComputedStyle {
        text_align: TextAlign::Right,
        ..Default::default()
    };
    assert!(!styles_geometry_equal(&a, &b));
}

// -------------------------------------------------------------------
// Test fixtures
// -------------------------------------------------------------------

fn fresh_browser() -> BrowserWidget {
    let mut config = BrowserConfig::default();
    config.features.home_url = "vfs://test/home/index.html".to_string();
    BrowserWidget::new(config)
}

/// A page with links to `/0`, `/1`, ...
fn page_of_links(count: usize) -> BrowserWidget {
    let mut browser = fresh_browser();
    let links: String = (0..count)
        .map(|i| format!("<p><a href='/{i}'>Link {i}</a></p>"))
        .collect();
    browser.load_html(&links, "vfs://test/links.html");
    let mut backend = oasis_test_backend::NullBackend::new(480, 272);
    browser.paint(&mut backend).unwrap();
    browser
}

/// The link with the focus: where it goes, and that `selected_link` is it.
fn selected(browser: &BrowserWidget) -> Option<String> {
    let link = usize::try_from(browser.selected_link).ok()?;
    let link = &browser.link_map[link];
    assert_eq!(Some(link.node), browser.focused_node);
    Some(link.href.clone())
}

// -------------------------------------------------------------------
// `select_next_link` / `select_prev_link`
// -------------------------------------------------------------------

#[test]
fn selecting_links_without_any_does_nothing() {
    let mut browser = page_of_links(0);
    browser.select_next_link();
    browser.select_prev_link();
    assert_eq!(selected(&browser), None);
    // Nor without a page.
    let mut browser = fresh_browser();
    browser.select_next_link();
    assert_eq!(selected(&browser), None);
}

#[test]
fn links_are_selected_around_the_ends() {
    let mut browser = page_of_links(3);
    assert_eq!(selected(&browser), None);
    for want in ["/0", "/1", "/2", "/0"] {
        browser.select_next_link();
        assert_eq!(selected(&browser).as_deref(), Some(want));
    }
    browser.select_prev_link();
    assert_eq!(selected(&browser).as_deref(), Some("/2"));

    let mut browser = page_of_links(3);
    browser.select_prev_link();
    assert_eq!(selected(&browser).as_deref(), Some("/2"));
}

#[test]
fn left_right_and_tab_select_links() {
    let vfs = MemoryVfs::new();
    let mut browser = page_of_links(2);
    for (input, want) in [
        (InputEvent::ButtonPress(Button::Right), "/0"),
        (InputEvent::ButtonPress(Button::Right), "/1"),
        (InputEvent::ButtonPress(Button::Left), "/0"),
        (InputEvent::Tab, "/1"),
        (InputEvent::Tab, "/0"),
        (InputEvent::ShiftTab, "/1"),
    ] {
        assert!(browser.handle_input(&input, &vfs));
        assert_eq!(selected(&browser).as_deref(), Some(want), "{input:?}");
    }
}

#[test]
fn handle_input_unhandled_event_returns_false() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    let consumed = browser.handle_input(&InputEvent::Backspace, &vfs);
    assert!(!consumed);
}

// -------------------------------------------------------------------
// URL-bar editing -- selection collapse, cancel discard, etc.
// -------------------------------------------------------------------

fn into_url_bar(browser: &mut BrowserWidget, text: &str) {
    browser.focus = Focus::UrlBar;
    browser.url_edit = TextEdit::new(text);
}

#[test]
fn url_bar_typing_replaces_active_selection() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "vfs://test/page.html");
    // Select-all: anchor at 0, cursor at end.
    browser.url_edit.select_all();

    // Typing replaces the entire selection.
    browser.handle_input(&InputEvent::TextInput('x'), &vfs);
    assert_eq!(browser.url_edit.text(), "x");
    assert_eq!(browser.url_edit.caret(), 1);
    assert!(browser.url_edit.selection().is_none());
}

#[test]
fn url_bar_left_with_selection_collapses_to_left_edge() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "abcdef");
    // Select "cde": anchor=2, cursor=5.
    browser.url_edit.select(2, 5);

    browser.handle_input(&InputEvent::ButtonPress(Button::Left), &vfs);
    // Cursor lands on the left edge (anchor < cursor case).
    assert_eq!(browser.url_edit.caret(), 2);
    assert!(browser.url_edit.selection().is_none());
    // Text is unchanged -- collapse only.
    assert_eq!(browser.url_edit.text(), "abcdef");
}

#[test]
fn url_bar_right_with_selection_collapses_to_right_edge() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "abcdef");
    browser.url_edit.select(2, 5);

    browser.handle_input(&InputEvent::ButtonPress(Button::Right), &vfs);
    assert_eq!(browser.url_edit.caret(), 5);
    assert!(browser.url_edit.selection().is_none());
    assert_eq!(browser.url_edit.text(), "abcdef");
}

#[test]
fn url_bar_backspace_with_selection_deletes_range() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "abcdef");
    browser.url_edit.select(1, 4);

    browser.handle_input(&InputEvent::Backspace, &vfs);
    // "bcd" deleted -> "aef", cursor at the deletion site.
    assert_eq!(browser.url_edit.text(), "aef");
    assert_eq!(browser.url_edit.caret(), 1);
    assert!(browser.url_edit.selection().is_none());
}

#[test]
fn url_bar_cancel_clears_input_and_returns_to_content() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "https://example.com/foo");

    browser.handle_input(&InputEvent::ButtonPress(Button::Cancel), &vfs);
    assert_eq!(browser.focus, Focus::Content);
    assert!(browser.url_edit.text().is_empty());
    assert_eq!(browser.url_edit.caret(), 0);
    assert!(browser.url_edit.selection().is_none());
}

#[test]
fn url_bar_left_at_start_does_not_underflow() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "x");
    browser.url_edit.move_to(0, false);

    browser.handle_input(&InputEvent::ButtonPress(Button::Left), &vfs);
    // Cursor stays at 0 -- no panic on `cursor - 1` for usize.
    assert_eq!(browser.url_edit.caret(), 0);
}

#[test]
fn url_bar_right_at_end_does_not_overflow() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "x");
    browser.url_edit.move_to(1, false);

    browser.handle_input(&InputEvent::ButtonPress(Button::Right), &vfs);
    assert_eq!(browser.url_edit.caret(), 1);
}

#[test]
fn url_bar_handles_multibyte_chars_on_left_arrow() {
    // Cursor must land on a char boundary -- arbitrary `cursor - 1`
    // would slice mid-codepoint and panic.
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "héllo"); // é is 2 bytes
    let end = browser.url_edit.text().len();
    browser.url_edit.move_to(end, false);

    browser.handle_input(&InputEvent::ButtonPress(Button::Left), &vfs);
    // Moved past 'o' -> cursor at the start of 'o'.
    assert!(
        browser
            .url_edit
            .text()
            .is_char_boundary(browser.url_edit.caret())
    );
    assert!(browser.url_edit.caret() < end);
}

#[test]
fn url_bar_backspace_on_multibyte_removes_full_codepoint() {
    let mut browser = fresh_browser();
    let vfs = MemoryVfs::new();
    into_url_bar(&mut browser, "héllo");
    // Position cursor right after 'é' (which spans bytes 1..3).
    browser.url_edit.move_to(3, false);

    browser.handle_input(&InputEvent::Backspace, &vfs);
    // 'é' (2 bytes) removed -> "hllo".
    assert_eq!(browser.url_edit.text(), "hllo");
    assert_eq!(browser.url_edit.caret(), 1);
}
