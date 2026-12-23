//! `SdiBackend` implementation using the Canvas 2D API.
//!
//! Callers pass virtual pixels; every draw converts them to device pixels
//! (see `device.rs`), and render targets have the same density.

use std::collections::HashMap;

use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

use oasis_types::backend::{
    BlendMode, Color, RenderTargetId, SdiCore, SdiRenderTarget, SdiText, SdiVector, TextureId,
    clamp_sweep, render_target_not_found, texture_not_found, validate_rgba_data,
};
use oasis_types::error::{OasisError, Result};
use oasis_types::geometry::ClipRect;

use crate::clip::{ScaledContext, SurfaceClip};
use crate::device::DeviceScale;
use crate::font;
use crate::glyphs::{GlyphAtlas, GlyphRun, Lookup};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(crate) fn js_err<E: std::fmt::Debug>(e: E) -> OasisError {
    OasisError::Backend(format!("{e:?}").into())
}

/// `getImageData` of a rectangle in virtual pixels: at a higher density, one
/// device pixel out of each virtual one (read through a copy of its own,
/// which a tainted source may taint).
fn virtual_pixels(
    canvas: &HtmlCanvasElement,
    ctx: &CanvasRenderingContext2d,
    scale: DeviceScale,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> std::result::Result<ImageData, JsValue> {
    if scale.is_one() {
        return ctx.get_image_data(x, y, w, h);
    }
    let s = scale.get();
    let (_copy, small) =
        make_canvas(w as u32, h as u32).map_err(|e| JsValue::from_str(&e.to_string()))?;
    small.set_image_smoothing_enabled(false);
    small.draw_image_with_html_canvas_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
        canvas,
        x * s,
        y * s,
        w * s,
        h * s,
        0.0,
        0.0,
        w,
        h,
    )?;
    small.get_image_data(0.0, 0.0, w, h)
}

/// Whether a thrown JS value is a `SecurityError` `DOMException`.
fn is_security_error(e: &wasm_bindgen::JsValue) -> bool {
    js_sys::Reflect::get(e, &wasm_bindgen::JsValue::from_str("name"))
        .ok()
        .and_then(|name| name.as_string())
        .is_some_and(|name| name == "SecurityError")
}

pub(crate) fn get_2d_context(canvas: &HtmlCanvasElement) -> Result<CanvasRenderingContext2d> {
    canvas
        .get_context("2d")
        .map_err(js_err)?
        .ok_or_else(|| OasisError::Backend("no 2d context".into()))?
        .dyn_into::<CanvasRenderingContext2d>()
        .map_err(js_err)
}

/// An offscreen `<canvas>` of `w` x `h` pixels and its context.
pub(crate) fn make_canvas(w: u32, h: u32) -> Result<(HtmlCanvasElement, CanvasRenderingContext2d)> {
    let doc = web_sys::window()
        .ok_or_else(|| OasisError::Backend("no window".into()))?
        .document()
        .ok_or_else(|| OasisError::Backend("no document".into()))?;
    let el = doc.create_element("canvas").map_err(js_err)?;
    let canvas = el.dyn_into::<HtmlCanvasElement>().map_err(js_err)?;
    canvas.set_width(w);
    canvas.set_height(h);
    let ctx = get_2d_context(&canvas)?;
    Ok((canvas, ctx))
}

fn color_key(c: Color) -> u32 {
    u32::from_be_bytes([c.r, c.g, c.b, c.a])
}

/// Return cached CSS color string, allocating only on first use per color.
pub(crate) fn cached_css_color(cache: &mut HashMap<u32, String>, c: Color) -> &str {
    // Fades and animated colors produce new values for as long as the page
    // is open; start over rather than keep them all.
    if cache.len() >= MAX_COLOR_CACHE_SIZE {
        cache.clear();
    }
    cache.entry(color_key(c)).or_insert_with(|| {
        if c.a == 255 {
            format!("rgb({},{},{})", c.r, c.g, c.b)
        } else {
            format!("rgba({},{},{},{})", c.r, c.g, c.b, f64::from(c.a) / 255.0)
        }
    })
}

// ---------------------------------------------------------------------------
// Texture storage
// ---------------------------------------------------------------------------

pub(crate) struct TextureData {
    pub(crate) canvas: HtmlCanvasElement,
    /// Whether the pixels are ours and never change (`load_texture`), as
    /// opposed to a canvas someone else paints into (video, thumbnails).
    fixed: bool,
    /// The size a large fixed texture was last smoothly scaled to, and a
    /// copy at that size once it is wanted a second time.
    scaled: Option<(u32, u32, Option<HtmlCanvasElement>)>,
}

/// Scaled textures of at least this many device pixels are kept.
const MIN_SCALED_COPY_PIXELS: f64 = 256.0 * 256.0;

/// The reusable offscreen canvas tinted blits compose in (see
/// `WasmBackend::blit_tinted_region`). It only grows, so steady-state
/// tinting allocates nothing.
pub(crate) struct TintScratch {
    pub(crate) canvas: HtmlCanvasElement,
    pub(crate) ctx: CanvasRenderingContext2d,
}

// ---------------------------------------------------------------------------
// WasmBackend
// ---------------------------------------------------------------------------

/// Cached CSS color strings before the cache starts over.
const MAX_COLOR_CACHE_SIZE: usize = 4096;

