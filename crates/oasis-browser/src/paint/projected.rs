//! Drawing through a CSS transform.
//!
//! No backend can draw a rotated image or rotated text, and the main
//! desktop backend cannot read an offscreen layer back to warp it. So a
//! transformed element's items are replayed through [`Projected`], an
//! `SdiBackend` that turns each draw call into ones every backend has:
//! fills become polygons, images small axis-aligned pieces, and text the
//! pixels of the (bitmap font's) glyphs. Upright transforms (scales
//! without a flip) keep using the backend's own rectangles, text and
//! blits.

use oasis_types::backend::{
    BatchRect, Color, GradientStyle, SdiBackend, SdiCore, SdiGradients, SdiShapes, SdiText,
    SdiTextures, SdiVector, TextureId, unsupported,
};
use oasis_types::bitmap_font;
use oasis_types::error::Result;

use crate::layout::box_model::Rect;
use crate::transform::Matrix3d;

/// Homogeneous `w` a point needs to count as in front of the camera.
const NEAR: f64 = 1e-2;
/// Projected coordinates are kept within this of the origin.
const FAR: f64 = 1e6;
/// Most pieces one image is cut into.
const MAX_IMAGE_PIECES: f64 = if cfg!(target_os = "psp") {
    1024.0
} else {
    8192.0
};
/// Corners of a quarter circle drawn as a polygon.
const ARC_STEPS: usize = 6;

/// A map from the plane an element was laid out in to the screen: its
/// transform with the depth dropped, a 3x3 matrix in row-major order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Projection([f64; 9]);

impl Projection {
    /// The projection of the `z = 0` plane through `m`.
    pub(crate) fn new(m: &Matrix3d) -> Self {
        let m = m.m.map(f64::from);
        Self([m[0], m[4], m[12], m[1], m[5], m[13], m[3], m[7], m[15]])
    }

    fn translate(x: f64, y: f64) -> Self {
        Self([1.0, 0.0, x, 0.0, 1.0, y, 0.0, 0.0, 1.0])
    }

    /// `self` after `inner`.
    pub(crate) fn after(&self, inner: &Self) -> Self {
        let (a, b) = (&self.0, &inner.0);
        Self(std::array::from_fn(|i| {
            let (row, col) = (i / 3 * 3, i % 3);
            a[row] * b[col] + a[row + 1] * b[col + 3] + a[row + 2] * b[col + 6]
        }))
    }

    /// The same map when both the element and its screen moved by `(x, y)`.
    pub(crate) fn moved(&self, x: i32, y: i32) -> Self {
        let (x, y) = (f64::from(x), f64::from(y));
        Self::translate(x, y)
            .after(self)
            .after(&Self::translate(-x, -y))
    }

    /// The same map onto a surface whose origin is at `(-x, -y)`.
    pub(super) fn shown_at(&self, x: i32, y: i32) -> Self {
        Self::translate(f64::from(x), f64::from(y)).after(self)
    }

    /// The map back, or `None` when the element is seen edge-on or scaled
    /// to nothing.
    pub(crate) fn inverse(&self) -> Option<Self> {
        let [a, b, c, d, e, f, g, h, i] = self.0;
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        // (An infinite or NaN determinant has no usable inverse either.)
        if !det.is_finite() || det.abs() < 1e-6 {
            return None;
        }
        let k = 1.0 / det;
        Some(Self([
            (e * i - f * h) * k,
            (c * h - b * i) * k,
            (b * f - c * e) * k,
            (f * g - d * i) * k,
            (a * i - c * g) * k,
            (c * d - a * f) * k,
            (d * h - e * g) * k,
            (b * g - a * h) * k,
            (a * e - b * d) * k,
        ]))
    }

    /// The offset, when this only moves the element.
    pub(crate) fn as_translation(&self) -> Option<(f32, f32)> {
        let m = &self.0;
        let identity = [1.0, 0.0, m[2], 0.0, 1.0, m[5], 0.0, 0.0, 1.0];
        let same = m.iter().zip(identity).all(|(a, b)| (a - b).abs() < 1e-6);
        same.then_some((m[2] as f32, m[5] as f32))
    }

    /// Whether this is a scale and a move without a flip.
    pub(crate) fn is_upright(&self) -> bool {
        self.upright().is_some()
    }

