//! Dashboard icons, button hints and view headers.

use oasis_backend_psp::{Color, PspBackend, SCREEN_WIDTH};

use crate::theme::*;
use crate::types::{APPS, AppEntry};

use oasis_core::active_theme::ActiveTheme;

// ---------------------------------------------------------------------------
// Dashboard rendering
// ---------------------------------------------------------------------------

pub(crate) fn draw_dashboard(backend: &mut PspBackend, page: usize, at: &ActiveTheme) {
    let page_start = page * ICONS_PER_PAGE;
    let page_end = (page_start + ICONS_PER_PAGE).min(APPS.len());
    let page_count = page_end - page_start;

    for i in 0..page_count {
        let app = &APPS[page_start + i];
        let col = (i % GRID_COLS) as i32;
        let row = (i / GRID_COLS) as i32;
        let cell_x = GRID_PAD_X + col * CELL_W;
        let cell_y = CONTENT_TOP as i32 + GRID_PAD_Y + row * CELL_H;
        let ix = cell_x + (CELL_W - ICON_W as i32) / 2;
        let iy = cell_y + 1;

        draw_icon(backend, app, ix, iy, at);

        // Label below icon. Drop-shadow only when the theme calls for one
        // (light text on dark bg looks better unshadowed).
        let label_y = iy + ICON_H as i32 + ICON_LABEL_PAD;
        let max_w = CELL_W - 2;
        let label_x = cell_x + (CELL_W - backend.measure_label(app.title, max_w)) / 2;
        if let Some(shadow) = at.icon.label_shadow {
            backend.draw_label(app.title, label_x + 1, label_y + 1, max_w, shadow);
        }
        backend.draw_label(app.title, label_x, label_y, max_w, at.icon.label_color);
    }

    // Icon selection is now cursor-based (no grid selector box).
}

/// Draw a PSIX document-style icon with 6 layers:
/// shadow, outline, body, stripe, fold, app graphic.
///
/// Body/outline/fold/shadow colors come from `at.icon.*` so each theme
/// can repaint the icon paper while the per-app accent stripe stays
/// distinct between apps.
fn draw_icon(backend: &mut PspBackend, app: &AppEntry, ix: i32, iy: i32, at: &ActiveTheme) {
    backend.fill_rect_inner(ix + 2, iy + 3, ICON_W + 2, ICON_H + 1, at.icon.shadow_color);
    backend.fill_rect_inner(
        ix - 1,
        iy - 1,
        ICON_W + 2,
        ICON_H + 2,
        at.icon.outline_color,
    );
    backend.fill_rect_inner(ix, iy, ICON_W, ICON_H, at.icon.body_color);
    backend.fill_rect_inner(ix, iy, ICON_W - ICON_FOLD_SIZE, ICON_STRIPE_H, app.color);
    backend.fill_rect_inner(
        ix + ICON_W as i32 - ICON_FOLD_SIZE as i32,
        iy,
        ICON_FOLD_SIZE,
        ICON_FOLD_SIZE,
        at.icon.fold_color,
    );

    let gfx_w = ICON_W - 2 * ICON_GFX_PAD;
    let gx = ix + ICON_GFX_PAD as i32;
    let gy = iy + ICON_STRIPE_H as i32 + 3;
    let c = app.color;
    let gfx_color = Color::rgba(
        c.r.saturating_add(30),
        c.g.saturating_add(10),
        c.b.saturating_add(30),
        200,
    );
    backend.fill_rect_inner(gx, gy, gfx_w, ICON_GFX_H, gfx_color);

    // Per-app mini-graphic symbol.
    draw_icon_graphic(backend, app.id, gx, gy, gfx_w, ICON_GFX_H);
}

