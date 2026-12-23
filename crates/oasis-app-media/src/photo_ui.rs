//! Photo Viewer window rendering: actual image pixels + overlay chrome.
//!
//! Uploads the decoded RGBA buffer to the backend as a texture once per
//! opened image (cached in `BrowsingApp::cached_photo_texture`), then
//! blits it centered with aspect-preserving fit-or-zoom each frame, and
//! draws a small filename/dimensions footer on top. `open_file` parks
//! the previous texture in `stale_photo_texture` so we can destroy it
//! here on the first render of the new image.

use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::error::Result;

use crate::BrowsingApp;
use crate::image::DecodedImage;
use crate::palette::PhotoColors;

/// Height of the filename strip below the image.
pub(crate) fn footer_height(at: &ActiveTheme) -> u32 {
    oasis_types::bitmap_font::bitmap_line_height(at.font_hint) + 8
}

/// Drawn size of `img`: fitted (never enlarged) into `area`, then zoomed.
pub(crate) fn zoomed_size(img: &DecodedImage, zoom: u32, area: (u32, u32)) -> (u32, u32) {
    let scale = (area.0 as f32 / img.width as f32)
        .min(area.1 as f32 / img.height as f32)
        .min(1.0)
        * zoom as f32;
    (
        (img.width as f32 * scale).max(1.0) as u32,
        (img.height as f32 * scale).max(1.0) as u32,
    )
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
    let colors = PhotoColors::from_theme(at);
    backend.fill_rect(cx, cy, cw, ch, colors.bg)?;

    let footer_h = footer_height(at);
    let img_h = ch.saturating_sub(footer_h);

    // Destroy any textures left over from previous images. `open_file`
    // and `inherit_textures_from` stash old handles here because they
    // don't have backend access; a runner that cycles through several
    // photos in a tick can accumulate multiple entries.
    for stale in app.stale_photo_textures.borrow_mut().drain(..) {
        let _ = backend.destroy_texture(stale);
    }

    if let Some(img) = app.decoded_image() {
        let tex = match app.cached_photo_texture.get() {
            Some(t) => t,
            None => match backend.load_texture(img.width, img.height, &img.rgba) {
                Ok(t) => {
                    app.cached_photo_texture.set(Some(t));
                    t
                },
                Err(e) => {
                    log::warn!("photo viewer: load_texture failed: {e}");
                    draw_footer(app, cx, cy, cw, ch, footer_h, backend, at)?;
                    return Ok(());
                },
            },
        };

        // Zoomed in, the image overflows the area; the pan offset picks
        // the visible part.
        let (draw_w, draw_h) = zoomed_size(img, app.zoom_level(), (cw, img_h));
        let (pan_x, pan_y) = app.pan();
        let draw_x = cx + (cw as i32 - draw_w as i32) / 2 + pan_x;
        let draw_y = cy + (img_h as i32 - draw_h as i32) / 2 + pan_y;

        let _ = backend.blit(tex, draw_x, draw_y, draw_w, draw_h);
    } else {
        // Couldn't decode — show a centered placeholder with the
        // metadata we do have.
        backend.fill_rect(
            cx + cw as i32 / 4,
            cy + img_h as i32 / 4,
            cw / 2,
            img_h / 2,
            colors.placeholder_bg,
        )?;
        let msg = tr!("media.no_preview");
        let msg_w = backend.measure_text(msg, at.font_body) as i32;
        let msg_h = backend.measure_text_height(at.font_body) as i32;
        backend.draw_text(
            msg,
            cx + (cw as i32 - msg_w) / 2,
            cy + (img_h as i32 - msg_h) / 2,
            at.font_body,
            colors.placeholder_text,
        )?;
    }

    draw_footer(app, cx, cy, cw, ch, footer_h, backend, at)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_footer(
    app: &BrowsingApp,
    cx: i32,
    cy: i32,
    cw: u32,
    ch: u32,
    footer_h: u32,
    backend: &mut dyn SdiBackend,
    at: &ActiveTheme,
) -> Result<()> {
    let colors = PhotoColors::from_theme(at);
    let fy = cy + ch as i32 - footer_h as i32;
    backend.fill_rect(cx, fy, cw, footer_h, colors.footer_bg)?;
    let text_y = fy + (footer_h as i32 - backend.measure_text_height(at.font_hint) as i32) / 2;

    let path = app.content.viewing_file.as_deref().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or(path);

    let dim_text = app
        .decoded_image()
        .map(|img| format!("  {}x{}", img.source_size.0, img.source_size.1))
        .unwrap_or_default();
    let zoom_text = if app.zoom_level() > 1 {
        format!("  {}x", app.zoom_level())
    } else {
        String::new()
    };
    let slideshow = if app.slideshow_active() {
        format!("  {}", tr!("media.slideshow"))
    } else {
        String::new()
    };
    let line = format!("{name}{dim_text}{zoom_text}{slideshow}");

    // Right-aligned key hint (measured), dropped when it would collide
    // with the filename on narrow windows.
    let hint = if app.zoom_level() > 1 {
        tr!("media.hint_zoomed")
    } else {
        tr!("media.hint_photo")
    };
    let hint_w = backend.measure_text(hint, at.font_hint) as i32;
    let hint_x = cx + cw as i32 - hint_w - 8;
    let line_w = backend.measure_text(&line, at.font_hint) as i32;
    let show_hint = hint_x > cx + 6 + line_w + 8;
    let line_max_w = if show_hint {
        (hint_x - cx - 14).max(0) as u32
    } else {
        cw.saturating_sub(12)
    };

    backend.draw_text_ellipsis(
        &line,
        cx + 6,
        text_y,
        at.font_hint,
        colors.footer_text,
        line_max_w,
    )?;
    if show_hint {
        backend.draw_text(hint, hint_x, text_y, at.font_hint, colors.hint_text)?;
    }
    Ok(())
}
