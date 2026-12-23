//! [`ScaledBackend`]: draw logical-size content at a whole-number scale.

use super::{
    BatchRect, BatchText, BlendMode, Color, GradientStyle, RenderTargetId, SdiBackend, SdiBatch,
    SdiClipTransform, SdiCore, SdiGradients, SdiRenderTarget, SdiShapes, SdiText, SdiTextures,
    SdiVector, TextureId,
};
use crate::error::{BackendError, Result};
use crate::geometry::ClipRect;

/// Forwards every draw call to another backend, multiplied by a whole
/// number and moved to an origin.
///
/// Content that lays itself out in small fixed pixels (8 px text, 10 px
/// rows) draws through it unchanged and comes out `scale` times larger.
/// Nothing is drawn small and enlarged: text is rasterized at the scaled
/// font size, shapes are generated at the scaled geometry and textures are
/// sampled once, into their final rectangle. So glyphs and edges stay
/// crisp, a photo or video frame keeps the detail the screen can show, and
/// there is no offscreen surface.
///
/// The wrapped content sees a surface of its own: `(0, 0)` is the origin
/// given to [`new`](Self::new), and the absolute coordinates of the drawing
/// contract ([`SdiCore::set_clip_rect`], render-target composites,
/// [`SdiCore::read_pixels`]) are relative to it too. Texture sizes are not
/// scaled. A render target is allocated `scale` times larger than asked
/// for, so layers composited through one are as sharp as direct drawing.
pub struct ScaledBackend<'a> {
    inner: &'a mut (dyn SdiBackend + 'a),
    scale: u32,
    /// Where logical `(0, 0)` is on the bound surface.
    origin: Origin,
    /// Origins of the surfaces below the bound render target.
    parents: Vec<Origin>,
    /// Logical sizes of the render targets created through this wrapper
    /// (a readback has to be reduced to them).
    targets: Vec<(RenderTargetId, u32, u32)>,
}

/// Position of logical `(0, 0)` on a surface of the wrapped backend.
#[derive(Debug, Clone, Copy, Default)]
struct Origin {
    /// In draw coordinates (relative to `base`).
    x: i32,
    y: i32,
    /// Translation that was active when the wrapper took the surface over.
    base: (i32, i32),
}

/// `ceil(v / scale)`: a measured size in logical pixels, never too small.
fn shrink(v: u32, scale: u32) -> u32 {
    v.div_ceil(scale)
}

