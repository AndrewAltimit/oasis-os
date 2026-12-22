//! Label rendering for dashboard icons.
//!
//! Provides word-wrapping and centered label drawing beneath icons,
//! including optional drop-shadow support.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::active_theme::ActiveTheme;
use crate::backend::Color;
use crate::sdi::SdiRegistry;

use super::IconNames;

/// Horizontal gutter (px) kept free on each side of a label inside its
/// cell, so labels of neighbouring cells never touch.
pub(crate) const LABEL_GUTTER: u32 = 2;

/// Maximum number of label lines under an icon.
pub(crate) const LABEL_MAX_LINES: usize = 2;

/// Vertical padding (px) of the label plate around its text.
const PLATE_PAD_Y: i32 = 2;

/// Cache of fitted label lines, keyed by app title. The stored key is the
/// `(max_width_px, font_size)` the lines were fitted at, so a font or
/// cell-width change lazily re-fits instead of serving stale lines.
/// Titles are static frame-to-frame; without this every icon re-measures
/// and re-allocates its label lines 60 times a second.
pub(crate) type LabelWrapCache = RefCell<HashMap<String, ((u32, u16), Vec<String>)>>;

/// Pixel budget for one label line in a cell `cell_w` pixels wide.
pub(crate) fn label_max_width(cell_w: u32) -> u32 {
    cell_w.saturating_sub(2 * LABEL_GUTTER).max(1)
}

/// Fit a label into at most [`LABEL_MAX_LINES`] lines of `max_w` pixels
/// measured with real glyph widths (see [`crate::text_fit::wrap_lines`]).
pub(crate) fn wrap_label(text: &str, max_w: u32, font_size: u16) -> Vec<String> {
    crate::text_fit::wrap_lines(text, max_w, font_size, LABEL_MAX_LINES)
}

