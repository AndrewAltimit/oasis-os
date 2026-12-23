//! Music Player PSP-style window rendering.
//!
//! The stock PSP Music app has three things on screen while a track
//! plays: a big "album-art" region on the left, the track title, artist and
//! album on the right, and a transport row along the bottom with a progress
//! bar. The art region shows the file's cover picture, or a coloured tile with
//! a big musical note. While the user browses, a strip below the listing
//! ([`draw_strip`]) keeps the current track in view.
//!
//! All colors come from [`MusicColors`] (skin + `[app_themes.music_player]`)
//! and all font sizes from the active theme. The progress bar reflects
//! the host-reported playback position ([`BrowsingApp::playback`]) and is
//! hidden while no position is known.

use oasis_app_core::render::draw_status_strip;
use oasis_i18n::{hint, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::color::{legible, lerp_color, over};
use oasis_types::error::Result;
use oasis_types::ipc::RepeatMode;

use crate::BrowsingApp;
use crate::music::{MusicPress, Transport};
use crate::palette::MusicColors;

const PAD: i32 = 12;
const TRANSPORT_H: u32 = 48;

/// Buttons of the transport row, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportButton {
    Previous,
    PlayPause,
    Next,
    Shuffle,
    Repeat,
    /// The volume bar.
    Volume,
}

/// The row's controls and their shares of its width.
const TRANSPORT: [(TransportButton, u32); 6] = [
    (TransportButton::Previous, 3),
    (TransportButton::PlayPause, 3),
    (TransportButton::Next, 3),
    (TransportButton::Shuffle, 3),
    (TransportButton::Repeat, 3),
    (TransportButton::Volume, 5),
];

/// The seek bar's top edge and height, relative to the transport row.
const SEEK_BAR_Y: i32 = -14;
const SEEK_BAR_H: u32 = 4;
/// Inset of the volume bar in its slot.
const VOLUME_PAD: i32 = 8;
/// Width of the play / pause button in the strip below the listing.
pub(crate) const STRIP_BUTTON_W: i32 = 24;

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
    transport_slots(w)
        .find(|(_, sx, sw)| (*sx..sx + *sw as i32).contains(&(lx - x)))
        .map(|(button, ..)| button)
}

/// Each control of a `w` wide transport row with its `(x, width)` in it.
fn transport_slots(w: u32) -> impl Iterator<Item = (TransportButton, i32, u32)> {
    let total: u32 = TRANSPORT.iter().map(|(_, share)| share).sum();
    let mut before = 0;
    TRANSPORT.iter().map(move |&(button, share)| {
        let (start, end) = (w * before / total, w * (before + share) / total);
        before += share;
        (button, start as i32, end - start)
    })
}

/// Whether a content-local `y` is on the seek bar (with some slack, it is
/// thin).
pub(crate) fn on_seek_bar(ch: u32, ly: i32) -> bool {
    let row_y = transport_row(0, ch).1;
    (row_y + SEEK_BAR_Y - 6..row_y + SEEK_BAR_Y + SEEK_BAR_H as i32 + 6).contains(&ly)
}

/// The position content-local `lx` stands for on a `bar_w` wide seek bar.
pub(crate) fn seek_position_at(bar_w: u32, dur_ms: u64, lx: i32) -> u64 {
    let at = (lx - PAD).clamp(0, bar_w as i32) as u64;
    (u128::from(at) * u128::from(dur_ms) / u128::from(bar_w.max(1))) as u64
}

/// The volume (percent, unclamped) content-local `lx` stands for.
pub(crate) fn volume_at(cw: u32, lx: i32) -> i32 {
    let (x, _, w) = transport_row(cw, 0);
    let slot = transport_slots(w).find(|(button, ..)| *button == TransportButton::Volume);
    slot.map_or(0, |(_, sx, sw)| {
        let bar_w = (sw as i32 - 2 * VOLUME_PAD).max(1);
        // Rounded to the nearest percent.
        ((lx - x - sx - VOLUME_PAD) * 200 + bar_w).div_euclid(2 * bar_w)
    })
}

/// Height of the strip below the listing.
pub(crate) fn strip_height(at: &ActiveTheme) -> u32 {
    oasis_types::bitmap_font::bitmap_line_height(at.font_hint) + 10
}