impl<'a> ScaledBackend<'a> {
    /// Draw onto `inner` at `scale` (0 counts as 1), with logical `(0, 0)`
    /// at `(x, y)` in `inner`'s current draw coordinates.
    pub fn new(inner: &'a mut (dyn SdiBackend + 'a), x: i32, y: i32, scale: u32) -> Self {
        let base = inner.current_translate();
        Self {
            inner,
            scale: scale.max(1),
            origin: Origin { x, y, base },
            parents: Vec::new(),
            targets: Vec::new(),
        }
    }

    /// A signed length.
    fn len(&self, v: i32) -> i32 {
        v.saturating_mul(self.scale.min(i32::MAX as u32) as i32)
    }

    /// An unsigned size.
    fn size(&self, v: u32) -> u32 {
        v.saturating_mul(self.scale)
    }

    /// A radius, stroke width, dash or font size.
    fn px16(&self, v: u16) -> u16 {
        v.saturating_mul(self.scale.min(u16::MAX.into()) as u16)
    }

    /// A point in draw coordinates.
    fn at(&self, x: i32, y: i32) -> (i32, i32) {
        (
            self.len(x).saturating_add(self.origin.x),
            self.len(y).saturating_add(self.origin.y),
        )
    }

    /// A point in absolute (untranslated) coordinates.
    fn abs(&self, x: i32, y: i32) -> (i32, i32) {
        let (x, y) = self.at(x, y);
        let (bx, by) = self.origin.base;
        (x.saturating_add(bx), y.saturating_add(by))
    }

    /// Centre of the scaled block that stands for pixel `(x, y)`, for
    /// shapes given by a centre pixel.
    fn center(&self, x: i32, y: i32) -> (i32, i32) {
        let (x, y) = self.at(x, y);
        let half = ((self.scale - 1) / 2) as i32;
        (x.saturating_add(half), y.saturating_add(half))
    }

    /// Brush position of a `width`-pixel line at `(x, y)`: a `w`-pixel
    /// brush reaches `w / 2` back from its step, so this is the step whose
    /// scaled brush covers exactly the scaled pixels of the logical one.
    fn brush(&self, x: i32, y: i32, width: u16) -> (i32, i32) {
        let w = u32::from(width.max(1));
        let (x, y) = self.at(x, y);
        let shift = (self.size(w) / 2) as i32 - self.size(w / 2) as i32;
        (x.saturating_add(shift), y.saturating_add(shift))
    }

    fn points(&self, points: &[(i32, i32)]) -> Vec<(i32, i32)> {
        points.iter().map(|&(x, y)| self.at(x, y)).collect()
    }

    fn brush_points(&self, points: &[(i32, i32)], width: u16) -> Vec<(i32, i32)> {
        points
            .iter()
            .map(|&(x, y)| self.brush(x, y, width))
            .collect()
    }

    /// The logical rectangle covering surface rectangle `r`, whose
    /// position is relative to `(ox, oy)`.
    fn cover(&self, r: ClipRect, ox: i32, oy: i32) -> ClipRect {
        if r.w == 0 || r.h == 0 {
            return ClipRect::EMPTY;
        }
        let k = i64::from(self.scale);
        let span = |pos: i32, size: u32, origin: i32| {
            let start = i64::from(pos) - i64::from(origin);
            let end = start + i64::from(size);
            let lo = start.div_euclid(k);
            let hi = (end + k - 1).div_euclid(k);
            (
                lo.clamp(i32::MIN.into(), i32::MAX.into()) as i32,
                (hi - lo) as u32,
            )
        };
        let ((x, w), (y, h)) = (span(r.x, r.w, ox), span(r.y, r.h, oy));
        ClipRect { x, y, w, h }
    }
}

/// Take every `scale`-th pixel (the middle of each block) of the RGBA image
/// `src`, `w * scale` pixels wide, into the `w`-pixel-wide `dst`.
fn reduce_rgba(src: &[u8], dst: &mut [u8], w: u32, scale: u32) {
    let (w, k) = (w as usize, scale as usize);
    if w == 0 {
        return;
    }
    for (i, px) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % w) * k + k / 2, (i / w) * k + k / 2);
        let at = (y * w * k + x) * 4;
        if let Some(s) = src.get(at..at + 4) {
            px.copy_from_slice(s);
        }
    }
}

impl SdiCore for ScaledBackend<'_> {
    fn init(&mut self, width: u32, height: u32) -> Result<()> {
        self.inner.init(width, height)
    }

    fn clear(&mut self, color: Color) -> Result<()> {
        self.inner.clear(color)
    }

    fn blit(&mut self, tex: TextureId, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner.blit(tex, x, y, self.size(w), self.size(h))
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner
            .fill_rect(x, y, self.size(w), self.size(h), color)
    }

    fn draw_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner
            .draw_text(text, x, y, self.px16(font_size), color)
    }

    fn swap_buffers(&mut self) -> Result<()> {
        self.inner.swap_buffers()
    }

    fn load_texture(&mut self, width: u32, height: u32, rgba_data: &[u8]) -> Result<TextureId> {
        self.inner.load_texture(width, height, rgba_data)
    }

    fn destroy_texture(&mut self, tex: TextureId) -> Result<()> {
        self.inner.destroy_texture(tex)
    }

    fn set_clip_rect(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let (x, y) = self.abs(x, y);
        self.inner.set_clip_rect(x, y, self.size(w), self.size(h))
    }

    fn reset_clip_rect(&mut self) -> Result<()> {
        self.inner.reset_clip_rect()
    }

    fn measure_text(&self, text: &str, font_size: u16) -> u32 {
        shrink(
            self.inner.measure_text(text, self.px16(font_size)),
            self.scale,
        )
    }

    fn read_pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Result<Vec<u8>> {
        let (x, y) = self.abs(x, y);
        let full = self.inner.read_pixels(x, y, self.size(w), self.size(h))?;
        let mut out = vec![0; w as usize * h as usize * 4];
        reduce_rgba(&full, &mut out, w, self.scale);
        Ok(out)
    }

    fn shutdown(&mut self) -> Result<()> {
        self.inner.shutdown()
    }

    fn viewport_size(&self) -> (u32, u32) {
        let (w, h) = self.inner.viewport_size();
        (shrink(w, self.scale), shrink(h, self.scale))
    }
}