/// Draw a recognizable per-app symbol inside the icon graphic area.
fn draw_icon_graphic(backend: &mut PspBackend, app_id: &str, gx: i32, gy: i32, gw: u32, gh: u32) {
    let s = ICON_SYM_CLR;
    let cx = gx + gw as i32 / 2;
    let cy = gy + gh as i32 / 2;

    match app_id {
        "filemgr" => {
            // Folder: body rect + tab on top-left.
            backend.fill_rect_inner(cx - 6, cy - 2, 12, 6, s);
            backend.fill_rect_inner(cx - 6, cy - 4, 5, 2, s);
        },
        "settings" => {
            // Gear: cross pattern.
            backend.fill_rect_inner(cx - 4, cy - 1, 8, 2, s);
            backend.fill_rect_inner(cx - 1, cy - 4, 2, 8, s);
            backend.fill_rect_inner(cx - 3, cy - 3, 2, 2, s);
            backend.fill_rect_inner(cx + 1, cy - 3, 2, 2, s);
            backend.fill_rect_inner(cx - 3, cy + 1, 2, 2, s);
        },
        "network" => {
            // WiFi arcs: 3 horizontal bars widening bottom-up.
            backend.fill_rect_inner(cx - 1, cy + 1, 3, 2, s);
            backend.fill_rect_inner(cx - 4, cy - 1, 9, 2, s);
            backend.fill_rect_inner(cx - 6, cy - 3, 13, 2, s);
        },
        "terminal" => {
            // >_ prompt text.
            backend.draw_text_inner(">_", cx - 8, cy - 3, 8, s);
        },
        "music" => {
            // Music note: stem + filled head.
            backend.fill_rect_inner(cx + 1, cy - 4, 2, 8, s);
            backend.fill_rect_inner(cx - 2, cy + 1, 4, 3, s);
        },
        "photos" => {
            // Mountain/landscape: stepped pyramid.
            backend.fill_rect_inner(cx - 6, cy + 1, 13, 2, s);
            backend.fill_rect_inner(cx - 4, cy - 1, 9, 2, s);
            backend.fill_rect_inner(cx - 1, cy - 3, 3, 2, s);
        },
        "packages" => {
            // Box/crate: outlined rect + cross divider.
            backend.fill_rect_inner(cx - 5, cy - 4, 11, 1, s);
            backend.fill_rect_inner(cx - 5, cy + 3, 11, 1, s);
            backend.fill_rect_inner(cx - 5, cy - 4, 1, 8, s);
            backend.fill_rect_inner(cx + 5, cy - 4, 1, 8, s);
            backend.fill_rect_inner(cx, cy - 4, 1, 8, s);
        },
        "sysmon" => {
            // Bar chart: 3 vertical bars at different heights.
            backend.fill_rect_inner(cx - 5, cy, 3, 4, s);
            backend.fill_rect_inner(cx - 1, cy - 2, 3, 6, s);
            backend.fill_rect_inner(cx + 3, cy - 4, 3, 8, s);
        },
        "browser" => {
            // Globe: circle outline approximation.
            backend.fill_rect_inner(cx - 5, cy - 1, 11, 2, s);
            backend.fill_rect_inner(cx - 1, cy - 5, 2, 10, s);
            backend.fill_rect_inner(cx - 4, cy - 4, 1, 8, s);
            backend.fill_rect_inner(cx + 4, cy - 4, 1, 8, s);
            backend.fill_rect_inner(cx - 3, cy - 5, 7, 1, s);
            backend.fill_rect_inner(cx - 3, cy + 4, 7, 1, s);
        },
        "radio" => {
            // Radio waves: antenna dot + arcs.
            backend.fill_rect_inner(cx - 1, cy + 1, 3, 2, s);
            backend.fill_rect_inner(cx - 3, cy - 1, 2, 3, s);
            backend.fill_rect_inner(cx + 2, cy - 1, 2, 3, s);
            backend.fill_rect_inner(cx - 5, cy - 3, 2, 5, s);
            backend.fill_rect_inner(cx + 4, cy - 3, 2, 5, s);
        },
        "tvguide" => {
            // TV set: antenna, screen frame, stand.
            backend.fill_rect_inner(cx - 3, cy - 6, 1, 2, s);
            backend.fill_rect_inner(cx + 2, cy - 6, 1, 2, s);
            backend.fill_rect_inner(cx - 7, cy - 4, 14, 1, s);
            backend.fill_rect_inner(cx - 7, cy + 3, 14, 1, s);
            backend.fill_rect_inner(cx - 7, cy - 3, 1, 6, s);
            backend.fill_rect_inner(cx + 6, cy - 3, 1, 6, s);
            backend.fill_rect_inner(cx - 3, cy + 5, 6, 1, s);
        },
        "games" => {
            // Gamepad: body, D-pad, two buttons.
            let gap = Color::rgba(0, 0, 0, 160);
            backend.fill_rect_inner(cx - 7, cy - 3, 14, 6, s);
            backend.fill_rect_inner(cx - 7, cy + 3, 4, 2, s);
            backend.fill_rect_inner(cx + 3, cy + 3, 4, 2, s);
            backend.fill_rect_inner(cx - 5, cy - 1, 3, 1, gap);
            backend.fill_rect_inner(cx - 4, cy - 2, 1, 3, gap);
            backend.fill_rect_inner(cx + 1, cy, 1, 1, gap);
            backend.fill_rect_inner(cx + 4, cy - 1, 1, 1, gap);
        },
        _ => {},
    }
}

// ---------------------------------------------------------------------------
// Shared UI helpers (button hints, view headers)
// ---------------------------------------------------------------------------

/// Draw contextual button hints at the bottom of the content area.
pub(crate) fn draw_button_hints(backend: &mut PspBackend, hints: &[(&str, &str)]) {
    let y = BOTTOMBAR_Y - HINT_Y_OFFSET;
    backend.fill_rect_inner(0, y, SCREEN_WIDTH, HINT_Y_OFFSET as u32, HINT_BG);
    let mut x = 6i32;
    for (btn, label) in hints {
        backend.draw_text_inner(btn, x, y + 1, 8, HINT_BTN_CLR);
        x += text_width(btn) + 3;
        backend.draw_text_inner(label, x, y + 1, 8, HINT_TEXT_CLR);
        x += text_width(label) + 10;
    }
}

/// Draw a consistent view header with colored title and optional path.
pub(crate) fn draw_view_header(
    backend: &mut PspBackend,
    title: &str,
    title_clr: Color,
    path: Option<&str>,
) {
    backend.draw_text_inner(title, 4, CONTENT_TOP as i32 + 3, 8, title_clr);
    if let Some(p) = path {
        let path_x = 4 + text_width(title) + 12;
        backend.draw_text_inner(
            p,
            path_x,
            CONTENT_TOP as i32 + 3,
            8,
            Color::rgb(160, 160, 160),
        );
    }
    backend.fill_rect_inner(
        0,
        FM_START_Y - 2,
        SCREEN_WIDTH,
        1,
        Color::rgba(255, 255, 255, 40),
    );
}