    /// Scale factors, when this is a scale and a move without a flip.
    fn upright(&self) -> Option<(f64, f64)> {
        let m = &self.0;
        let flat = [m[1], m[3], m[6], m[7]].iter().all(|v| v.abs() < 1e-6);
        let (sx, sy) = (m[0] / m[8], m[4] / m[8]);
        (flat && m[8] >= NEAR && sx > 0.0 && sy > 0.0).then_some((sx, sy))
    }

    fn homogeneous(&self, x: f64, y: f64) -> (f64, f64, f64) {
        let m = &self.0;
        (
            m[0] * x + m[1] * y + m[2],
            m[3] * x + m[4] * y + m[5],
            m[6] * x + m[7] * y + m[8],
        )
    }

    /// Where `(x, y)` lands; `None` behind the camera.
    pub(crate) fn apply(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (px, py, w) = self.homogeneous(x, y);
        (w >= NEAR).then(|| (px / w, py / w))
    }

    /// Project a polygon, cut off where it passes the camera.
    fn polygon(&self, points: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let h: Vec<_> = points.iter().map(|p| self.homogeneous(p.0, p.1)).collect();
        let mut out = Vec::with_capacity(h.len() + 1);
        for (i, &a) in h.iter().enumerate() {
            let b = h[(i + 1) % h.len()];
            if a.2 >= NEAR {
                out.push((a.0 / a.2, a.1 / a.2));
            }
            if (a.2 >= NEAR) != (b.2 >= NEAR) {
                let t = (NEAR - a.2) / (b.2 - a.2);
                let at = |p: f64, q: f64| (p + (q - p) * t) / NEAR;
                out.push((at(a.0, b.0), at(a.1, b.1)));
            }
        }
        out
    }

    /// Bounding box of the projected `r`; `None` when nothing of it is in
    /// front of the camera.
    pub(crate) fn bounds(&self, r: &Rect) -> Option<Rect> {
        let (x0, y0, x1, y1) = extent(&self.polygon(&corners(r)))?;
        Some(Rect::new(
            x0 as f32,
            y0 as f32,
            (x1 - x0) as f32,
            (y1 - y0) as f32,
        ))
    }