impl SdiShapes for ScaledBackend<'_> {
    fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        color: Color,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner
            .fill_rounded_rect(x, y, self.size(w), self.size(h), self.px16(radius), color)
    }

    fn stroke_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner.stroke_rect(
            x,
            y,
            self.size(w),
            self.size(h),
            self.px16(stroke_width),
            color,
        )
    }

    fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner.stroke_rounded_rect(
            x,
            y,
            self.size(w),
            self.size(h),
            self.px16(radius),
            self.px16(stroke_width),
            color,
        )
    }

    fn draw_line(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        width: u16,
        color: Color,
    ) -> Result<()> {
        let (x1, y1) = self.brush(x1, y1, width);
        let (x2, y2) = self.brush(x2, y2, width);
        self.inner
            .draw_line(x1, y1, x2, y2, self.px16(width.max(1)), color)
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, radius: u16, color: Color) -> Result<()> {
        let (cx, cy) = self.center(cx, cy);
        self.inner.fill_circle(cx, cy, self.px16(radius), color)
    }

    fn fill_triangle(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        x3: i32,
        y3: i32,
        color: Color,
    ) -> Result<()> {
        let ((x1, y1), (x2, y2), (x3, y3)) = (self.at(x1, y1), self.at(x2, y2), self.at(x3, y3));
        self.inner.fill_triangle(x1, y1, x2, y2, x3, y3, color)
    }

    fn fill_shadow(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        blur: f32,
        spread: f32,
        offset_x: f32,
        offset_y: f32,
        color: Color,
        radius: f32,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        let k = self.scale as f32;
        self.inner.fill_shadow(
            x,
            y,
            self.size(w),
            self.size(h),
            blur * k,
            spread * k,
            offset_x * k,
            offset_y * k,
            color,
            radius * k,
        )
    }

    fn stroke_circle(
        &mut self,
        cx: i32,
        cy: i32,
        radius: u16,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        let (cx, cy) = self.center(cx, cy);
        self.inner.stroke_circle(
            cx,
            cy,
            self.px16(radius),
            self.px16(stroke_width.max(1)),
            color,
        )
    }
}

impl SdiGradients for ScaledBackend<'_> {
    fn fill_rect_gradient(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        gradient: &GradientStyle,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner
            .fill_rect_gradient(x, y, self.size(w), self.size(h), gradient)
    }

    fn fill_rounded_rect_gradient(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        gradient: &GradientStyle,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner.fill_rounded_rect_gradient(
            x,
            y,
            self.size(w),
            self.size(h),
            self.px16(radius),
            gradient,
        )
    }
}

