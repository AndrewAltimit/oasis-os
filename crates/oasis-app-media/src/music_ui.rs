//! Music Player PSP-style window rendering.
//!
//! The stock PSP Music app has three things on screen while a track
//! plays: a big "album-art" region on the left, the track title, artist and
//! album on the right, and a transport row along the bottom with a progress
//! bar. There is no cover art, so the art region is a coloured tile with a
//! big musical note.
//!
//! All colors come from [`MusicColors`] (skin + `[app_themes.music_player]`)
//! and all font sizes from the active theme. The progress bar reflects
//! the host-reported playback position ([`BrowsingApp::playback`]) and is
//! hidden while no position is known.

use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::error::Result;

use crate::palette::MusicColors;
use crate::{BrowsingApp, Transport};

const PAD: i32 = 12;
const TRANSPORT_H: u32 = 48;

/// Buttons of the transport row, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportButton {
    Previous,
    PlayPause,
    Next,
    Shuffle,
}

const TRANSPORT: [TransportButton; 4] = [
    TransportButton::Previous,
    TransportButton::PlayPause,
    TransportButton::Next,
    TransportButton::Shuffle,
];

/// Content-local `(x, y, w)` of the transport row.
fn transport_row(cw: u32, ch: u32) -> (i32, i32, u32) {
    (
        PAD,
        ch as i32 - TRANSPORT_H as i32 - PAD,
        cw.saturating_sub(PAD as u32 * 2),
    )
}

/// The transport button at a content-local point.
pub(crate) fn transport_button_at(cw: u32, ch: u32, lx: i32, ly: i32) -> Option<TransportButton> {
    let (x, y, w) = transport_row(cw, ch);
    if lx < x || !(y..y + TRANSPORT_H as i32).contains(&ly) {
        return None;
    }
    let slot = (lx - x) as u32 / (w / TRANSPORT.len() as u32).max(1);
    TRANSPORT.get(slot as usize).copied()
}

pub fn draw(
    app: &BrowsingApp,
    cx: i32,
    cy: i32,
    cw: u32,
    ch: u32,
    backend: &mut dyn SdiBackend,
    at: &ActiveTheme,
) -> Result<()> {
    let colors = MusicColors::from_theme(at);
    let font_heading = at.font_heading;
    let font_body = at.font_body;
    let font_hint = at.font_hint;

    backend.fill_rect(cx, cy, cw, ch, colors.bg)?;
    backend.fill_rect(cx, cy, cw, 2, colors.header_rule)?;

    let pad = PAD;
    // Room for the progress bar and the transport row below.
    let art_size = (ch.saturating_sub(TRANSPORT_H + 44)).min(cw / 2).max(80);
    let art_x = cx + pad;
    let art_y = cy + pad;

    // Album-art placeholder: outer frame, accent ring, inner fill, a note.
    backend.fill_rect(art_x, art_y, art_size, art_size, colors.art_frame)?;
    backend.fill_rect(
        art_x + 2,
        art_y + 2,
        art_size - 4,
        art_size - 4,
        colors.art_ring,
    )?;
    backend.fill_rect(
        art_x + 6,
        art_y + 6,
        art_size - 12,
        art_size - 12,
        colors.art_fill,
    )?;
    draw_note(
        backend,
        art_x + art_size as i32 / 2,
        art_y + art_size as i32 / 2,
        art_size as i32 / 24,
        colors.art_glyph,
    )?;

    // Right column: title, filename, metadata.
    let info_x = art_x + art_size as i32 + 16;
    let info_w = (cx + cw as i32 - info_x - pad).max(0) as u32;
    let mut row_y = art_y;
    let line_gap = 4;

    let (title, duration, size_bytes) = app.track_info();
    let title = title.unwrap_or(tr!("media.unknown_track"));
    backend.draw_text_ellipsis(
        if app.transport == Transport::Paused {
            tr!("media.paused")
        } else {
            tr!("media.now_playing")
        },
        info_x,
        row_y,
        font_hint,
        colors.label,
        info_w,
    )?;
    row_y += backend.measure_text_height(font_hint) as i32 + line_gap;
    backend.draw_text_ellipsis(title, info_x, row_y, font_heading, colors.title, info_w)?;
    row_y += backend.measure_text_height(font_heading) as i32 + line_gap;

    let (artist, album) = app.track_credits();
    for (credit, color) in [(artist, colors.title), (album, colors.meta)] {
        if let Some(credit) = credit {
            backend.draw_text_ellipsis(credit, info_x, row_y, font_body, color, info_w)?;
            row_y += backend.measure_text_height(font_body) as i32 + line_gap;
        }
    }

    let file_path = app.content.viewing_file.as_deref().unwrap_or("");
    let file_name = file_path.rsplit('/').next().unwrap_or(file_path);
    let body_h = backend.measure_text_height(font_body) as i32 + line_gap;
    backend.draw_text_ellipsis(file_name, info_x, row_y, font_body, colors.meta, info_w)?;
    row_y += body_h + line_gap * 2;

    // Details that would run into the progress bar or the transport row are
    // left out, the least important (last) ones first.
    let bar_room = if app.playback().is_some() { 20 } else { 0 };
    let floor = cy + transport_row(cw, ch).1 - bar_room;
    let fits = |y: i32| y + body_h - line_gap <= floor;
    if let Some(d) = duration
        && fits(row_y)
    {
        let line = tr!("media.duration", time = d);
        backend.draw_text_ellipsis(&line, info_x, row_y, font_body, colors.meta, info_w)?;
        row_y += body_h;
    }
    if let Some(bytes) = size_bytes
        && fits(row_y)
    {
        let line = tr!("media.size", kb = bytes / 1024);
        backend.draw_text_ellipsis(&line, info_x, row_y, font_body, colors.meta, info_w)?;
        row_y += body_h;
    }
    if app.shuffle() && fits(row_y) {
        backend.draw_text_ellipsis(
            tr!("media.shuffle_on"),
            info_x,
            row_y,
            font_body,
            colors.shuffle_on,
            info_w,
        )?;
    }

    // Transport row along the bottom.
    let (row_x, row_y, inner_w) = transport_row(cw, ch);
    let transport_y = cy + row_y;
    draw_transport(app, backend, &colors, at, cx + row_x, transport_y, inner_w)?;

    // Progress bar just above transport — only when the host has
    // reported a real position for this track.
    if let Some((pos_ms, dur_ms)) = app.playback() {
        let bar_y = transport_y - 14;
        let readout = format!("{} / {}", format_ms(pos_ms), format_ms(dur_ms));
        let readout_w = backend.measure_text(&readout, font_hint);
        let bar_w = inner_w.saturating_sub(readout_w + 8);
        backend.fill_rect(cx + pad, bar_y, bar_w, 4, colors.progress_track)?;
        let fill_w = progress_width(pos_ms, dur_ms, bar_w);
        if fill_w > 0 {
            backend.fill_rect(cx + pad, bar_y, fill_w, 4, colors.progress_fill)?;
        }
        let text_h = backend.measure_text_height(font_hint) as i32;
        backend.draw_text(
            &readout,
            cx + pad + inner_w as i32 - readout_w as i32,
            bar_y + 2 - text_h / 2,
            font_hint,
            colors.progress_text,
        )?;
    }

    Ok(())
}