/// A single offscreen render target: its canvas element plus a
/// cached 2D context so we don't pay `getContext("2d")` per bind.
pub(crate) struct RenderTargetData {
    pub(crate) canvas: HtmlCanvasElement,
    pub(crate) ctx: CanvasRenderingContext2d,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Density the target was created at.
    scale: DeviceScale,
}

/// Saved framebuffer state pushed onto the bind stack during
/// `bind_render_target`.
struct SavedSurface {
    prev_id: Option<u64>,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    width: u32,
    height: u32,
    scale: DeviceScale,
    /// The parent's clip + translate state (its `ctx` keeps its clip save
    /// level while the target is bound).
    clip: SurfaceClip,
}

pub struct WasmBackend {
    pub(crate) canvas: HtmlCanvasElement,
    pub(crate) ctx: CanvasRenderingContext2d,
    /// Size of the bound surface in virtual pixels.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Device pixels per virtual pixel of the bound surface.
    pub(crate) scale: DeviceScale,
    pub(crate) textures: HashMap<u64, TextureData>,
    pub(crate) next_texture_id: u64,
    /// Clip + translate stacks of the bound surface and the clip applied
    /// on `ctx` (one `save()` level; see [`crate::clip`]).
    pub(crate) clip: SurfaceClip,
    pub(crate) color_cache: HashMap<u32, String>,
    /// Rendered glyphs, created with the first text.
    glyphs: Option<GlyphAtlas>,
    /// Glyphs collected for the next `drawImage` loop.
    glyph_run: GlyphRun,
    /// The solid color `ctx.fillStyle` is known to hold, so consecutive
    /// fills of one color set it once. Forgotten whenever the context's
    /// state changes some other way (`restore()`, a gradient, a rebind).
    fill: Option<u32>,
    /// What `ctx.imageSmoothingEnabled` is known to hold.
    smoothing: Option<bool>,
    pub(crate) gradient_cache: HashMap<crate::gradients::GradientCacheKey, web_sys::CanvasGradient>,
    /// Offscreen render targets (compositor PR4). Each is a
    /// separate `<canvas>` element plus cached context.
    pub(crate) render_targets: HashMap<u64, RenderTargetData>,
    /// Stack of saved framebuffer states for nested compositing.
    render_target_bind_stack: Vec<SavedSurface>,
    /// Currently bound render target (`None` = framebuffer).
    pub(crate) current_render_target: Option<u64>,
    /// Monotonic counter for render-target ids.
    next_render_target_id: u64,
    /// Scratch canvas for tinted blits, created on first use.
    pub(crate) tint_scratch: Option<TintScratch>,
}

impl WasmBackend {
    /// Create a new WASM backend attached to a `<canvas>` element.
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self> {
        let ctx = get_2d_context(&canvas)?;

        let width = canvas.width();
        let height = canvas.height();

        Ok(Self {
            canvas,
            ctx,
            width,
            height,
            scale: DeviceScale::ONE,
            textures: HashMap::new(),
            next_texture_id: 1,
            clip: SurfaceClip::default(),
            color_cache: HashMap::new(),
            glyphs: None,
            glyph_run: GlyphRun::default(),
            fill: None,
            smoothing: None,
            gradient_cache: HashMap::new(),
            render_targets: HashMap::new(),
            render_target_bind_stack: Vec::new(),
            current_render_target: None,
            next_render_target_id: 1,
            tint_scratch: None,
        })
    }

    /// Draw the page canvas at `requested` device pixels per virtual pixel
    /// from now on. Returns whether that changed anything; if so the canvas
    /// is blank and every render target the caller kept is of the old
    /// density. Call it between frames, with no render target bound.
    pub(crate) fn set_device_scale(&mut self, requested: f64) -> bool {
        let scale = DeviceScale::for_screen(requested, self.width, self.height);
        if scale == self.scale || !self.render_target_bind_stack.is_empty() {
            return false;
        }
        self.scale = scale;
        self.size_canvas();
        true
    }

    /// Give the page canvas its backing-store size. Resizing a canvas
    /// resets its whole 2D context state (save stack and clip included), so
    /// everything known about that state starts over too.
    fn size_canvas(&mut self) {
        let (w, h) = self.scale.surface(self.width, self.height);
        self.canvas.set_width(w);
        self.canvas.set_height(h);
        self.clip.forget();
        self.forget_context_state();
        self.gradient_cache.clear();
        self.tint_scratch = None;
    }

    /// The bound surface's context stopped being in a known state.
    fn forget_context_state(&mut self) {
        self.fill = None;
        self.smoothing = None;
    }

    /// `ctx.fillStyle` was set to something other than a tracked color.
    pub(crate) fn forget_fill(&mut self) {
        self.fill = None;
    }