impl SdiText for ScaledBackend<'_> {
    fn set_font(&mut self, font: Option<&[u8]>) {
        self.inner.set_font(font);
    }

    fn measure_text_height(&self, font_size: u16) -> u32 {
        shrink(
            self.inner.measure_text_height(self.px16(font_size)),
            self.scale,
        )
    }

    fn font_ascent(&self, font_size: u16) -> u32 {
        shrink(self.inner.font_ascent(self.px16(font_size)), self.scale)
    }

    fn draw_text_ellipsis(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
        max_width: u32,
    ) -> Result<u32> {
        let (x, y) = self.at(x, y);
        let (fs, max_width) = (self.px16(font_size), self.size(max_width));
        let drawn = self
            .inner
            .draw_text_ellipsis(text, x, y, fs, color, max_width)?;
        Ok(shrink(drawn, self.scale))
    }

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
        let (x, y) = self.at(x, y);
        self.inner
            .draw_text_styled(text, x, y, self.px16(font_size), color, bold, italic)
    }

    fn draw_text_wrapped(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
        max_width: u32,
        line_height: u32,
    ) -> Result<u32> {
        let (x, y) = self.at(x, y);
        let used = self.inner.draw_text_wrapped(
            text,
            x,
            y,
            self.px16(font_size),
            color,
            self.size(max_width),
            self.size(line_height),
        )?;
        Ok(shrink(used, self.scale))
    }
}

impl SdiTextures for ScaledBackend<'_> {
    fn blit_sub(
        &mut self,
        tex: TextureId,
        src_x: u32,
        src_y: u32,
        src_w: u32,
        src_h: u32,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<()> {
        let (x, y) = self.at(dst_x, dst_y);
        let (w, h) = (self.size(dst_w), self.size(dst_h));
        self.inner
            .blit_sub(tex, src_x, src_y, src_w, src_h, x, y, w, h)
    }

    fn blit_tinted(
        &mut self,
        tex: TextureId,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        tint: Color,
    ) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner
            .blit_tinted(tex, x, y, self.size(w), self.size(h), tint)
    }
}

impl SdiClipTransform for ScaledBackend<'_> {
    fn push_clip_rect(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let (x, y) = self.at(x, y);
        self.inner.push_clip_rect(x, y, self.size(w), self.size(h))
    }

    fn pop_clip_rect(&mut self) -> Result<()> {
        self.inner.pop_clip_rect()
    }

    /// The logical rectangle covering the inner clip (a clip edge inside a
    /// scaled pixel is rounded outwards).
    fn current_clip_rect(&self) -> Option<ClipRect> {
        let (ox, oy) = self.abs(0, 0);
        self.inner
            .current_clip_rect()
            .map(|r| self.cover(r, ox, oy))
    }

    fn push_translate(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.inner.push_translate(self.len(dx), self.len(dy))
    }

    fn pop_translate(&mut self) -> Result<()> {
        self.inner.pop_translate()
    }

    fn current_translate(&self) -> (i32, i32) {
        let (x, y) = self.inner.current_translate();
        let (bx, by) = self.origin.base;
        let k = self.scale as i32;
        (x.saturating_sub(bx) / k, y.saturating_sub(by) / k)
    }

    fn draw_bounds(&self) -> ClipRect {
        self.cover(self.inner.draw_bounds(), self.origin.x, self.origin.y)
    }
}

impl SdiVector for ScaledBackend<'_> {
    fn fill_polygon(&mut self, points: &[(i32, i32)], color: Color) -> Result<()> {
        let points = self.points(points);
        self.inner.fill_polygon(&points, color)
    }

    fn stroke_polygon(&mut self, points: &[(i32, i32)], width: u16, color: Color) -> Result<()> {
        let points = self.brush_points(points, width);
        self.inner
            .stroke_polygon(&points, self.px16(width.max(1)), color)
    }

    fn stroke_polyline(&mut self, points: &[(i32, i32)], width: u16, color: Color) -> Result<()> {
        let points = self.brush_points(points, width);
        self.inner
            .stroke_polyline(&points, self.px16(width.max(1)), color)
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
        let (cx, cy) = self.center(cx, cy);
        self.inner
            .fill_arc(cx, cy, self.px16(radius), start_angle, end_angle, color)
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
        let (cx, cy) = self.brush(cx, cy, width);
        self.inner.stroke_arc(
            cx,
            cy,
            self.px16(radius),
            start_angle,
            end_angle,
            self.px16(width.max(1)),
            color,
        )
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
        let (x1, y1) = self.brush(x1, y1, width);
        let (x2, y2) = self.brush(x2, y2, width);
        self.inner.stroke_line_dashed(
            x1,
            y1,
            x2,
            y2,
            self.px16(width.max(1)),
            color,
            self.px16(dash),
            self.px16(gap),
        )
    }
}

