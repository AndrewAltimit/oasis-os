//! `SdiBatch` overrides and the inline-JS loops behind them.
//!
//! The default implementations in `oasis-types` issue one `fill_rect` /
//! `draw_text_styled` per item, which on WASM means one wasm-bindgen -> JS
//! round trip per item. These collapse a batch into a single round trip:
//!
//! - **`submit_rect_batch`** passes one `Float32Array` view over WASM
//!   linear memory (zero-copy), `[x, y, w, h, rgba, ...]` in device pixels,
//!   and runs the `fillRect` loop in JS.
//! - **`submit_text_batch`** collects the glyphs of every item into one
//!   [`GlyphRun`](crate::glyphs::GlyphRun), exactly the ones
//!   `draw_text_styled` would draw, and copies them from the glyph atlas in
//!   one JS loop.
//!
//! Both create the `Float32Array` view *immediately* before the JS call and
//! do not allocate in between: `Float32Array::view` aliases WASM memory and
//! is invalidated by any intervening memory growth.

use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

use oasis_types::backend::{BatchRect, BatchText, SdiBatch};
use oasis_types::error::Result;

use crate::renderer::WasmBackend;

#[wasm_bindgen(inline_js = r#"
// Fill rectangles, five floats each: [x, y, w, h, color index].
// `colors` holds the CSS colors the indices refer to.
export function oasis_submit_rects(ctx, data, colors) {
  let last = -1;
  for (let o = 0; o < data.length; o += 5) {
    const c = data[o + 4];
    if (c !== last) { ctx.fillStyle = colors[c]; last = c; }
    ctx.fillRect(data[o], data[o + 1], data[o + 2], data[o + 3]);
  }
}

// Copy glyph cells from `atlas`, six floats each: [sx, sy, w, h, x, y].
export function oasis_submit_glyphs(ctx, atlas, data) {
  for (let o = 0; o < data.length; o += 6) {
    const w = data[o + 2], h = data[o + 3];
    ctx.drawImage(atlas, data[o], data[o + 1], w, h, data[o + 4], data[o + 5], w, h);
  }
}
"#)]
extern "C" {
    fn oasis_submit_rects(
        ctx: &CanvasRenderingContext2d,
        data: &js_sys::Float32Array,
        colors: &js_sys::Array,
    );
    #[wasm_bindgen(catch)]
    fn oasis_submit_glyphs(
        ctx: &CanvasRenderingContext2d,
        atlas: &HtmlCanvasElement,
        data: &js_sys::Float32Array,
    ) -> std::result::Result<(), JsValue>;
}

/// Copy the glyphs in `data` (see `GlyphRun`) from `atlas` onto `ctx`.
pub(crate) fn draw_glyphs(
    ctx: &CanvasRenderingContext2d,
    atlas: &HtmlCanvasElement,
    data: &[f32],
) -> std::result::Result<(), JsValue> {
    // SAFETY: the view aliases WASM memory backing `data`; nothing allocates
    // on the WASM side between creating it and the call returning, so its
    // pointer stays valid.
    unsafe { oasis_submit_glyphs(ctx, atlas, &js_sys::Float32Array::view(data)) }
}

impl SdiBatch for WasmBackend {
    fn submit_rect_batch(&mut self, rects: &[BatchRect]) -> Result<()> {
        // Skip zero-area and fully transparent rects to match `fill_rect`.
        let colors = js_sys::Array::new();
        let mut last = None;
        let mut data: Vec<f32> = Vec::with_capacity(rects.len() * 5);
        for r in rects {
            if r.w == 0 || r.h == 0 || r.color.a == 0 {
                continue;
            }
            // Runs of one color share an entry; repeats further apart just
            // get another one.
            if last != Some(r.color) {
                last = Some(r.color);
                colors.push(&JsValue::from_str(self.css(r.color)));
            }
            let (x, y, w, h) = self.device_rect(r.x, r.y, r.w, r.h);
            let index = (colors.length() - 1) as f32;
            data.extend_from_slice(&[x as f32, y as f32, w as f32, h as f32, index]);
        }
        if data.is_empty() {
            return Ok(());
        }
        // The loop leaves its last color as the fill style.
        self.forget_fill();
        // SAFETY: as in `draw_glyphs`: no allocation between the view's
        // creation and the end of the call.
        unsafe {
            oasis_submit_rects(&self.ctx, &js_sys::Float32Array::view(&data), &colors);
        }
        Ok(())
    }

    fn submit_text_batch(
        &mut self,
        texts: &[BatchText<'_>],
        font_size: u16,
        bold: bool,
        italic: bool,
    ) -> Result<()> {
        for t in texts {
            self.queue_text(t.text, t.x, t.y, font_size, t.color, bold, italic)?;
        }
        self.flush_text()
    }
}