    /// Change the clip on the bound context (which may `restore()` it).
    pub(crate) fn change_clip(&mut self, f: impl FnOnce(&mut SurfaceClip, &ScaledContext<'_>)) {
        f(&mut self.clip, &ScaledContext::new(&self.ctx, self.scale));
        self.forget_context_state();
    }

    /// The CSS string for `color`.
    pub(crate) fn css(&mut self, color: Color) -> &str {
        cached_css_color(&mut self.color_cache, color)
    }

    /// Set `ctx.fillStyle` to `color`.
    pub(crate) fn set_fill(&mut self, color: Color) {
        let key = color_key(color);
        if self.fill != Some(key) {
            let css = cached_css_color(&mut self.color_cache, color);
            self.ctx.set_fill_style_str(css);
            self.fill = Some(key);
        }
    }

    /// Set the stroke color and the line width in device pixels.
    pub(crate) fn set_stroke(&mut self, color: Color, line_width: f64) {
        let css = cached_css_color(&mut self.color_cache, color);
        self.ctx.set_stroke_style_str(css);
        self.ctx.set_line_width(line_width);
    }

    /// The translated position of `(x, y)` in virtual pixels.
    pub(crate) fn translate(&self, x: i32, y: i32) -> (f64, f64) {
        self.clip.translate.translate_f64(x, y)
    }

    /// `(x, y)`, moved by `nudge` virtual pixels each way, on the backing
    /// store. Not rounded: for curves and diagonals.
    pub(crate) fn device_point(&self, x: i32, y: i32, nudge: f64) -> (f64, f64) {
        let (x, y) = self.translate(x, y);
        (self.scale.len(x + nudge), self.scale.len(y + nudge))
    }

    /// A rectangle on the backing store, on whole device pixels.
    pub(crate) fn device_rect(&self, x: i32, y: i32, w: u32, h: u32) -> (f64, f64, f64, f64) {
        let (x, y) = self.translate(x, y);
        self.scale.rect(x, y, f64::from(w), f64::from(h))
    }

    /// Whether an image of `src` pixels should be smoothed when drawn over
    /// `dst` device pixels: always, except at whole multiples, where the
    /// nearest pixel *is* the image, enlarged.
    fn wants_smoothing(src: (f64, f64), dst: (f64, f64)) -> bool {
        let whole = |s: f64, d: f64| s > 0.0 && d >= s && (d / s).fract() == 0.0;
        !(whole(src.0, dst.0) && whole(src.1, dst.1))
    }

    /// `drawImage` the `src` rectangle of `image` over the device rectangle
    /// `dst`.
    pub(crate) fn draw_image(
        &mut self,
        image: &HtmlCanvasElement,
        src: (f64, f64, f64, f64),
        dst: (f64, f64, f64, f64),
    ) -> Result<()> {
        let smooth = Self::wants_smoothing((src.2, src.3), (dst.2, dst.3));
        if self.smoothing != Some(smooth) {
            self.ctx.set_image_smoothing_enabled(smooth);
            self.smoothing = Some(smooth);
        }
        self.ctx
            .draw_image_with_html_canvas_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
                image, src.0, src.1, src.2, src.3, dst.0, dst.1, dst.2, dst.3,
            )
            .map_err(js_err)
    }

    /// Draw `image` from the top left corner over `size` virtual pixels.
    pub(crate) fn draw_screen_image(&mut self, image: &HtmlCanvasElement, size: (f64, f64)) {
        let src = (
            0.0,
            0.0,
            f64::from(image.width()),
            f64::from(image.height()),
        );
        let dst = self.scale.rect(0.0, 0.0, size.0, size.1);
        if let Err(e) = self.draw_image(image, src, dst) {
            log::warn!("wallpaper: {e}");
        }
    }

    /// `drawImage` render target `id` scaled to `dst` with a blend mode
    /// and opacity, restoring the context's composite state afterwards.
    fn draw_render_target(
        &mut self,
        id: RenderTargetId,
        dst: (i32, i32, u32, u32),
        blend: BlendMode,
        opacity: f32,
    ) -> Result<()> {
        let target = self
            .render_targets
            .get(&id.0)
            .ok_or_else(|| render_target_not_found(id))?;
        let (x, y, w, h) = dst;
        let mut dst = self
            .scale
            .rect(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        let canvas = target.canvas.clone();
        let mut src = (
            0.0,
            0.0,
            f64::from(canvas.width()),
            f64::from(canvas.height()),
        );
        // Drawn at its own size the target is copied pixel for pixel: the
        // rounded destination can be a pixel off its size, and stretching
        // over that would blur everything in it.
        if (w, h) == (target.width, target.height) && target.scale == self.scale {
            (src.2, src.3) = (src.2.min(dst.2), src.3.min(dst.3));
            (dst.2, dst.3) = (src.2, src.3);
        }
        self.ctx
            .set_global_composite_operation(canvas_composite_op(blend))
            .map_err(js_err)?;
        self.ctx
            .set_global_alpha(f64::from(opacity.clamp(0.0, 1.0)));
        let r = self.draw_image(&canvas, src, dst);
        // Restore state unconditionally before propagating draw errors.
        // Nothing else leaves these two set between draws.
        self.ctx.set_global_alpha(1.0);
        self.ctx
            .set_global_composite_operation("source-over")
            .map_err(js_err)?;
        r
    }

    /// The tint scratch canvas, at least `w` x `h` pixels.
    pub(crate) fn tint_scratch(&mut self, w: u32, h: u32) -> Result<&TintScratch> {
        let fits = self
            .tint_scratch
            .as_ref()
            .is_some_and(|s| s.canvas.width() >= w && s.canvas.height() >= h);
        if !fits {
            let (ow, oh) = self
                .tint_scratch
                .as_ref()
                .map_or((0, 0), |s| (s.canvas.width(), s.canvas.height()));
            let (canvas, ctx) = make_canvas(w.max(ow), h.max(oh))?;
            ctx.set_image_smoothing_enabled(false);
            self.tint_scratch = Some(TintScratch { canvas, ctx });
        }
        self.tint_scratch
            .as_ref()
            .ok_or_else(|| OasisError::Backend("tint scratch canvas missing".into()))
    }

    /// Pre-render RGBA data onto an offscreen canvas (used at load_texture time).
    fn rgba_to_offscreen(&self, width: u32, height: u32, rgba: &[u8]) -> Result<HtmlCanvasElement> {
        let (offscreen, off_ctx) = make_canvas(width, height)?;
        let image_data =
            ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(rgba), width, height)
                .map_err(js_err)?;
        off_ctx
            .put_image_data(&image_data, 0.0, 0.0)
            .map_err(js_err)?;
        Ok(offscreen)
    }