/// Render word-wrapped label lines under an icon.
///
/// Lines are centered within `[cell_x, cell_x + cell_w]` by default. When
/// `icon_center` is `Some(cx)` (column layout) each line is centered on
/// the icon's horizontal midpoint instead, PSIX-style, clamped so long
/// lines stay on-screen.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_label(
    sdi: &mut SdiRegistry,
    at: &ActiveTheme,
    names: &IconNames,
    cell_x: i32,
    cell_w: u32,
    label_y: i32,
    title: &str,
    icon_center: Option<i32>,
    selected: bool,
    cache: &LabelWrapCache,
) {
    // Built-in app titles follow the UI locale (like the taskbar and the
    // start menu); plugin and document titles pass through unchanged.
    let title = oasis_i18n::translate_app_title(title);
    let fs = at.font_small;
    let max_w = label_max_width(cell_w);
    let key = (max_w, fs);
    let mut cache = cache.borrow_mut();
    if !matches!(cache.get(title), Some((k, _)) if *k == key) {
        cache.insert(title.to_string(), (key, wrap_label(title, max_w, fs)));
    }
    let lines: &[String] = &cache.get(title).expect("cached above").1;
    let line_h = i32::from(fs.max(8)) + 1; // 1px spacing between lines
    let measure = |line: &str| crate::text_fit::text_width(line, fs) as i32;
    // Left edge for a line of pixel width `tw`: centered on the icon
    // midpoint in column layout, otherwise centered within the cell
    // (unchanged legacy arithmetic).
    let line_x = |tw: i32| match icon_center {
        Some(cx) => (cx - tw / 2).max(2),
        None => cell_x + (cell_w as i32 - tw) / 2,
    };

    // Plate behind the text (skin opt-in), sized to the widest line.
    if let Ok(obj) = sdi.get_mut(&names.plate) {
        let plate = if selected {
            at.icon.label_selected_bg
        } else {
            at.icon.label_bg
        };
        let text_w = lines.iter().map(|l| measure(l)).max().unwrap_or(0);
        obj.visible = plate.is_some() && text_w > 0;
        if let (Some(color), true) = (plate, text_w > 0) {
            let pad_x = i32::from(fs) / 4 + 1;
            obj.x = line_x(text_w) - pad_x;
            obj.y = label_y - PLATE_PAD_Y;
            obj.w = (text_w + 2 * pad_x) as u32;
            obj.h = (lines.len() as i32 * line_h - 1 + 2 * PLATE_PAD_Y) as u32;
            obj.color = color;
            obj.border_radius = Some(at.icon.cursor_border_radius.min(4));
        }
    }

    // Label shadows, offset by one pixel of the 8 px bitmap font.
    let shadow_off = (i32::from(fs) / 8).max(1);
    if let Some(shadow_color) = at.icon.label_shadow {
        // Shadow for line 1.
        if let Ok(obj) = sdi.get_mut(&names.shadow) {
            if let Some(line) = lines.first() {
                let tw = measure(line);
                obj.x = line_x(tw) + shadow_off;
                obj.y = label_y + shadow_off;
                obj.w = 0;
                obj.h = 0;
                obj.font_size = fs;
                obj.set_text(line);
                obj.text_color = shadow_color;
                obj.visible = true;
                obj.color = Color::rgba(0, 0, 0, 0);
            } else {
                obj.visible = false;
            }
        }
        // Shadow for line 2.
        if let Ok(obj) = sdi.get_mut(&names.shadow2) {
            if lines.len() > 1 {
                let tw = measure(&lines[1]);
                obj.x = line_x(tw) + shadow_off;
                obj.y = label_y + line_h + shadow_off;
                obj.w = 0;
                obj.h = 0;
                obj.font_size = fs;
                obj.set_text(&lines[1]);
                obj.text_color = shadow_color;
                obj.visible = true;
                obj.color = Color::rgba(0, 0, 0, 0);
            } else {
                obj.visible = false;
            }
        }
    } else {
        if let Ok(obj) = sdi.get_mut(&names.shadow) {
            obj.visible = false;
        }
        if let Ok(obj) = sdi.get_mut(&names.shadow2) {
            obj.visible = false;
        }
    }

    // Line 1.
    if let Ok(obj) = sdi.get_mut(&names.label) {
        if let Some(line) = lines.first() {
            let tw = measure(line);
            obj.x = line_x(tw);
            obj.y = label_y;
            obj.w = 0;
            obj.h = 0;
            obj.font_size = fs;
            obj.set_text(line);
            obj.text_color = at.icon.label_color;
            obj.visible = true;
        } else {
            obj.visible = false;
        }
    }
    // Line 2.
    if let Ok(obj) = sdi.get_mut(&names.label2) {
        if lines.len() > 1 {
            let tw = measure(&lines[1]);
            obj.x = line_x(tw);
            obj.y = label_y + line_h;
            obj.w = 0;
            obj.h = 0;
            obj.font_size = fs;
            obj.set_text(&lines[1]);
            obj.text_color = at.icon.label_color;
            obj.visible = true;
        } else {
            obj.visible = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_fit::{ELLIPSIS, text_width};

    #[test]
    fn narrow_cell_ellipsizes_instead_of_overflowing() {
        let lines = wrap_label("Package Manager", 30, 8);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().any(|l| l.ends_with(ELLIPSIS)), "{lines:?}");
        assert!(lines.iter().all(|l| text_width(l, 8) <= 30));
    }

    #[test]
    fn label_plates_are_opt_in_and_mark_the_selection() {
        use super::super::DashboardState;
        use super::super::tests::{test_apps, test_config};
        let mut dash = DashboardState::new(test_config(), test_apps(2));
        let mut at = ActiveTheme::default();
        let mut sdi = SdiRegistry::new();
        dash.update_sdi(&mut sdi, &at);
        assert!(!sdi.get("icon_plate_0").unwrap().visible);

        let (plain, selected) = (Color::rgba(0, 0, 0, 120), Color::rgb(0, 0, 128));
        at.icon.label_bg = Some(plain);
        at.icon.label_selected_bg = Some(selected);
        dash.update_sdi(&mut sdi, &at);
        assert_eq!(sdi.get("icon_plate_0").unwrap().color, selected);
        let plate = sdi.get("icon_plate_1").unwrap();
        assert_eq!(plate.color, plain);
        // The plate encloses the text and stacks right below it.
        let label = sdi.get("icon_label_1").unwrap();
        let text_w = text_width(label.text.as_deref().unwrap(), label.font_size) as i32;
        assert!(plate.x < label.x && plate.x + plate.w as i32 > label.x + text_w);
        assert!(plate.y < label.y && plate.y + plate.h as i32 >= label.y + 8);
        assert!(plate.z < label.z);
    }

    /// The registry breaks z ties by name, which put `icon_shadow_*` on
    /// top of `icon_label_*`.
    #[test]
    fn label_shadow_stacks_below_the_text_and_scales() {
        use super::super::DashboardState;
        use super::super::tests::{test_apps, test_config};
        let mut dash = DashboardState::new(test_config(), test_apps(1));
        for (font, offset) in [(8, 1), (16, 2)] {
            let mut at = ActiveTheme::default();
            at.font_small = font;
            assert!(at.icon.label_shadow.is_some());
            let mut sdi = SdiRegistry::new();
            dash.update_sdi(&mut sdi, &at);
            let (label, shadow) = (
                sdi.get("icon_label_0").unwrap(),
                sdi.get("icon_shadow_0").unwrap(),
            );
            assert!(shadow.z < label.z);
            assert_eq!((shadow.x - label.x, shadow.y - label.y), (offset, offset));
        }
    }

    #[test]
    fn drawn_labels_stay_inside_their_cells() {
        use super::super::tests::test_config;
        use super::super::{AppEntry, DashboardState};
        let at = ActiveTheme::default();
        let mut cfg = test_config();
        cfg.cell_w = 52;
        cfg.grid_w = 104;
        let apps = ["Network", "Settings", "Package Manager", "System Monitor"]
            .iter()
            .map(|t| AppEntry {
                title: t.to_string(),
                path: format!("/apps/{t}"),
                icon_png: Vec::new(),
                color: Color::WHITE,
            })
            .collect();
        let mut dash = DashboardState::new(cfg, apps);
        let mut sdi = SdiRegistry::new();
        dash.update_sdi(&mut sdi, &at);
        let (cell_w, _) = dash.cell_size();
        for (i, &(cx, _)) in dash.page_cell_origins().iter().enumerate() {
            for name in [format!("icon_label_{i}"), format!("icon_label2_{i}")] {
                let obj = sdi.get(&name).expect("label object");
                if !obj.visible {
                    continue;
                }
                let w = text_width(obj.text.as_deref().unwrap_or(""), obj.font_size) as i32;
                assert!(
                    obj.x >= cx && obj.x + w <= cx + cell_w as i32,
                    "{name} ({:?}) overflows its cell",
                    obj.text
                );
            }
        }
    }
}