    /// [`Self::bounds`] in whole pixels, as a clip rectangle.
    pub(crate) fn clip_box(&self, r: &Rect) -> (i32, i32, u32, u32) {
        let Some(b) = extent(&self.polygon(&corners(r))) else {
            return (0, 0, 0, 0);
        };
        // An upright box ends at the pixels its fill ends at.
        let (x0, y0, x1, y1) = if self.upright().is_some() {
            (whole(b.0), whole(b.1), whole(b.2), whole(b.3))
        } else {
            {
                let (x0, y0) = (snap(b.0).floor(), snap(b.1).floor());
                (x0, y0, snap(b.2).ceil(), snap(b.3).ceil())
            }
        };
        (x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
    }

    /// Whether the front of `r` faces away from the viewer.
    pub(crate) fn shows_back(&self, r: &Rect) -> bool {
        let p = self.polygon(&corners(r));
        let area: f64 = (0..p.len())
            .map(|i| (p[i], p[(i + 1) % p.len()]))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        area < 0.0
    }
}

fn corners(r: &Rect) -> [(f64, f64); 4] {
    let (x, y) = (f64::from(r.x), f64::from(r.y));
    let (w, h) = (f64::from(r.width), f64::from(r.height));
    [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
}

/// Bounding box `(x0, y0, x1, y1)` of some points.
fn extent(points: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let &(x, y) = points.first()?;
    let far = |v: f64| v.clamp(-FAR, FAR);
    let all = points.iter().fold((x, y, x, y), |b, p| {
        (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
    });
    Some((far(all.0), far(all.1), far(all.2), far(all.3)))
}

/// Intersection of two rectangles, possibly empty.
pub(super) fn intersect(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

/// The part of a polygon inside `clip` (Sutherland-Hodgman).
fn clip_polygon(points: &[(f64, f64)], clip: &Rect) -> Vec<(f64, f64)> {
    let [(x0, y0), _, (x1, y1), _] = corners(clip);
    let mut poly = points.to_vec();
    // Signed distance inside each edge.
    let edges: [&dyn Fn((f64, f64)) -> f64; 4] =
        [&|p| p.0 - x0, &|p| x1 - p.0, &|p| p.1 - y0, &|p| y1 - p.1];
    for inside in edges {
        let mut out = Vec::with_capacity(poly.len() + 1);
        for (i, &a) in poly.iter().enumerate() {
            let b = poly[(i + 1) % poly.len()];
            let (da, db) = (inside(a), inside(b));
            if da >= 0.0 {
                out.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
        }
        poly = out;
    }
    poly
}

/// Drop the rounding noise of a matrix, which would tip coordinates half
/// way between two pixels to either side.
fn snap(v: f64) -> f64 {
    (v * 256.0).round() / 256.0
}

/// The nearest whole number, halves up.
fn whole(v: f64) -> f64 {
    (snap(v.clamp(-FAR, FAR)) + 0.5).floor()
}

fn point(p: (f64, f64)) -> (i32, i32) {
    (whole(p.0) as i32, whole(p.1) as i32)
}

/// A backend whose coordinates are those of a transformed element.
pub(super) struct Projected<'a> {
    pub inner: &'a mut dyn SdiBackend,
    /// From the element's plane to the bound surface.
    pub projection: Projection,
    /// Clips of the element's own contents, in its plane. (`inner` clips
    /// to its bounding box, which is larger when it is rotated.)
    pub clip: Option<Rect>,
    /// Part of the bound surface that can show anything.
    pub visible: Rect,
}

oasis_types::impl_sdi_defaults!(
    Projected<'_>;
    except SdiShapes, SdiGradients, SdiText, SdiTextures, SdiVector
);

impl Projected<'_> {
    fn polygon(&mut self, points: &[(f64, f64)], color: Color) -> Result<()> {
        let clipped;
        let points = match &self.clip {
            Some(clip) if self.projection.upright().is_none() => {
                clipped = clip_polygon(points, clip);
                &clipped[..]
            },
            _ => points,
        };
        let shown: Vec<_> = self.projection.polygon(points);
        if shown.len() < 3 {
            return Ok(());
        }
        let shown: Vec<_> = shown.into_iter().map(point).collect();
        self.inner.fill_polygon(&shown, color)
    }

    /// How long a step `(dx, dy)` at `at` comes out.
    fn length(&self, at: (f64, f64), dx: f64, dy: f64) -> Option<f64> {
        let a = self.projection.apply(at.0 - dx / 2.0, at.1 - dy / 2.0)?;
        let b = self.projection.apply(at.0 + dx / 2.0, at.1 + dy / 2.0)?;
        Some((a.0 - b.0).hypot(a.1 - b.1))
    }

    /// A line of `width` around the segment `a`-`b`. (A polygon thinner
    /// than two pixels has holes, so thin ones are drawn as lines, whose
    /// first and last pixel lie `inset` inside the segment.)
    fn line(
        &mut self,
        a: (f64, f64),
        b: (f64, f64),
        width: f64,
        inset: f64,
        color: Color,
    ) -> Result<()> {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy).max(1e-6);
        let (nx, ny) = (-dy / len * width, dx / len * width);
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        if let Some(thick) = self.length(mid, nx, ny)
            && thick < 1.5
            && let inset = inset.min(len / 2.0) / len
            && let (Some(a), Some(b)) = (
                self.projection.apply(a.0 + dx * inset, a.1 + dy * inset),
                self.projection.apply(b.0 - dx * inset, b.1 - dy * inset),
            )
        {
            let at = |p: (f64, f64)| point((p.0 - 0.5, p.1 - 0.5));
            let (a, b) = (at(a), at(b));
            return self.inner.draw_line(a.0, a.1, b.0, b.1, 1, color);
        }
        let (hx, hy) = (nx / 2.0, ny / 2.0);
        self.polygon(
            &[
                (a.0 + hx, a.1 + hy),
                (b.0 + hx, b.1 + hy),
                (b.0 - hx, b.1 - hy),
                (a.0 - hx, a.1 - hy),
            ],
            color,
        )
    }

    /// The band of `width` inside a closed outline.
    fn ring(
        &mut self,
        outer: &[(f64, f64)],
        inner: &[(f64, f64)],
        width: u16,
        color: Color,
    ) -> Result<()> {
        let n = outer.len();
        for i in 0..n {
            let j = (i + 1) % n;
            let mid = |k: usize| {
                let (o, p) = (outer[k], inner[k]);
                ((o.0 + p.0) / 2.0, (o.1 + p.1) / 2.0)
            };
            let thin = self.length(mid(i), 0.0, f64::from(width));
            if thin.is_some_and(|t| t < 1.5) {
                self.line(mid(i), mid(j), f64::from(width), 0.0, color)?;
            } else {
                self.polygon(&[outer[i], outer[j], inner[j], inner[i]], color)?;
            }
        }
        Ok(())
    }

    /// Draw `src` (`(x, y, w, h)` in texels) of a texture into the
    /// element's rectangle `dst`.
    fn image(&mut self, tex: TextureId, src: (u32, u32, u32, u32), dst: Rect) -> Result<()> {
        let (Some(back), Some(shown)) = (self.projection.inverse(), self.projection.bounds(&dst))
        else {
            return Ok(());
        };
        let area = intersect(&shown, &self.visible);
        let dst_visible = self.clip.map_or(dst, |clip| intersect(&dst, &clip));
        if area.width <= 0.0 || area.height <= 0.0 || dst.width <= 0.0 || dst.height <= 0.0 {
            return Ok(());
        }
        let pixels = f64::from(area.width) * f64::from(area.height);
        let step = (pixels / MAX_IMAGE_PIECES).sqrt().ceil().max(1.0);
        // Texels per unit of `dst`, and in one piece.
        let (tx, ty) = (
            f64::from(src.2) / f64::from(dst.width),
            f64::from(src.3) / f64::from(dst.height),
        );
        let rows = (f64::from(area.height) / step).ceil() as i32;
        let cols = (f64::from(area.width) / step).ceil() as i32;
        let (left, top) = (
            f64::from(area.x).floor() as i32,
            f64::from(area.y).floor() as i32,
        );
        let side = step as i32;
        for row in 0..=rows {
            for col in 0..=cols {
                let (x, y) = (left + col * side, top + row * side);
                let center = (f64::from(x) + step / 2.0, f64::from(y) + step / 2.0);
                let Some((u, v)) = back.unproject(&self.projection, center) else {
                    continue;
                };
                if !contains(&dst_visible, u, v) {
                    continue;
                }
                // How much of the image one piece covers.
                let next = back.unproject(&self.projection, (center.0 + step, center.1));
                let size = next.map_or(1.0, |n| (n.0 - u).hypot(n.1 - v));
                let part = |at: f64, scale: f64, from: u32, len: u32| {
                    let n = (size * scale).round().clamp(1.0, f64::from(len.max(1)));
                    let last = (f64::from(len) - n).max(0.0);
                    let start = (at * scale - n / 2.0).round().clamp(0.0, last);
                    (from + start as u32, n as u32)
                };
                let (sx, sw) = part(u - f64::from(dst.x), tx, src.0, src.2);
                let (sy, sh) = part(v - f64::from(dst.y), ty, src.1, src.3);
                let side = side as u32;
                self.inner.blit_sub(tex, sx, sy, sw, sh, x, y, side, side)?;
            }
        }
        Ok(())
    }

    /// Draw a texture of `size` texels into the element's rectangle
    /// `dst`: all of it, or its part `src`.
    pub(super) fn draw_image(
        &mut self,
        tex: TextureId,
        size: (u32, u32),
        src: Option<(u32, u32, u32, u32)>,
        dst: Rect,
    ) -> Result<()> {
        if self.projection.upright().is_some() {
            let (x, y, w, h) = self.projection.clip_box(&dst);
            return match src {
                Some((sx, sy, sw, sh)) => self.inner.blit_sub(tex, sx, sy, sw, sh, x, y, w, h),
                None => self.inner.blit(tex, x, y, w, h),
            };
        }
        self.image(tex, src.unwrap_or((0, 0, size.0, size.1)), dst)
    }

    /// Draw text as the pixels its glyphs cover, each sampled four times.
    fn glyphs(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_size: u16,
        color: Color,
        bold: bool,
        italic: bool,
    ) -> Result<()> {
        let Some(back) = self.projection.inverse() else {
            return Ok(());
        };
        // As wide as the backend's own font would have made it.
        let plain = bitmap_font_width(text, font_size);
        let stretch = f64::from(self.inner.measure_text(text, font_size)) / plain.max(1.0);
        let unit = f64::from(font_size.max(1)) / 8.0;
        let mut spans: Vec<BatchRect> = Vec::new();
        let mut pen = f64::from(x);
        let top = f64::from(y);
        for ch in text.chars() {
            let advance = f64::from(bitmap_font::glyph_advance_scaled(ch, font_size)) * stretch;
            let origin = pen;
            pen += advance;
            if ch == ' ' {
                continue;
            }
            // (Bold is one pixel wider, italic leans two bits to the right.)
            let cell = Rect::new(
                origin as f32,
                y as f32,
                (8.0 * unit * stretch + 1.0 + 2.0 * unit) as f32,
                f32::from(font_size),
            );
            let cell = self.clip.map_or(cell, |clip| intersect(&cell, &clip));
            let Some(shown) = self.projection.bounds(&cell) else {
                continue;
            };
            let area = intersect(&shown, &self.visible);
            if area.width <= 0.0 || area.height <= 0.0 {
                continue;
            }
            let bits = bitmap_font::glyph(ch);
            let pad = i32::from(bitmap_font::glyph_metrics(ch).0);
            let set = |u: f64, row: i32| {
                let col = (u / unit).floor() as i32 + pad;
                u >= 0.0 && (0..8).contains(&col) && bits[row as usize] & (0x80 >> col) != 0
            };
            let ink = |px: f64, py: f64| {
                let Some((u, v)) = back.unproject(&self.projection, (px, py)) else {
                    return false;
                };
                let row = ((v - top) / unit).floor() as i32;
                if !(0..8).contains(&row) || !contains(&cell, u, v) {
                    return false;
                }
                let lean = if italic {
                    f64::from(7 - row) * unit / 4.0
                } else {
                    0.0
                };
                let u = (u - origin) / stretch - lean;
                set(u, row) || (bold && set(u - 1.0, row))
            };
            let (x0, x1) = (area.x.floor() as i32, (area.x + area.width).ceil() as i32);
            let (y0, y1) = (area.y.floor() as i32, (area.y + area.height).ceil() as i32);
            for py in y0..y1 {
                for px in x0..x1 {
                    let (fx, fy) = (f64::from(px), f64::from(py));
                    let samples = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];
                    let hit = samples.iter().filter(|s| ink(fx + s.0, fy + s.1)).count();
                    if hit == 0 {
                        continue;
                    }
                    let shade = color.apply_opacity(hit as f32 / 4.0);
                    match spans.last_mut() {
                        Some(s) if s.y == py && s.x + s.w as i32 == px && s.color == shade => {
                            s.w += 1;
                        },
                        _ => spans.push(BatchRect {
                            x: px,
                            y: py,
                            w: 1,
                            h: 1,
                            color: shade,
                        }),
                    }
                }
            }
        }
        if spans.is_empty() {
            return Ok(());
        }
        self.inner.submit_rect_batch(&spans)
    }
}

impl Projection {
    /// `self` (the inverse of `forward`) applied to a screen point; `None`
    /// for points of the plane behind the camera.
    fn unproject(&self, forward: &Self, at: (f64, f64)) -> Option<(f64, f64)> {
        let (x, y, w) = self.homogeneous(at.0, at.1);
        if w.abs() < 1e-12 {
            return None;
        }
        let (x, y) = (x / w, y / w);
        (forward.homogeneous(x, y).2 >= NEAR).then_some((x, y))
    }