/// Width of the filled progress portion for `pos_ms` of `dur_ms` on a
/// `bar_w`-pixel bar (clamped to the bar).
pub(crate) fn progress_width(pos_ms: u64, dur_ms: u64, bar_w: u32) -> u32 {
    if dur_ms == 0 {
        return 0;
    }
    let frac = pos_ms.min(dur_ms) as f64 / dur_ms as f64;
    (bar_w as f64 * frac).round() as u32
}

/// `m:ss` (or `h:mm:ss`) readout for a millisecond count.
fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn draw_transport(
    app: &BrowsingApp,
    backend: &mut dyn SdiBackend,
    colors: &MusicColors,
    at: &ActiveTheme,
    x: i32,
    y: i32,
    w: u32,
) -> Result<()> {
    let h = TRANSPORT_H;
    backend.fill_rect(x, y, w, h, colors.transport_bg)?;
    backend.fill_rect(x, y, w, 1, colors.transport_rule)?;

    let slot_w = w / TRANSPORT.len() as u32;
    for (i, button) in TRANSPORT.iter().enumerate() {
        let bx = x + (i as u32 * slot_w) as i32;
        let (bg, fg) = if *button == TransportButton::PlayPause {
            (colors.button_primary_bg, colors.button_primary_text)
        } else {
            (colors.button_bg, colors.button_text)
        };
        let button_w = slot_w.saturating_sub(8);
        backend.fill_rect(bx + 4, y + 8, button_w, h - 16, bg)?;
        let (mx, my) = (bx + slot_w as i32 / 2, y + h as i32 / 2);
        match button {
            TransportButton::Previous => draw_skip(backend, mx, my, -1, fg)?,
            TransportButton::Next => draw_skip(backend, mx, my, 1, fg)?,
            TransportButton::PlayPause if app.transport == Transport::Playing => {
                backend.fill_rect(mx - 6, my - 8, 4, 16, fg)?;
                backend.fill_rect(mx + 2, my - 8, 4, 16, fg)?;
            },
            TransportButton::PlayPause => {
                backend.fill_triangle(mx - 5, my - 8, mx + 8, my, mx - 5, my + 8, fg)?;
            },
            TransportButton::Shuffle => {
                let color = if app.shuffle() { colors.shuffle_on } else { fg };
                let label = tr!("media.shuffle");
                let tw = backend.measure_text(label, at.font_body).min(button_w) as i32;
                let ty = my - backend.measure_text_height(at.font_body) as i32 / 2;
                backend.draw_text_ellipsis(
                    label,
                    mx - tw / 2,
                    ty,
                    at.font_body,
                    color,
                    button_w,
                )?;
            },
        }
    }
    Ok(())
}

/// Previous (`dir` -1) / next (1) symbol: two triangles and a bar.
fn draw_skip(backend: &mut dyn SdiBackend, mx: i32, my: i32, dir: i32, fg: Color) -> Result<()> {
    for start in [-10, -1] {
        let (base, tip) = (mx + dir * start, mx + dir * (start + 9));
        backend.fill_triangle(base, my - 6, tip, my, base, my + 6, fg)?;
    }
    let bar = mx + dir * 9 - i32::from(dir < 0);
    backend.fill_rect(bar, my - 6, 2, 13, fg)
}

/// Two beamed eighth notes around `(mx, my)`, 10 `u` wide. Drawn from
/// shapes because the bitmap font has no note glyph.
fn draw_note(backend: &mut dyn SdiBackend, mx: i32, my: i32, u: i32, color: Color) -> Result<()> {
    let u = u.max(1);
    let (left, right) = (mx - 3 * u, mx + 4 * u);
    let (top, bottom) = (my - 5 * u, my + 4 * u);
    for stem in [left, right] {
        backend.fill_rect(stem, top, u as u32, (bottom - top) as u32, color)?;
        backend.fill_circle(stem - u, bottom, 2 * u as u16, color)?;
    }
    backend.fill_rect(left, top, (right + u - left) as u32, 2 * u as u32, color)
}