impl SdiBatch for ScaledBackend<'_> {
    fn submit_rect_batch(&mut self, rects: &[BatchRect]) -> Result<()> {
        let rects: Vec<_> = rects
            .iter()
            .map(|r| {
                let (x, y) = self.at(r.x, r.y);
                BatchRect {
                    x,
                    y,
                    w: self.size(r.w),
                    h: self.size(r.h),
                    color: r.color,
                }
            })
            .collect();
        self.inner.submit_rect_batch(&rects)
    }

    fn submit_text_batch(
        &mut self,
        texts: &[BatchText<'_>],
        font_size: u16,
        bold: bool,
        italic: bool,
    ) -> Result<()> {
        let texts: Vec<_> = texts
            .iter()
            .map(|t| {
                let (x, y) = self.at(t.x, t.y);
                BatchText { x, y, ..t.clone() }
            })
            .collect();
        self.inner
            .submit_text_batch(&texts, self.px16(font_size), bold, italic)
    }
}

impl SdiRenderTarget for ScaledBackend<'_> {
    fn create_render_target(&mut self, w: u32, h: u32) -> Result<RenderTargetId> {
        let id = self
            .inner
            .create_render_target(self.size(w), self.size(h))?;
        self.targets.push((id, w, h));
        Ok(id)
    }

    fn bind_render_target(&mut self, id: RenderTargetId) -> Result<()> {
        self.inner.bind_render_target(id)?;
        self.parents.push(std::mem::take(&mut self.origin));
        Ok(())
    }

    fn unbind_render_target(&mut self) -> Result<()> {
        self.inner.unbind_render_target()?;
        if let Some(parent) = self.parents.pop() {
            self.origin = parent;
        }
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
        let (x, y) = self.abs(dst_x, dst_y);
        let (w, h) = (self.size(dst_w), self.size(dst_h));
        self.inner
            .composite_render_target(id, x, y, w, h, blend, opacity)
    }

    fn composite_render_target_premultiplied(
        &mut self,
        id: RenderTargetId,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<()> {
        let (x, y) = self.abs(dst_x, dst_y);
        let (w, h) = (self.size(dst_w), self.size(dst_h));
        self.inner
            .composite_render_target_premultiplied(id, x, y, w, h)
    }

    /// Reads the target back at its logical size.
    fn read_render_target(&mut self, id: RenderTargetId, dst: &mut [u8]) -> Result<()> {
        let Some(&(_, w, h)) = self.targets.iter().find(|t| t.0 == id) else {
            // Created outside this wrapper: its size is already its own.
            return self.inner.read_render_target(id, dst);
        };
        if dst.len() != w as usize * h as usize * 4 {
            return Err(BackendError::Other(format!(
                "read_render_target: buffer of {} bytes for a {w}x{h} target",
                dst.len()
            ))
            .into());
        }
        let mut full = vec![0; self.size(w) as usize * self.size(h) as usize * 4];
        self.inner.read_render_target(id, &mut full)?;
        reduce_rgba(&full, dst, w, self.scale);
        Ok(())
    }

    fn destroy_render_target(&mut self, id: RenderTargetId) -> Result<()> {
        self.targets.retain(|t| t.0 != id);
        self.inner.destroy_render_target(id)
    }

    fn supports_render_targets(&self) -> bool {
        self.inner.supports_render_targets()
    }

    fn supports_render_target_readback(&self) -> bool {
        self.inner.supports_render_target_readback()
    }
}