    /// The point of the element shown at `(x, y)`.
    pub(crate) fn point_under(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (x, y) = self
            .inverse()?
            .unproject(self, (f64::from(x), f64::from(y)))?;
        Some((x as f32, y as f32))
    }
}

fn contains(r: &Rect, x: f64, y: f64) -> bool {
    let [(x0, y0), _, (x1, y1), _] = corners(r);
    x >= x0 && x < x1 && y >= y0 && y < y1
}

fn bitmap_font_width(text: &str, font_size: u16) -> f64 {
    f64::from(oasis_types::backend::bitmap_measure_text(text, font_size))
}

/// Outline of a rounded rectangle, clockwise from the top left corner.
fn rounded_outline(x: f64, y: f64, w: f64, h: f64, r: f64) -> Vec<(f64, f64)> {
    let centers = [
        (x + r, y + r, 180.0),
        (x + w - r, y + r, 270.0),
        (x + w - r, y + h - r, 0.0),
        (x + r, y + h - r, 90.0),
    ];
    let mut out = Vec::with_capacity(4 * (ARC_STEPS + 1));
    for (cx, cy, from) in centers {
        for i in 0..=ARC_STEPS {
            let a = (from + 90.0 * i as f64 / ARC_STEPS as f64).to_radians();
            out.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    out
}

impl SdiCore for Projected<'_> {
    fn init(&mut self, _w: u32, _h: u32) -> Result<()> {
        Err(unsupported("init inside a transform"))
    }

    fn clear(&mut self, _color: Color) -> Result<()> {
        Err(unsupported("clear inside a transform"))
    }

    /// The caller drew this texture at its own size, or it would have
    /// used [`Projected::draw_image`].
    fn blit(&mut self, tex: TextureId, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let dst = Rect::new(x as f32, y as f32, w as f32, h as f32);
        self.draw_image(tex, (w, h), None, dst)
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) -> Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let rect = Rect::new(x as f32, y as f32, w as f32, h as f32);
        if self.projection.upright().is_some() {
            let (x, y, w, h) = self.projection.clip_box(&rect);
            return self.inner.fill_rect(x, y, w.max(1), h.max(1), color);
        }
        let rect = self.clip.map_or(rect, |clip| intersect(&rect, &clip));
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return Ok(());
        }
        let [(x0, y0), _, (x1, y1), _] = corners(&rect);
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        // A dot (of a stroke stepped dot by dot): cover its bounding box.
        if w.max(h) <= 2
            && let Some(b) = self.projection.bounds(&rect)
            && b.width.max(b.height) < 4.0
        {
            let side = |v: f32| (v - 0.2).ceil().max(1.0);
            let (sw, sh) = (side(b.width), side(b.height));
            let left = b.x + (b.width - sw) / 2.0;
            let top = b.y + (b.height - sh) / 2.0;
            let (px, py) = (left.round() as i32, top.round() as i32);
            return self.inner.fill_rect(px, py, sw as u32, sh as u32, color);
        }
        if rect.width >= rect.height {
            self.line((x0, cy), (x1, cy), y1 - y0, 0.5, color)
        } else {
            self.line((cx, y0), (cx, y1), x1 - x0, 0.5, color)
        }
    }