    /// Collect the glyphs of `text` for [`Self::flush_text`]. Glyphs land on
    /// whole device pixels, so the same letter always looks the same.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
        bold: bool,
        italic: bool,
    ) -> Result<()> {
        if text.is_empty() || color.a == 0 || font_size == 0 {
            return Ok(());
        }
        let (x, y) = self.translate(x, y);
        let y = self.scale.edge(y);
        let mut x = x as i32;
        if color.a != 255 {
            // The run in progress is opaque.
            self.flush_text()?;
        }
        let opaque = Color::rgb(color.r, color.g, color.b);
        let css = cached_css_color(&mut self.color_cache, opaque);
        if self.glyphs.as_ref().is_none_or(|a| a.scale() != self.scale) {
            // (Runs never outlive a surface, so nothing of the old atlas's
            // is still queued.)
            self.glyphs = Some(GlyphAtlas::new(self.scale)?);
        }
        let Some(atlas) = self.glyphs.as_mut() else {
            return Ok(());
        };
        if color.a != 255 {
            self.ctx.set_global_alpha(f64::from(color.a) / 255.0);
        }
        for ch in text.chars() {
            let slot = loop {
                match atlas.slot(ch, font_size, opaque, bold, italic, css) {
                    Lookup::At(slot) => break slot,
                    Lookup::Full => {
                        self.glyph_run.draw(&self.ctx, atlas)?;
                        atlas.reset();
                    },
                }
            };
            self.glyph_run.push(slot, self.scale.edge(f64::from(x)), y);
            x = x.saturating_add(font::glyph_advance_scaled(ch, font_size) as i32);
        }
        if color.a != 255 {
            let drawn = self.flush_text();
            self.ctx.set_global_alpha(1.0);
            return drawn;
        }
        Ok(())
    }

    /// Draw the glyphs collected by [`Self::queue_text`].
    pub(crate) fn flush_text(&mut self) -> Result<()> {
        match &self.glyphs {
            Some(atlas) => self.glyph_run.draw(&self.ctx, atlas),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// SdiCore — the 12 required methods
// ---------------------------------------------------------------------------

impl SdiCore for WasmBackend {
    fn init(&mut self, width: u32, height: u32) -> Result<()> {
        // Resize the page canvas, not a bound render target.
        while !self.render_target_bind_stack.is_empty() {
            self.unbind_render_target()?;
        }
        self.width = width;
        self.height = height;
        // A new screen starts at one device pixel per virtual pixel; the
        // page asks for more with `set_device_scale`.
        self.scale = DeviceScale::ONE;
        self.size_canvas();
        self.glyphs = None;
        self.color_cache.clear();
        Ok(())
    }

    /// Clip-independent and unblended (SdiCore contract): the clip is
    /// lifted for the clear, the surface wiped with `clearRect`, and an
    /// opaque or translucent color painted over transparent black, which
    /// leaves exactly that color.
    fn clear(&mut self, color: Color) -> Result<()> {
        let (w, h) = self.scale.surface(self.width, self.height);
        let (w, h) = (f64::from(w), f64::from(h));
        let ctx = &self.ctx;
        let color_cache = &mut self.color_cache;
        self.clip
            .unclipped(&ScaledContext::new(ctx, self.scale), || {
                ctx.clear_rect(0.0, 0.0, w, h);
                if color.a > 0 {
                    ctx.set_fill_style_str(cached_css_color(color_cache, color));
                    ctx.fill_rect(0.0, 0.0, w, h);
                }
            });
        self.forget_context_state();
        Ok(())
    }

    fn swap_buffers(&mut self) -> Result<()> {
        // Canvas 2D is immediate-mode; nothing to swap.
        Ok(())
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) -> Result<()> {
        if w == 0 || h == 0 || color.a == 0 {
            return Ok(());
        }
        let (x, y, w, h) = self.device_rect(x, y, w, h);
        self.set_fill(color);
        self.ctx.fill_rect(x, y, w, h);
        Ok(())
    }

    fn draw_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
    ) -> Result<()> {
        self.draw_text_styled(text, x, y, font_size, color, false, false)
    }

    fn blit(&mut self, tex: TextureId, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let canvas = self.texture_canvas(tex)?;
        let src = (
            0.0,
            0.0,
            f64::from(canvas.width()),
            f64::from(canvas.height()),
        );
        let dst = self.device_rect(x, y, w, h);
        if let Some(copy) = self.scaled_copy(tex, dst.2, dst.3) {
            return self.draw_image(&copy, (0.0, 0.0, dst.2, dst.3), dst);
        }
        self.draw_image(&canvas, src, dst)
    }

    fn load_texture(&mut self, width: u32, height: u32, rgba_data: &[u8]) -> Result<TextureId> {
        validate_rgba_data(width, height, rgba_data)?;
        let canvas = self.rgba_to_offscreen(width, height, rgba_data)?;
        let id = self.next_texture_id;
        self.next_texture_id += 1;
        self.textures.insert(
            id,
            TextureData {
                canvas,
                fixed: true,
                scaled: None,
            },
        );
        Ok(TextureId(id))
    }

    fn destroy_texture(&mut self, tex: TextureId) -> Result<()> {
        self.textures
            .remove(&tex.0)
            .map(drop)
            .ok_or_else(|| texture_not_found(tex))
    }

    /// Absolute and replacing (SdiCore contract). This used to translate
    /// the rect and `save()` + `clip()` on every call: Canvas clips
    /// intersect, so a nested browser clip never widened again on
    /// `PopClip`, and `reset_clip_rect` restored a level even when none
    /// was saved, popping a `push_clip_rect` level and desynchronizing
    /// the clip stack.
    fn set_clip_rect(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        self.change_clip(|clip, ctx| clip.set(ctx, ClipRect { x, y, w, h }));
        Ok(())
    }

    fn reset_clip_rect(&mut self) -> Result<()> {
        self.change_clip(|clip, ctx| clip.reset(ctx));
        Ok(())
    }

    fn read_pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Result<Vec<u8>> {
        let pixels = w as usize * h as usize;
        if pixels == 0 {
            // getImageData throws IndexSizeError for an empty rect.
            return Ok(Vec::new());
        }
        // getImageData throws SecurityError if the canvas is tainted by a
        // cross-origin video frame: return opaque black in that case. Any
        // other failure is a real error.
        let (canvas, w, h) = (&self.canvas, f64::from(w), f64::from(h));
        let (x, y) = (f64::from(x), f64::from(y));
        match virtual_pixels(canvas, &self.ctx, self.scale, x, y, w, h) {
            Ok(data) => Ok(data.data().to_vec()),
            Err(e) if is_security_error(&e) => Ok([0, 0, 0, 255].repeat(pixels)),
            Err(e) => Err(js_err(e)),
        }
    }

    fn shutdown(&mut self) -> Result<()> {
        // Unwind any bound render target so `canvas` is the page canvas.
        while !self.render_target_bind_stack.is_empty() {
            self.unbind_render_target()?;
        }
        self.change_clip(|clip, ctx| clip.clear(ctx));
        self.render_targets.clear();
        self.textures.clear();
        self.glyphs = None;
        self.color_cache.clear();
        self.gradient_cache.clear();
        Ok(())
    }

    /// The bound surface: the page canvas, or the bound render target.
    fn viewport_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

// -------------------------------------------------------------------
// SdiVector: Vector graphics primitives
// -------------------------------------------------------------------

impl WasmBackend {
    /// Trace a closed polygon, its points moved by `nudge` virtual pixels.
    fn trace_polygon(&self, points: &[(i32, i32)], nudge: f64) {
        self.ctx.begin_path();
        for (i, &(x, y)) in points.iter().enumerate() {
            let (x, y) = self.device_point(x, y, nudge);
            if i == 0 {
                self.ctx.move_to(x, y);
            } else {
                self.ctx.line_to(x, y);
            }
        }
        self.ctx.close_path();
    }

    /// Add an arc around the middle of pixel `(cx, cy)` to the path. One
    /// turn at most, like the trait defaults, and a negative sweep runs
    /// anticlockwise (Canvas `arc` would wrap it clockwise).
    fn trace_arc(&self, cx: i32, cy: i32, radius: u16, start: f32, end: f32) -> Result<()> {
        let end = clamp_sweep(start, end);
        let (x, y) = self.device_point(cx, cy, 0.5);
        self.ctx
            .arc_with_anticlockwise(
                x,
                y,
                self.scale.len(f64::from(radius)),
                f64::from(start),
                f64::from(end),
                end < start,
            )
            .map_err(js_err)
    }
}

/// How far the middle of a `width` pixel line lies from the corner of the
/// pixels it goes through: the brush of an odd width is centred on the
/// pixel, that of an even one on its edge (`rasterize::thick_line_rows`).
pub(crate) fn brush_nudge(width: u16) -> f64 {
    if width.max(1) % 2 == 1 { 0.5 } else { 0.0 }
}

impl SdiVector for WasmBackend {
    fn fill_polygon(&mut self, points: &[(i32, i32)], color: Color) -> Result<()> {
        if points.len() < 3 || color.a == 0 {
            return Ok(());
        }
        self.trace_polygon(points, 0.0);
        self.set_fill(color);
        self.ctx.fill();
        Ok(())
    }

    fn stroke_polygon(&mut self, points: &[(i32, i32)], width: u16, color: Color) -> Result<()> {
        if points.len() < 2 || color.a == 0 {
            return Ok(());
        }
        self.trace_polygon(points, brush_nudge(width));
        self.set_stroke(color, self.scale.len(f64::from(width.max(1))));
        self.ctx.stroke();
        Ok(())
    }

    fn fill_arc(
        &mut self,
        cx: i32,
        cy: i32,
        radius: u16,
        start_angle: f32,
        end_angle: f32,
        color: Color,
    ) -> Result<()> {
        if color.a == 0 || radius == 0 {
            return Ok(());
        }
        let (x, y) = self.device_point(cx, cy, 0.5);
        self.ctx.begin_path();
        self.ctx.move_to(x, y);
        self.trace_arc(cx, cy, radius, start_angle, end_angle)?;
        self.ctx.close_path();
        self.set_fill(color);
        self.ctx.fill();
        Ok(())
    }

    fn stroke_arc(
        &mut self,
        cx: i32,
        cy: i32,
        radius: u16,
        start_angle: f32,
        end_angle: f32,
        width: u16,
        color: Color,
    ) -> Result<()> {
        if color.a == 0 || radius == 0 {
            return Ok(());
        }
        self.ctx.begin_path();
        self.trace_arc(cx, cy, radius, start_angle, end_angle)?;
        self.set_stroke(color, self.scale.len(f64::from(width.max(1))));
        self.ctx.stroke();
        Ok(())
    }

    fn stroke_line_dashed(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        width: u16,
        color: Color,
        dash: u16,
        gap: u16,
    ) -> Result<()> {
        if color.a == 0 {
            return Ok(());
        }
        // Canvas 2D has native dash support via setLineDash.
        let dash_array = js_sys::Array::new();
        for len in [dash, gap] {
            dash_array.push(&JsValue::from(self.scale.len(f64::from(len))));
        }
        self.ctx.set_line_dash(&dash_array).map_err(js_err)?;
        self.stroke_segment((x1, y1), (x2, y2), width, color, "butt");
        // Reset dash pattern.
        self.ctx
            .set_line_dash(&js_sys::Array::new())
            .map_err(js_err)
    }
}

// -------------------------------------------------------------------
// SdiText: Text system
// -------------------------------------------------------------------

impl SdiText for WasmBackend {
    fn draw_text_styled(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
        bold: bool,
        italic: bool,
    ) -> Result<()> {
        self.queue_text(text, x, y, font_size, color, bold, italic)?;
        self.flush_text()
    }
    // Line metrics: the `SdiText` defaults (the bitmap font's line box,
    // shared with the SDL and software backends).
}

// -------------------------------------------------------------------
// SdiBatch: lives in `crate::batch` so the inline-JS helper module
// stays self-contained next to its `submit_*` overrides.
// -------------------------------------------------------------------

// -------------------------------------------------------------------
// SdiRenderTarget: Offscreen compositing layers (compositor PR4)
// -------------------------------------------------------------------

/// Map a CSS blend mode onto the Canvas2D `globalCompositeOperation`
/// string. Canvas2D ships native support for all 16 CSS blend modes.
fn canvas_composite_op(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "source-over",
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::ColorDodge => "color-dodge",
        BlendMode::ColorBurn => "color-burn",
        BlendMode::HardLight => "hard-light",
        BlendMode::SoftLight => "soft-light",
        BlendMode::Difference => "difference",
        BlendMode::Exclusion => "exclusion",
        BlendMode::Hue => "hue",
        BlendMode::Saturation => "saturation",
        BlendMode::Color => "color",
        BlendMode::Luminosity => "luminosity",
    }
}

impl SdiRenderTarget for WasmBackend {
    fn create_render_target(&mut self, w: u32, h: u32) -> Result<RenderTargetId> {
        if w == 0 || h == 0 {
            return Err(OasisError::Backend(
                format!("create_render_target: zero dimension ({w}x{h})").into(),
            ));
        }
        // As dense as the surface it will be drawn onto.
        let (dw, dh) = self.scale.surface(w, h);
        let (target_canvas, target_ctx) = make_canvas(dw, dh)?;
        let id = self.next_render_target_id;
        self.next_render_target_id += 1;
        self.render_targets.insert(
            id,
            RenderTargetData {
                canvas: target_canvas,
                ctx: target_ctx,
                width: w,
                height: h,
                scale: self.scale,
            },
        );
        Ok(RenderTargetId(id))
    }

    fn bind_render_target(&mut self, id: RenderTargetId) -> Result<()> {
        let target = self
            .render_targets
            .remove(&id.0)
            .ok_or_else(|| render_target_not_found(id))?;
        // Save the current surface and swap the target in. The parent's
        // context keeps its clip save level; the target's context has
        // none (unbind strips it), so the target starts unclipped, and
        // `DrawState::take` starts it untranslated.
        let saved_canvas = std::mem::replace(&mut self.canvas, target.canvas);
        let saved_ctx = std::mem::replace(&mut self.ctx, target.ctx);
        let saved_width = std::mem::replace(&mut self.width, target.width);
        let saved_height = std::mem::replace(&mut self.height, target.height);
        let saved_scale = std::mem::replace(&mut self.scale, target.scale);
        self.forget_context_state();
        self.render_target_bind_stack.push(SavedSurface {
            prev_id: self.current_render_target,
            canvas: saved_canvas,
            ctx: saved_ctx,
            width: saved_width,
            height: saved_height,
            scale: saved_scale,
            clip: self.clip.bind(),
        });
        self.current_render_target = Some(id.0);
        Ok(())
    }

    fn unbind_render_target(&mut self) -> Result<()> {
        let saved = self.render_target_bind_stack.pop().ok_or_else(|| {
            OasisError::Backend("unbind_render_target: bind stack underflow".into())
        })?;
        // Put the target back into storage under its id, then restore
        // the saved surface.
        let target_canvas = std::mem::replace(&mut self.canvas, saved.canvas);
        let target_ctx = std::mem::replace(&mut self.ctx, saved.ctx);
        let target_w = std::mem::replace(&mut self.width, saved.width);
        let target_h = std::mem::replace(&mut self.height, saved.height);
        let target_scale = std::mem::replace(&mut self.scale, saved.scale);
        self.forget_context_state();
        // Leave no clip level on the target's context for its next bind,
        // and restore the parent's clip state.
        self.clip
            .unbind(&ScaledContext::new(&target_ctx, target_scale), saved.clip);
        debug_assert!(
            self.current_render_target.is_some(),
            "unbind_render_target called without active target"
        );
        if let Some(active_id) = self.current_render_target {
            self.render_targets.insert(
                active_id,
                RenderTargetData {
                    canvas: target_canvas,
                    ctx: target_ctx,
                    width: target_w,
                    height: target_h,
                    scale: target_scale,
                },
            );
        }
        self.current_render_target = saved.prev_id;
        Ok(())
    }

    fn composite_render_target(
        &mut self,
        id: RenderTargetId,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
        blend: BlendMode,
        opacity: f32,
    ) -> Result<()> {
        debug_assert!(
            (0.0..=1.0).contains(&opacity),
            "opacity must be in [0.0, 1.0], got {opacity}"
        );
        self.draw_render_target(id, (dst_x, dst_y, dst_w, dst_h), blend, opacity)
    }

    /// Canvas 2D stores pixels premultiplied and `drawImage` with
    /// `source-over` at alpha 1 *is* premultiplied source-over, so this
    /// is the plain composite.
    fn composite_render_target_premultiplied(
        &mut self,
        id: RenderTargetId,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<()> {
        self.draw_render_target(id, (dst_x, dst_y, dst_w, dst_h), BlendMode::Normal, 1.0)
    }

    fn read_render_target(&mut self, id: RenderTargetId, dst: &mut [u8]) -> Result<()> {
        let target = self
            .render_targets
            .get(&id.0)
            .ok_or_else(|| render_target_not_found(id))?;
        let expected = target.width as usize * target.height as usize * 4;
        if dst.len() != expected {
            return Err(OasisError::Backend(
                format!(
                    "read_render_target: buffer is {} bytes, target needs {expected}",
                    dst.len()
                )
                .into(),
            ));
        }
        // A target a cross-origin TV frame was drawn into is tainted, and
        // `getImageData` throws `SecurityError`: read opaque black, as
        // `read_pixels` does, instead of failing the backdrop filter.
        let image_data = match virtual_pixels(
            &target.canvas,
            &target.ctx,
            target.scale,
            0.0,
            0.0,
            f64::from(target.width),
            f64::from(target.height),
        ) {
            Ok(data) => data,
            Err(e) if is_security_error(&e) => {
                for px in dst.as_chunks_mut::<4>().0 {
                    *px = [0, 0, 0, 255];
                }
                return Ok(());
            },
            Err(e) => return Err(js_err(e)),
        };
        let data = image_data.data();
        if data.len() != expected {
            return Err(OasisError::Backend(
                format!("read_render_target: canvas returned {} bytes", data.len()).into(),
            ));
        }
        dst.copy_from_slice(&data);
        Ok(())
    }

    fn destroy_render_target(&mut self, id: RenderTargetId) -> Result<()> {
        if self.current_render_target == Some(id.0)
            || self
                .render_target_bind_stack
                .iter()
                .any(|entry| entry.prev_id == Some(id.0))
        {
            return Err(OasisError::Backend(
                format!("destroy_render_target: id {id:?} is still bound").into(),
            ));
        }
        if self.render_targets.remove(&id.0).is_none() {
            return Err(render_target_not_found(id));
        }
        // HtmlCanvasElement is GC'd by JS once Rust drops its handle.
        Ok(())
    }

    fn supports_render_targets(&self) -> bool {
        true
    }

    fn supports_render_target_readback(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Extra public helpers
// ---------------------------------------------------------------------------

impl WasmBackend {
    /// The canvas holding texture `tex`.
    pub(crate) fn texture_canvas(&self, tex: TextureId) -> Result<HtmlCanvasElement> {
        self.textures
            .get(&tex.0)
            .map(|td| td.canvas.clone())
            .ok_or_else(|| texture_not_found(tex))
    }

    /// A copy of a large fixed texture at `w` x `h` device pixels, from the
    /// second draw at that size on: smoothing the wallpaper over the whole
    /// screen for every frame is most of the cost of drawing it. `None`
    /// when the texture should be drawn directly.
    fn scaled_copy(&mut self, tex: TextureId, w: f64, h: f64) -> Option<HtmlCanvasElement> {
        let td = self.textures.get_mut(&tex.0)?;
        let src = (f64::from(td.canvas.width()), f64::from(td.canvas.height()));
        if !td.fixed || w * h < MIN_SCALED_COPY_PIXELS || !Self::wants_smoothing(src, (w, h)) {
            return None;
        }
        let size = (w as u32, h as u32);
        match &mut td.scaled {
            Some((sw, sh, copy)) if (*sw, *sh) == size => {
                if copy.is_none() {
                    let (canvas, ctx) = make_canvas(size.0, size.1).ok()?;
                    ctx.draw_image_with_html_canvas_element_and_dw_and_dh(
                        &td.canvas, 0.0, 0.0, w, h,
                    )
                    .ok()?;
                    *copy = Some(canvas);
                }
                copy.clone()
            },
            other => {
                *other = Some((size.0, size.1, None));
                None
            },
        }
    }

    /// Register an existing offscreen `<canvas>` as a texture.
    ///
    /// The caller keeps a clone of the `HtmlCanvasElement` reference so it can
    /// draw into it (e.g. `ctx.drawImage(video, …)`).  When `blit()` runs it
    /// will paint the latest content.
    pub fn register_canvas_as_texture(&mut self, canvas: HtmlCanvasElement) -> TextureId {
        let id = self.next_texture_id;
        self.next_texture_id += 1;
        self.textures.insert(
            id,
            TextureData {
                canvas,
                fixed: false,
                scaled: None,
            },
        );
        TextureId(id)
    }

    /// Allocate a transparent offscreen `<canvas>` of the given size and
    /// register it as a texture, returning both the id and a clone of the
    /// canvas element so the caller can paint into it asynchronously
    /// (e.g. once an `<img>` finishes loading from a URL).
    pub fn allocate_paintable_texture(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(TextureId, HtmlCanvasElement)> {
        let (canvas, _) = make_canvas(width, height)?;
        let id = self.register_canvas_as_texture(canvas.clone());
        Ok((id, canvas))
    }
}

// ---------------------------------------------------------------------------
// Tests -- pure logic that doesn't require wasm-bindgen/web-sys
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::gradients::GradientCacheKey;

    // -----------------------------------------------------------------------
    // cached_css_color
    // -----------------------------------------------------------------------

    #[test]
    fn css_color_opaque_rgb() {
        let mut cache = HashMap::new();
        let c = Color::rgba(255, 128, 0, 255);
        let css = cached_css_color(&mut cache, c).to_owned();
        assert_eq!(css, "rgb(255,128,0)");
    }

    #[test]
    fn css_color_transparent_rgba() {
        let mut cache = HashMap::new();
        let c = Color::rgba(100, 200, 50, 128);
        let css = cached_css_color(&mut cache, c).to_owned();
        // alpha = 128/255 ≈ 0.5019...
        assert!(css.starts_with("rgba(100,200,50,"));
        assert!(css.contains("0.50"));
    }

    #[test]
    fn css_color_fully_transparent() {
        let mut cache = HashMap::new();
        let c = Color::rgba(0, 0, 0, 0);
        let css = cached_css_color(&mut cache, c).to_owned();
        assert!(css.starts_with("rgba(0,0,0,0"));
    }

    #[test]
    fn css_color_white_opaque() {
        let mut cache = HashMap::new();
        let c = Color::rgba(255, 255, 255, 255);
        let css = cached_css_color(&mut cache, c).to_owned();
        assert_eq!(css, "rgb(255,255,255)");
    }

    #[test]
    fn css_color_cache_reuse() {
        let mut cache = HashMap::new();
        let c = Color::rgba(10, 20, 30, 255);
        let first = cached_css_color(&mut cache, c).to_owned();
        let second = cached_css_color(&mut cache, c).to_owned();
        assert_eq!(first, second);
        // Only one entry should exist.
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn css_color_different_colors_different_entries() {
        let mut cache = HashMap::new();
        let c1 = Color::rgba(10, 20, 30, 255);
        let c2 = Color::rgba(40, 50, 60, 255);
        cached_css_color(&mut cache, c1);
        cached_css_color(&mut cache, c2);
        assert_eq!(cache.len(), 2);
    }

    // -----------------------------------------------------------------------
    // GradientCacheKey::pack_color
    // -----------------------------------------------------------------------

    #[test]
    fn gradient_pack_color_opaque_white() {
        let packed = GradientCacheKey::pack_color(Color::rgba(255, 255, 255, 255));
        assert_eq!(packed, 0xFFFF_FFFF);
    }

    #[test]
    fn gradient_pack_color_transparent_black() {
        let packed = GradientCacheKey::pack_color(Color::rgba(0, 0, 0, 0));
        assert_eq!(packed, 0x0000_0000);
    }

    #[test]
    fn gradient_pack_color_red() {
        let packed = GradientCacheKey::pack_color(Color::rgba(255, 0, 0, 255));
        assert_eq!(packed, 0xFF00_00FF);
    }

    #[test]
    fn gradient_pack_color_green() {
        let packed = GradientCacheKey::pack_color(Color::rgba(0, 255, 0, 255));
        assert_eq!(packed, 0x00FF_00FF);
    }

    #[test]
    fn gradient_pack_color_blue() {
        let packed = GradientCacheKey::pack_color(Color::rgba(0, 0, 255, 255));
        assert_eq!(packed, 0x0000_FFFF);
    }

    #[test]
    fn gradient_pack_color_half_alpha() {
        let packed = GradientCacheKey::pack_color(Color::rgba(0, 0, 0, 128));
        assert_eq!(packed, 0x0000_0080);
    }

    #[test]
    fn gradient_pack_color_roundtrip_uniqueness() {
        // Two different colors should produce different packed values.
        let a = GradientCacheKey::pack_color(Color::rgba(10, 20, 30, 40));
        let b = GradientCacheKey::pack_color(Color::rgba(40, 30, 20, 10));
        assert_ne!(a, b);
    }

    // -----------------------------------------------------------------------
    // measure_text_height / font_ascent (pure math)
    // -----------------------------------------------------------------------

    #[test]
    fn measure_text_height_formula() {
        // ceil(max(font_size, 8) * 1.2), shared with SDL / UE5.
        assert_eq!(oasis_rasterize::bitmap_line_height(10), 12);
        assert_eq!(oasis_rasterize::bitmap_line_height(8), 10);
        assert_eq!(oasis_rasterize::bitmap_line_height(16), 20);
        assert_eq!(oasis_rasterize::bitmap_line_height(6), 10);
    }

    #[test]
    fn font_ascent_formula() {
        // ceil(max(font_size, 8) * 0.85), shared with SDL / UE5.
        assert_eq!(oasis_rasterize::bitmap_ascent(10), 9);
        assert_eq!(oasis_rasterize::bitmap_ascent(12), 11);
        assert_eq!(oasis_rasterize::bitmap_ascent(16), 14);
    }
}