/// The strip below the listing: the current track with a play / pause
/// button, else what the buttons do; the queue length on the right.
pub(crate) fn draw_strip(
    app: &BrowsingApp,
    (x, y, w, h): (i32, i32, u32, u32),
    backend: &mut dyn SdiBackend,
    at: &ActiveTheme,
) -> Result<()> {
    let colors = MusicColors::from_theme(at);
    backend.fill_rect(x, y, w, h, colors.transport_bg)?;
    backend.fill_rect(x, y, w, 1, colors.transport_rule)?;
    let queued = match app.playlist().len() {
        0 => String::new(),
        n => tr!("media.queued", n = n),
    };
    let text_colors = (colors.button_text, colors.meta);
    let Some(title) = app.current_track().and(app.track_info().0) else {
        let (hint, rect) = (hint!("media.hint_list"), (x, y + 1, w, h - 1));
        return draw_status_strip(backend, rect, hint, &queued, at.font_hint, text_colors);
    };
    draw_play_symbol(
        app,
        backend,
        x + STRIP_BUTTON_W / 2,
        y + h as i32 / 2,
        5,
        colors.button_text,
    )?;
    let mut text = title.to_string();
    if let Some(artist) = app.track_credits().0 {
        text = format!("{text} - {artist}");
    }
    let mut right = queued;
    if let Some((pos, dur)) = app.playback() {
        let time = format!("{} / {}", format_ms(pos), format_ms(dur));
        right = if right.is_empty() {
            time
        } else {
            format!("{right}   {time}")
        };
        backend.fill_rect(x, y, progress_width(pos, dur, w), 2, colors.progress_fill)?;
    }
    let rect = (
        x + STRIP_BUTTON_W,
        y + 1,
        w.saturating_sub(STRIP_BUTTON_W as u32),
        h - 1,
    );
    draw_status_strip(backend, rect, &text, &right, at.font_hint, text_colors)
}