    fn draw_text(&mut self, text: &str, x: i32, y: i32, size: u16, color: Color) -> Result<()> {
        self.draw_text_styled(text, x, y, size, color, false, false)
    }

    fn swap_buffers(&mut self) -> Result<()> {
        Err(unsupported("swap inside a transform"))
    }

    fn load_texture(&mut self, w: u32, h: u32, rgba: &[u8]) -> Result<TextureId> {
        self.inner.load_texture(w, h, rgba)
    }

    fn destroy_texture(&mut self, tex: TextureId) -> Result<()> {
        self.inner.destroy_texture(tex)
    }

    fn set_clip_rect(&mut self, _x: i32, _y: i32, _w: u32, _h: u32) -> Result<()> {
        Err(unsupported("clips inside a transform"))
    }

    fn reset_clip_rect(&mut self) -> Result<()> {
        Err(unsupported("clips inside a transform"))
    }

    fn measure_text(&self, text: &str, font_size: u16) -> u32 {
        self.inner.measure_text(text, font_size)
    }

    fn read_pixels(&self, _x: i32, _y: i32, _w: u32, _h: u32) -> Result<Vec<u8>> {
        Err(unsupported("readback inside a transform"))
    }

    fn shutdown(&mut self) -> Result<()> {
        Err(unsupported("shutdown inside a transform"))
    }
}

impl SdiText for Projected<'_> {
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
        // The backend's own font, unless it would have to be stretched.
        if let Some((sx, sy)) = self.projection.upright()
            && (sx / sy - 1.0).abs() < 0.02
            && let Some(at) = self.projection.apply(f64::from(x), f64::from(y))
        {
            let (x, y) = point(at);
            let size = (f64::from(font_size) * sy).round().clamp(1.0, 4096.0) as u16;
            return self
                .inner
                .draw_text_styled(text, x, y, size, color, bold, italic);
        }
        self.glyphs(text, x, y, font_size, color, bold, italic)
    }
}

impl SdiShapes for Projected<'_> {
    fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        radius: u16,
        color: Color,
    ) -> Result<()> {
        if let Some((_, scale)) = self.projection.upright() {
            let rect = Rect::new(x as f32, y as f32, w as f32, h as f32);
            let (x, y, w, h) = self.projection.clip_box(&rect);
            let radius = (f64::from(radius) * scale).round() as u16;
            return self.inner.fill_rounded_rect(x, y, w, h, radius, color);
        }
        let (x, y, w, h) = (f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        let r = f64::from(radius).min(w / 2.0).min(h / 2.0);
        self.polygon(&rounded_outline(x, y, w, h, r), color)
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
        let (x, y, w, h) = (f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        let r = f64::from(radius).min(w / 2.0).min(h / 2.0);
        let s = f64::from(stroke_width).min(w / 2.0).min(h / 2.0);
        let inside = (w - 2.0 * s, h - 2.0 * s, (r - s).max(0.0));
        self.ring(
            &rounded_outline(x, y, w, h, r),
            &rounded_outline(x + s, y + s, inside.0, inside.1, inside.2),
            stroke_width,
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
        // (Integer coordinates name pixels: a line runs through centres.)
        let center = |x: i32, y: i32| (f64::from(x) + 0.5, f64::from(y) + 0.5);
        let width = f64::from(width.max(1));
        self.line(center(x1, y1), center(x2, y2), width, 0.0, color)
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, radius: u16, color: Color) -> Result<()> {
        let r = f64::from(radius) + 0.5;
        let (x, y) = (f64::from(cx) + 0.5 - r, f64::from(cy) + 0.5 - r);
        self.polygon(&rounded_outline(x, y, 2.0 * r, 2.0 * r, r), color)
    }

    fn stroke_circle(
        &mut self,
        cx: i32,
        cy: i32,
        radius: u16,
        stroke_width: u16,
        color: Color,
    ) -> Result<()> {
        let r = f64::from(radius) + 0.5;
        let inner = (r - f64::from(stroke_width)).max(0.0);
        let circle = |r: f64| {
            let (x, y) = (f64::from(cx) + 0.5 - r, f64::from(cy) + 0.5 - r);
            rounded_outline(x, y, 2.0 * r, 2.0 * r, r)
        };
        self.ring(&circle(r), &circle(inner), stroke_width, color)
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
        self.fill_polygon(&[(x1, y1), (x2, y2), (x3, y3)], color)
    }
}

impl SdiVector for Projected<'_> {
    fn fill_polygon(&mut self, points: &[(i32, i32)], color: Color) -> Result<()> {
        let points: Vec<_> = points
            .iter()
            .map(|p| (f64::from(p.0), f64::from(p.1)))
            .collect();
        self.polygon(&points, color)
    }
}

impl SdiTextures for Projected<'_> {}

impl SdiGradients for Projected<'_> {
    fn fill_rect_gradient(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        gradient: &GradientStyle,
    ) -> Result<()> {
        if self.projection.upright().is_some() {
            let rect = Rect::new(x as f32, y as f32, w as f32, h as f32);
            let (x, y, w, h) = self.projection.clip_box(&rect);
            return self.inner.fill_rect_gradient(x, y, w, h, gradient);
        }
        // Flat cells, as many as there are distinguishable shades.
        let (cols, rows) = match gradient {
            GradientStyle::Vertical { .. } => (1, h.min(64)),
            GradientStyle::Horizontal { .. } => (w.min(64), 1),
            GradientStyle::FourCorner { .. } => (w.min(12), h.min(12)),
        };
        let mix = |a: Color, b: Color, t: f32| {
            let c = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
            Color::rgba(c(a.r, b.r), c(a.g, b.g), c(a.b, b.b), c(a.a, b.a))
        };
        for row in 0..rows {
            for col in 0..cols {
                let u = (col as f32 + 0.5) / cols as f32;
                let v = (row as f32 + 0.5) / rows as f32;
                let color = match *gradient {
                    GradientStyle::Vertical { top, bottom } => mix(top, bottom, v),
                    GradientStyle::Horizontal { left, right } => mix(left, right, u),
                    GradientStyle::FourCorner {
                        top_left,
                        top_right,
                        bottom_left,
                        bottom_right,
                    } => mix(
                        mix(top_left, top_right, u),
                        mix(bottom_left, bottom_right, u),
                        v,
                    ),
                };
                let at = |i: u32, n: u32, from: i32, len: u32| {
                    f64::from(from) + f64::from(len) * f64::from(i) / f64::from(n)
                };
                let (x0, x1) = (at(col, cols, x, w), at(col + 1, cols, x, w));
                let (y0, y1) = (at(row, rows, y, h), at(row + 1, rows, y, h));
                self.polygon(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], color)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::TransformFunction as T;
    use oasis_backend_ue5::Ue5Backend;

    fn projection(transforms: &[T], origin: (f32, f32)) -> Projection {
        let m = Matrix3d::from_css_transforms_3d(transforms, origin.0, origin.1, 0.0, (0.0, 0.0));
        Projection::new(&m)
    }

    fn close(a: Option<(f64, f64)>, b: (f64, f64)) -> bool {
        a.is_some_and(|a| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3)
    }

    #[test]
    fn inverse_undoes_a_perspective() {
        let p = projection(&[T::Perspective(300.0), T::RotateY(40.0)], (50.0, 20.0));
        let back = p.inverse().expect("not edge-on");
        let shown = p.apply(80.0, 35.0).expect("in front");
        assert!(close(back.unproject(&p, shown), (80.0, 35.0)));
        assert_eq!(projection(&[T::RotateY(90.0)], (0.0, 0.0)).inverse(), None);
    }

    #[test]
    fn polygons_end_at_the_camera() {
        // The right half swings past the viewer, 100 px away.
        let p = projection(&[T::Perspective(100.0), T::RotateY(-80.0)], (0.0, 0.0));
        let r = Rect::new(-500.0, 0.0, 1000.0, 10.0);
        let shown = p.polygon(&corners(&r));
        assert_eq!(shown.len(), 4);
        assert!(shown.iter().all(|q| q.0.is_finite() && q.1.is_finite()));
        assert!(p.apply(500.0, 0.0).is_none() != p.apply(-500.0, 0.0).is_none());
    }

    fn at(b: &Ue5Backend, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * 100 + x) * 4) as usize;
        [b.buffer()[i], b.buffer()[i + 1], b.buffer()[i + 2]]
    }

    fn through(b: &mut Ue5Backend, projection: Projection, clip: Option<Rect>) -> Projected<'_> {
        b.clear(Color::rgb(0, 0, 0)).expect("clear");
        Projected {
            inner: b,
            projection,
            clip,
            visible: Rect::new(0.0, 0.0, 100.0, 100.0),
        }
    }

    #[test]
    fn images_turn_and_scale_with_their_box() {
        const R: [u8; 4] = [255, 0, 0, 255];
        const G: [u8; 4] = [0, 255, 0, 255];
        const B: [u8; 4] = [0, 0, 255, 255];
        const W: [u8; 4] = [255; 4];
        let mut b = Ue5Backend::new(100, 100);
        let tex = b
            .load_texture(2, 2, &[R, G, B, W].concat())
            .expect("texture");
        let quarter = projection(&[T::Rotate(90.0)], (50.0, 50.0));
        let dst = Rect::new(30.0, 30.0, 40.0, 40.0);
        through(&mut b, quarter, None)
            .draw_image(tex, (2, 2), None, dst)
            .expect("draw");
        // Clockwise: the bottom left corner (blue) comes to the top left.
        let corners = [(40, 40), (60, 40), (40, 60), (60, 60)].map(|(x, y)| at(&b, x, y));
        assert_eq!(corners, [B, R, W, G].map(|c| [c[0], c[1], c[2]]));
        assert_eq!(at(&b, 28, 50), [0; 3]);

        // The green part alone, mirrored and clipped to its left half,
        // which is shown on the right.
        let mirror = projection(&[T::Scale(-1.0, 1.0)], (50.0, 50.0));
        let clip = Rect::new(30.0, 30.0, 20.0, 40.0);
        through(&mut b, mirror, Some(clip))
            .draw_image(tex, (1, 1), Some((1, 0, 1, 1)), dst)
            .expect("draw");
        assert_eq!((at(&b, 40, 50), at(&b, 60, 50)), ([0; 3], [0, 255, 0]));
    }

    /// Thin fills have no holes whatever the angle, and shapes that share
    /// an edge leave no gap.
    #[test]
    fn turned_fills_are_solid() {
        let white = Color::rgb(255, 255, 255);
        for angle in (0..180).step_by(7) {
            let mut b = Ue5Backend::new(100, 100);
            let p = projection(&[T::Rotate(angle as f32)], (50.5, 50.5));
            let mut turned = through(&mut b, p, None);
            turned.fill_rect(20, 50, 61, 1, white).expect("line");
            for i in -25..=25 {
                let (s, c) = (angle as f64).to_radians().sin_cos();
                let (x, y) = (50.5 + i as f64 * c, 50.5 + i as f64 * s);
                let near = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy)));
                let hit = near
                    .map(|(dx, dy)| ((x as i32 + dx) as u32, (y as i32 + dy) as u32))
                    .any(|(x, y)| at(&b, x, y) != [0; 3]);
                assert!(hit, "hole at {i} of a line at {angle} degrees");
            }
            let mut turned = through(&mut b, p, None);
            turned.fill_rect(30, 30, 20, 40, white).expect("left");
            turned.fill_rect(50, 30, 21, 40, white).expect("right");
            let solid = (42..59).all(|x| (42..59).all(|y| at(&b, x, y) != [0; 3]));
            assert!(solid, "gap at {angle} degrees");
        }
    }
}