/// What pressing play / pause does now: two bars, or a triangle, `r` pixels
/// around `(mx, my)`.
fn draw_play_symbol(
    app: &BrowsingApp,
    backend: &mut dyn SdiBackend,
    mx: i32,
    my: i32,
    r: i32,
    fg: Color,
) -> Result<()> {
    if app.music.transport == Transport::Playing {
        let bar_w = (r / 2) as u32;
        backend.fill_rect(mx - r * 3 / 4, my - r, bar_w, 2 * r as u32, fg)?;
        backend.fill_rect(mx + r / 4, my - r, bar_w, 2 * r as u32, fg)
    } else {
        let x = mx - r * 5 / 8;
        backend.fill_triangle(x, my - r, mx + r, my, x, my + r, fg)
    }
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
    match (app.image_texture(backend), app.decoded_image()) {
        (Some(texture), Some(img)) => {
            // The whole picture, as large as the tile allows.
            let (iw, ih) = (u64::from(img.width.max(1)), u64::from(img.height.max(1)));
            let side = u64::from(art_size - 12);
            let long = iw.max(ih);
            let (w, h) = (
                (iw * side / long).max(1) as u32,
                (ih * side / long).max(1) as u32,
            );
            let (x, y) = ((art_size - w) as i32 / 2, (art_size - h) as i32 / 2);
            backend.blit(texture, art_x + x, art_y + y, w, h)?;
        },
        _ => draw_note(
            backend,
            art_x + art_size as i32 / 2,
            art_y + art_size as i32 / 2,
            art_size as i32 / 24,
            colors.art_glyph,
        )?,
    }

    // Right column: title, filename, metadata.
    let info_x = art_x + art_size as i32 + 16;
    let info_w = (cx + cw as i32 - info_x - pad).max(0) as u32;
    let mut row_y = art_y;
    let line_gap = 4;

    let (title, duration, size_bytes) = app.track_info();
    let title = title.unwrap_or(tr!("media.unknown_track"));
    backend.draw_text_ellipsis(
        if app.music.transport == Transport::Paused {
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
    let repeat = match app.repeat() {
        RepeatMode::Off => None,
        RepeatMode::All => Some(tr!("media.repeat_all")),
        RepeatMode::One => Some(tr!("media.repeat_one")),
    };
    let shuffle = app.shuffle().then_some(tr!("media.shuffle_on"));
    for mode in [shuffle, repeat].into_iter().flatten() {
        if fits(row_y) {
            backend.draw_text_ellipsis(
                mode,
                info_x,
                row_y,
                font_body,
                colors.shuffle_on,
                info_w,
            )?;
            row_y += body_h;
        }
    }

    // Transport row along the bottom.
    let (row_x, row_y, inner_w) = transport_row(cw, ch);
    let transport_y = cy + row_y;
    draw_transport(app, backend, &colors, at, cx + row_x, transport_y, inner_w)?;

    // Progress bar just above transport — only when the host has
    // reported a real position for this track.
    if let Some((pos_ms, dur_ms)) = app.playback() {
        // While the bar is held, where releasing it goes.
        let pos_ms = match app.music.press {
            Some(MusicPress::Seek(at)) => at,
            _ => pos_ms,
        };
        let bar_y = transport_y + SEEK_BAR_Y;
        let readout = format!("{} / {}", format_ms(pos_ms), format_ms(dur_ms));
        let readout_w = backend.measure_text(&readout, font_hint);
        let bar_w = inner_w.saturating_sub(readout_w + 12);
        app.music.seek_bar_w.set(bar_w);
        backend.fill_rect(cx + pad, bar_y, bar_w, SEEK_BAR_H, colors.progress_track)?;
        let fill_w = progress_width(pos_ms, dur_ms, bar_w);
        if fill_w > 0 {
            backend.fill_rect(cx + pad, bar_y, fill_w, SEEK_BAR_H, colors.progress_fill)?;
        }
        let knob = (cx + pad + fill_w as i32, bar_y + SEEK_BAR_H as i32 / 2);
        backend.fill_circle(knob.0, knob.1, 4, colors.progress_fill)?;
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

    for (button, sx, slot_w) in transport_slots(w) {
        let bx = x + sx;
        if button == TransportButton::Volume {
            draw_volume(app, backend, colors, at, (bx, y, slot_w))?;
            continue;
        }
        let (bg, fg) = if button == TransportButton::PlayPause {
            (colors.button_primary_bg, colors.button_primary_text)
        } else {
            (colors.button_bg, colors.button_text)
        };
        let button_w = slot_w.saturating_sub(8);
        backend.fill_rect(bx + 4, y + 8, button_w, h - 16, bg)?;
        let (mx, my) = (bx + slot_w as i32 / 2, y + h as i32 / 2);
        let on = match button {
            TransportButton::Previous => {
                draw_skip(backend, mx, my, -1, fg)?;
                false
            },
            TransportButton::Next => {
                draw_skip(backend, mx, my, 1, fg)?;
                false
            },
            TransportButton::PlayPause => {
                draw_play_symbol(app, backend, mx, my, 8, fg)?;
                false
            },
            TransportButton::Shuffle => {
                draw_shuffle_symbol(backend, mx, my, fg)?;
                app.shuffle()
            },
            TransportButton::Repeat => {
                draw_repeat_symbol(backend, mx, my, fg)?;
                if app.repeat() == RepeatMode::One {
                    // A "1" that fits the loop whatever the skin's font.
                    backend.fill_rect(mx - 2, my - 3, 2, 2, fg)?;
                    backend.fill_rect(mx, my - 4, 2, 8, fg)?;
                }
                app.repeat() != RepeatMode::Off
            },
            TransportButton::Volume => false,
        };
        if on {
            // Lit like a key with a lamp: readable whatever the skin's
            // button colour is.
            let lamp_y = y + h as i32 - 12;
            backend.fill_rect(bx + 4, lamp_y, button_w, 4, colors.shuffle_on)?;
        }
    }
    Ok(())
}

/// The volume bar with its percentage above, in the slot `(x, y, w)`.
fn draw_volume(
    app: &BrowsingApp,
    backend: &mut dyn SdiBackend,
    colors: &MusicColors,
    at: &ActiveTheme,
    (x, y, w): (i32, i32, u32),
) -> Result<()> {
    let inner_w = w.saturating_sub(2 * VOLUME_PAD as u32);
    let label = format!("{}%", app.volume());
    let th = backend.measure_text_height(at.font_hint) as i32;
    let (bx, bar_y) = (x + VOLUME_PAD, y + TRANSPORT_H as i32 - 16);
    let ty = bar_y - 4 - th;
    // A loudspeaker, then the percentage.
    let (sy, text) = (ty + th / 2, colors.button_text);
    backend.fill_rect(bx, sy - 2, 4, 5, text)?;
    backend.fill_triangle(bx + 1, sy, bx + 7, sy - 6, bx + 7, sy + 6, text)?;
    let label_w = inner_w.saturating_sub(12);
    backend.draw_text_ellipsis(&label, bx + 12, ty, at.font_hint, text, label_w)?;
    // The progress colours are paired with the window, not with this row.
    let row_bg = over(colors.transport_bg, colors.bg);
    let fill = legible(colors.progress_fill, row_bg, 3.0);
    backend.fill_rect(bx, bar_y, inner_w, 6, lerp_color(row_bg, fill, 0.3))?;
    let fill_w = inner_w * u32::from(app.volume()) / 100;
    if fill_w > 0 {
        backend.fill_rect(bx, bar_y, fill_w, 6, fill)?;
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

/// Two crossing paths ending in arrow heads.
fn draw_shuffle_symbol(backend: &mut dyn SdiBackend, mx: i32, my: i32, fg: Color) -> Result<()> {
    for dir in [-1, 1] {
        backend.draw_line(mx - 9, my - dir * 5, mx - 5, my - dir * 5, 2, fg)?;
        backend.draw_line(mx - 5, my - dir * 5, mx + 2, my + dir * 5, 2, fg)?;
        backend.draw_line(mx + 2, my + dir * 5, mx + 5, my + dir * 5, 2, fg)?;
        let y = my + dir * 5;
        backend.fill_triangle(mx + 5, y - 4, mx + 10, y, mx + 5, y + 4, fg)?;
    }
    Ok(())
}

/// A loop of two arrows, with room for a digit inside.
fn draw_repeat_symbol(backend: &mut dyn SdiBackend, mx: i32, my: i32, fg: Color) -> Result<()> {
    for dir in [-1, 1] {
        // Right along the top, back left along the bottom.
        let (y, tail, tip) = (my + dir * 8, mx + dir * 11, mx - dir * 5);
        backend.fill_rect(tail.min(tip), y - 1, 16, 2, fg)?;
        backend.fill_rect(tail - 1, y.min(y - dir * 5), 2, 6, fg)?;
        backend.fill_triangle(tip, y - 4, tip - dir * 5, y, tip, y + 4, fg)?;
    }
    Ok(())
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
