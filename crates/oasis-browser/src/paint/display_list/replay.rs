//! Display-list replay against an `SdiBackend`.
//!
//! [`DisplayList::replay`] draws every item in order, applying scroll
//! translation, opacity stacks, clip stacks, sticky offset
//! re-computation, and compositing-layer offscreen render-target
//! management. It batches consecutive `FillRect` items into [`SdiBatch::submit_rect_batch`]
//! and consecutive same-style `DrawText` items into
//! [`SdiBatch::submit_text_batch`] so backends can emit a single GPU
//! draw call per batch.
//!
//! [`SdiBatch::submit_rect_batch`]: oasis_types::backend::SdiBatch::submit_rect_batch
//! [`SdiBatch::submit_text_batch`]: oasis_types::backend::SdiBatch::submit_text_batch

use oasis_types::backend::{
    BatchRect, BatchText, BlendMode as BackendBlendMode, Color, GradientStyle, RenderTargetId,
    SdiBackend, TextureId,
};
use oasis_types::error::Result;

#[cfg(feature = "web-fonts")]
use super::WebFontRenderer;
use super::mask::{MaskParams, apply_mask};
use super::{DisplayItem, DisplayList};
use crate::css::values::BorderStyle;
use crate::css::values::types::{BlendMode as CssBlendMode, FilterFunction};
use crate::layout::box_model::Rect;
use crate::paint::filter_chain::{MAX_BLUR_REACH, blur_reach};
use crate::paint::projected::{Projected, Projection, intersect};
use crate::paint::region::{self, ClipBox, Region};

/// Span of surface coordinates (from 0) an oversized offscreen layer
/// is clipped to. Covers a 4K framebuffer or a maximal parent layer.
const LAYER_SURFACE_SPAN: i32 = 4096;
/// Extra pixels kept on each side of the clipped span so filters that
/// sample neighbours (`blur()`) still see content just off-surface.
const LAYER_PAD: i32 = 128;
/// Longest layer side allocated as-is; longer sides are clipped.
const MAX_LAYER_SIDE: u32 = (LAYER_SURFACE_SPAN + 2 * LAYER_PAD) as u32;

/// About how often a replay may draw an item again for another rectangle
/// of the shape it is clipped to. Past that the box around the shape has
/// to do.
const MAX_SHAPED_DRAWS: usize = if cfg!(target_os = "psp") {
    4_000
} else {
    100_000
};
/// Fewest pixel rows of a shape that is turned.
const TURNED_ROWS: u32 = 3;
/// How many times over a replay may filter as many pixels as the surface
/// has for `backdrop-filter`.
const MAX_BACKDROP_SURFACES: u64 = 4;
/// The same for the layers of `filter`. Those past it change the colours
/// of what is drawn, but blur nothing.
const MAX_FILTER_SURFACES: u64 = 16;

/// The glyph renderer handed to a replay (`None` = backend bitmap text).
#[cfg(feature = "web-fonts")]
pub(super) type Fonts<'r> = Option<&'r mut dyn WebFontRenderer>;
/// The glyph renderer handed to a replay; without `web-fonts` there is
/// none, so this is always `None`.
#[cfg(not(feature = "web-fonts"))]
pub(super) type Fonts<'r> = Option<std::marker::PhantomData<&'r ()>>;

/// Bound one axis (`pos`, `len` in the current surface's coordinates)
/// of an offscreen layer.
///
/// An offscreen target costs `w * h * 4` bytes on every backend (and a
/// CPU filter pass reads that much back), so a `33_554_432 px` box with
/// `opacity` / `filter` used to request terabytes. Layers up to
/// [`MAX_LAYER_SIDE`] are untouched; a longer axis is clipped to the
/// part that can reach the surface, which is all that can show.
fn bound_layer_axis(pos: i32, len: u32) -> (i32, u32) {
    if len <= MAX_LAYER_SIDE {
        return (pos, len);
    }
    let lo = pos.max(-LAYER_PAD);
    let hi = (i64::from(pos) + i64::from(len)).min(i64::from(LAYER_SURFACE_SPAN + LAYER_PAD));
    if hi <= i64::from(lo) {
        (lo, 1)
    } else {
        (lo, (hi - i64::from(lo)) as u32)
    }
}

/// Convert a parsed CSS `BlendMode` into the backend's `BlendMode`
/// (they are the same 16-variant vocabulary — a direct map).
fn css_blend_to_backend(m: CssBlendMode) -> BackendBlendMode {
    match m {
        CssBlendMode::Normal => BackendBlendMode::Normal,
        CssBlendMode::Multiply => BackendBlendMode::Multiply,
        CssBlendMode::Screen => BackendBlendMode::Screen,
        CssBlendMode::Overlay => BackendBlendMode::Overlay,
        CssBlendMode::Darken => BackendBlendMode::Darken,
        CssBlendMode::Lighten => BackendBlendMode::Lighten,
        CssBlendMode::ColorDodge => BackendBlendMode::ColorDodge,
        CssBlendMode::ColorBurn => BackendBlendMode::ColorBurn,
        CssBlendMode::HardLight => BackendBlendMode::HardLight,
        CssBlendMode::SoftLight => BackendBlendMode::SoftLight,
        CssBlendMode::Difference => BackendBlendMode::Difference,
        CssBlendMode::Exclusion => BackendBlendMode::Exclusion,
        CssBlendMode::Hue => BackendBlendMode::Hue,
        CssBlendMode::Saturation => BackendBlendMode::Saturation,
        CssBlendMode::Color => BackendBlendMode::Color,
        CssBlendMode::Luminosity => BackendBlendMode::Luminosity,
    }
}

/// Entry in the compositor layer stack kept during a replay.
struct ActiveLayer<'a> {
    /// Allocated render target id. `None` when the backend has no
    /// render targets and the layer fell
    /// through to the opacity-only fast path.
    id: Option<RenderTargetId>,
    /// Destination rect on the parent surface.
    dst_x: i32,
    dst_y: i32,
    dst_w: u32,
    dst_h: u32,
    /// Composite parameters.
    opacity: f32,
    blend: BackendBlendMode,
    /// Filter chain applied to the layer pixels between unbind and
    /// composite. Empty = no filter pass, fast composite_render_target
    /// path. Non-empty triggers a CPU readback + filter + re-upload.
    filters: &'a [FilterFunction],
    /// Optional `mask-*` parameters. When present, the pop path
    /// rasterizes the mask source over the layer bounds and applies
    /// it to the layer's alpha channel before the final composite.
    mask: Option<&'a MaskParams>,
    /// `(compositor_dx, compositor_dy)` from before this layer was
    /// pushed, restored on `PopCompositingLayer` so nested layers don't
    /// accumulate translation (an inner layer's origin subtracted on top
    /// of the outer layer's would leave items off-target after the pop).
    saved_compositor: (i32, i32),
}

/// A `PushTransform` group being replayed.
struct OpenTransform {
    /// From the element's plane to screen space, enclosing transforms
    /// included.
    projection: Projection,
    /// The intersected clips pushed inside the group, in its plane.
    clips: Vec<Clip>,
}

/// An intersected clip.
#[derive(Clone)]
struct Clip {
    bounds: ClipBox,
    /// The shape inside `bounds`, when it is not all of it.
    region: Option<Region>,
}

impl Clip {
    /// What is in this clip and in `other`.
    fn and(&self, other: Clip) -> Clip {
        let bounds = intersect_clip(self.bounds, other.bounds);
        let shape = match (&self.region, &other.region) {
            (None, None) => None,
            (Some(a), Some(b)) => Some(region::intersect(a, b)),
            (Some(a), None) | (None, Some(a)) => Some(region::within(a, &bounds).collect()),
        };
        match shape {
            None => Clip {
                bounds,
                region: None,
            },
            // (Down to one rectangle, it is a plain clip again.)
            Some(shape) => Clip {
                bounds: region::bounds(&shape),
                region: (shape.len() > 1).then(|| shape.into()),
            },
        }
    }
}

/// Mutable state of one replay walk.
struct ReplayState<'a> {
    /// Outer clip (browser window content area, screen space) restored
    /// when the clip stack empties.
    base_clip: Option<ClipBox>,
    opacity_stack: Vec<f32>,
    /// One entry per active compositing layer: the box-level filter
    /// chain to approximate per color on the items inside it. Empty
    /// when the layer's pixels get the real per-pixel chain on readback
    /// (render target + readback support), so a filter is never applied
    /// twice.
    filter_stack: Vec<&'a [FilterFunction]>,
    /// The *intersected* clip for each level, in screen space (scroll
    /// and sticky applied, compositor offset not): clips pushed inside
    /// and outside an offscreen layer intersect in one coordinate space,
    /// and are translated into the bound surface only when applied.
    clip_stack: Vec<Clip>,
    /// How many draws are left of [`MAX_SHAPED_DRAWS`].
    shaped_draws: usize,
    /// How many pixels may still be filtered for `backdrop-filter`.
    backdrop_pixels: u64,
    /// And how many for `filter`.
    filter_pixels: u64,
    /// How far each open sticky group has moved since recording (its own
    /// and the enclosing groups' shifts).
    sticky_stack: Vec<(i32, i32)>,
    /// The open transforms, innermost last.
    transforms: Vec<OpenTransform>,
    layer_stack: Vec<ActiveLayer<'a>>,
    /// Translation from screen space into the bound offscreen layer
    /// (`-origin` of the innermost layer with a render target; zero on
    /// the framebuffer).
    compositor_dx: i32,
    compositor_dy: i32,
    /// Consecutive `FillRect` items awaiting batched submission.
    rect_batch: Vec<BatchRect>,
    /// Consecutive same-style `DrawText` items, keyed by
    /// `(font_size, bold, italic)`.
    text_batch: Vec<BatchText<'a>>,
    text_batch_key: (u16, bool, bool),
}

impl DisplayList {
    /// The one replay walk behind [`replay`](Self::replay) and
    /// `replay_with_fonts`.
    pub(super) fn replay_inner(
        &self,
        backend: &mut dyn SdiBackend,
        scroll_dx: i32,
        scroll_dy: i32,
        base_clip: Option<ClipBox>,
        mut fonts: Fonts<'_>,
    ) -> Result<()> {
        let supports_rt = backend.supports_render_targets();
        let mut st = ReplayState::new(base_clip);
        let (w, h) = backend.viewport_size();
        st.backdrop_pixels = u64::from(w) * u64::from(h) * MAX_BACKDROP_SURFACES;
        st.filter_pixels = u64::from(w) * u64::from(h) * MAX_FILTER_SURFACES;

        let walked = self.walk(
            &mut st,
            backend,
            scroll_dx,
            scroll_dy,
            supports_rt,
            &mut fonts,
        );

        // Close the layers the walk left open — an unbalanced list, or a
        // backend error part-way — so no offscreen target stays bound
        // (every later draw, shell chrome included, would land in it).
        let mut closed = Ok(());
        while !st.layer_stack.is_empty() {
            if walked.is_ok() {
                closed = closed.and(st.pop_compositing_layer(backend));
            } else if let Some(ActiveLayer { id: Some(id), .. }) = st.layer_stack.pop() {
                let _ = backend.unbind_render_target();
                let _ = backend.destroy_render_target(id);
            }
        }
        walked.and(closed)
    }

    /// The item loop of [`Self::replay_inner`].
    #[allow(clippy::too_many_arguments)]
    fn walk<'a>(
        &'a self,
        st: &mut ReplayState<'a>,
        backend: &mut dyn SdiBackend,
        scroll_dx: i32,
        scroll_dy: i32,
        supports_rt: bool,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        for item in &self.items {
            // State items: each one ends the current batches.
            match item {
                DisplayItem::PushLayer { opacity } => {
                    st.flush(backend)?;
                    st.opacity_stack.push(*opacity);
                    continue;
                },
                DisplayItem::PopLayer => {
                    st.flush(backend)?;
                    st.opacity_stack.pop();
                    continue;
                },
                DisplayItem::PushCompositingLayer {
                    bounds,
                    opacity,
                    blend,
                    filters,
                    mask,
                } => {
                    st.flush(backend)?;
                    // `bounds` is screen space at recording time; where
                    // the layer lands now is shifted by the replay
                    // scroll delta and any enclosing sticky correction.
                    let sticky = st.sticky();
                    let (left, top) = (bounds.x.floor(), bounds.y.floor());
                    let x = region::pixel(left) + scroll_dx + sticky.0;
                    let y = region::pixel(top) + scroll_dy + sticky.1;
                    let w = (bounds.x + bounds.width - left).ceil().max(0.0) as u32;
                    let h = (bounds.y + bounds.height - top).ceil().max(0.0) as u32;
                    let (x, y, w, h) = st.on_screen((x, y, w, h));
                    let layer = PendingLayer {
                        x,
                        y,
                        w,
                        h,
                        opacity: *opacity,
                        blend: css_blend_to_backend(*blend),
                        filters,
                        mask: mask.as_deref(),
                    };
                    st.push_compositing_layer(backend, supports_rt, layer);
                    continue;
                },
                DisplayItem::PopCompositingLayer => {
                    st.flush(backend)?;
                    st.pop_compositing_layer(backend)?;
                    continue;
                },
                DisplayItem::PushSticky { index } => {
                    st.flush(backend)?;
                    st.sticky_stack
                        .push(self.sticky_correction(*index, scroll_dx, scroll_dy));
                    continue;
                },
                DisplayItem::PopSticky => {
                    st.flush(backend)?;
                    st.sticky_stack.pop();
                    continue;
                },
                DisplayItem::PushTransform { projection } => {
                    st.flush(backend)?;
                    let sticky = st.sticky();
                    let moved = projection.moved(scroll_dx + sticky.0, scroll_dy + sticky.1);
                    st.transforms.push(OpenTransform {
                        projection: match st.transforms.last() {
                            Some(outer) => outer.projection.after(&moved),
                            None => moved,
                        },
                        clips: Vec::new(),
                    });
                    continue;
                },
                DisplayItem::PopTransform => {
                    st.transforms.pop();
                    continue;
                },
                DisplayItem::PushClip { x, y, w, h } => {
                    st.flush(backend)?;
                    let sticky = st.sticky();
                    // (A `clip-path` can start at the least `i32`.)
                    let raw = (
                        x.saturating_add(scroll_dx + sticky.0),
                        y.saturating_add(scroll_dy + sticky.1),
                        *w,
                        *h,
                    );
                    let clip = Clip {
                        bounds: raw,
                        region: None,
                    };
                    st.push_clip(backend, clip)?;
                    continue;
                },
                DisplayItem::PushClipRegion { rects } => {
                    st.flush(backend)?;
                    let sticky = st.sticky();
                    let (dx, dy) = (scroll_dx + sticky.0, scroll_dy + sticky.1);
                    let rects = moved(rects, dx, dy);
                    let clip = Clip {
                        bounds: region::bounds(&rects),
                        region: Some(rects),
                    };
                    st.push_clip(backend, clip)?;
                    continue;
                },
                DisplayItem::PushUnclipped => {
                    st.flush(backend)?;
                    let all = st.base_clip.unwrap_or_else(|| {
                        let (w, h) = backend.viewport_size();
                        (-st.compositor_dx, -st.compositor_dy, w, h)
                    });
                    st.clip_stack.push(Clip {
                        bounds: all,
                        region: None,
                    });
                    st.apply_clip(backend, all)?;
                    continue;
                },
                DisplayItem::PopClip => {
                    st.flush(backend)?;
                    st.pop_clip(backend)?;
                    continue;
                },
                _ => {},
            }

            // Inside an offscreen layer items draw at target-local
            // coordinates: the compositor offset maps screen space there.
            let sticky = st.sticky();
            let (dx, dy) = (scroll_dx + sticky.0, scroll_dy + sticky.1);
            match item {
                DisplayItem::PaintedText { text, cells } => {
                    for (cell, color) in cells.iter() {
                        let cell = (cell.0 + dx, cell.1 + dy, cell.2, cell.3);
                        st.show(backend, text, (dx, dy), Some((cell, *color)), fonts)?;
                    }
                },
                DisplayItem::Backdrop {
                    x,
                    y,
                    w,
                    h,
                    filters,
                    opacity,
                } => {
                    st.flush(backend)?;
                    let area = (x + dx, y + dy, *w, *h);
                    st.filter_backdrop(backend, area, filters, *opacity)?;
                },
                // They cannot be faded one draw at a time.
                DisplayItem::Svg { .. } | DisplayItem::Canvas { .. }
                    if supports_rt && layer_opacity_product(&st.opacity_stack) < 1.0 =>
                {
                    st.show_faded(backend, item, (dx, dy), fonts)?;
                },
                _ => st.show(backend, item, (dx, dy), None, fonts)?,
            }
        }

        st.flush(backend)
    }
}

/// A `PushCompositingLayer` resolved to the replay's screen space.
struct PendingLayer<'a> {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    opacity: f32,
    blend: BackendBlendMode,
    filters: &'a [FilterFunction],
    mask: Option<&'a MaskParams>,
}

impl<'a> ReplayState<'a> {
    fn new(base_clip: Option<ClipBox>) -> Self {
        Self {
            base_clip,
            opacity_stack: Vec::new(),
            filter_stack: Vec::new(),
            clip_stack: Vec::new(),
            shaped_draws: MAX_SHAPED_DRAWS,
            backdrop_pixels: u64::MAX,
            filter_pixels: u64::MAX,
            sticky_stack: Vec::new(),
            transforms: Vec::new(),
            layer_stack: Vec::new(),
            compositor_dx: 0,
            compositor_dy: 0,
            rect_batch: Vec::new(),
            text_batch: Vec::new(),
            text_batch_key: (0, false, false),
        }
    }

    /// The innermost sticky correction (0 outside sticky boxes).
    fn sticky(&self) -> (i32, i32) {
        self.sticky_stack.last().copied().unwrap_or((0, 0))
    }

    /// Submit both pending batches.
    fn flush(&mut self, backend: &mut dyn SdiBackend) -> Result<()> {
        flush_rect_batch(backend, &mut self.rect_batch)?;
        flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)
    }

    /// The innermost clip, in screen space.
    fn clip(&self) -> Option<ClipBox> {
        self.clip_stack.last().map(|c| c.bounds).or(self.base_clip)
    }

    /// Whether no row of `item` is inside the clip. A list is recorded with
    /// a buffer zone of content that scrolling has not reached yet.
    fn is_above_or_below(&self, item: &DisplayItem, by: (i32, i32)) -> bool {
        // (A filter can move what is outside of the clip into it, and
        // transforms anything.)
        if !self.transforms.is_empty() || !self.layer_stack.is_empty() {
            return false;
        }
        let (Some(clip), Some(b)) = (self.clip(), item.bounds()) else {
            return false;
        };
        // (Accents and descenders reach out of the line of a font.)
        let pad = match item {
            DisplayItem::DrawText { font_size, .. } => i32::from(*font_size),
            // (These can draw outside of their box.)
            DisplayItem::Svg { .. } | DisplayItem::Canvas { .. } => return false,
            _ => 1,
        };
        let top = (b.y as i32).saturating_add(by.1).saturating_sub(pad);
        let bottom = ((b.y + b.height) as i32)
            .saturating_add(by.1)
            .saturating_add(pad);
        bottom < clip.1 || top > clip.1.saturating_add_unsigned(clip.3)
    }

    /// Draw one item, `by` from where it was recorded, inside the open
    /// clips and transforms. With a `cell`, only what is inside that, and
    /// in its colour.
    fn show(
        &mut self,
        backend: &mut dyn SdiBackend,
        item: &'a DisplayItem,
        by: (i32, i32),
        cell: Option<(ClipBox, Color)>,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        if self.is_above_or_below(item, by) {
            return Ok(());
        }
        let shaped = self.clip_stack.last().is_some_and(|c| c.region.is_some());
        if self.transforms.is_empty() && !shaped && cell.is_none() {
            // Inside an offscreen layer items draw at target-local
            // coordinates: the compositor offset maps screen space there.
            let (dx, dy) = (by.0 + self.compositor_dx, by.1 + self.compositor_dy);
            return self.draw(backend, item, dx, dy, None, fonts);
        }
        let turned = self
            .transforms
            .last()
            .is_some_and(|t| !t.projection.is_upright());
        // (Inside a transform that turns it, a cell is a clip of the
        // element's own.)
        let on_screen = cell
            .filter(|_| !turned)
            .map(|(cell, _)| self.on_screen(cell));
        let color = cell.map(|(_, color)| color);
        let cell = cell.filter(|_| turned).map(|(cell, _)| cell);

        let shape = self.clip_stack.last().and_then(|c| c.region.clone());
        if shape.is_none() && on_screen.is_none() {
            return self.draw_through(backend, item, by, cell, color, fonts);
        }
        // One draw for each rectangle it reaches into.
        let area = match reach(item, by) {
            Some(area) => self.on_screen(area),
            None => return Ok(()),
        };
        let area = on_screen.map_or(area, |cell| intersect_clip(cell, area));
        let parts: Vec<ClipBox> = match &shape {
            Some(shape) if self.shaped_draws > 0 => {
                if on_screen.is_none() && region::holds(shape, &area) {
                    return self.draw_through(backend, item, by, cell, color, fonts);
                }
                region::within(shape, &area).collect()
            },
            _ => vec![match self.clip() {
                Some(clip) => intersect_clip(clip, area),
                None => area,
            }],
        };
        self.shaped_draws = self.shaped_draws.saturating_sub(parts.len());
        // A flat fill of the parts themselves needs no clip.
        if self.transforms.is_empty()
            && let DisplayItem::FillRect { color, .. } = item
        {
            flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
            let opacity = layer_opacity_product(&self.opacity_stack);
            let color = layer_color(*color, opacity, &self.filter_stack);
            let (dx, dy) = (self.compositor_dx, self.compositor_dy);
            self.rect_batch
                .extend(parts.into_iter().map(|(x, y, w, h)| BatchRect {
                    x: x + dx,
                    y: y + dy,
                    w,
                    h,
                    color,
                }));
            return Ok(());
        }
        self.flush(backend)?;
        for part in parts.into_iter().filter(|p| p.2 > 0 && p.3 > 0) {
            self.apply_clip(backend, part)?;
            self.draw_through(backend, item, by, cell, color, fonts)?;
            self.flush(backend)?;
        }
        match self.clip() {
            Some(clip) => self.apply_clip(backend, clip),
            None => backend.reset_clip_rect(),
        }
    }

    /// Draw one item through the open transforms, if any.
    fn draw_through(
        &mut self,
        backend: &mut dyn SdiBackend,
        item: &'a DisplayItem,
        (dx, dy): (i32, i32),
        cell: Option<ClipBox>,
        color: Option<Color>,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        let Some(mut through) = self.projected(backend) else {
            let (dx, dy) = (dx + self.compositor_dx, dy + self.compositor_dy);
            return self.draw(backend, item, dx, dy, color, fonts);
        };
        // What the clips of the element itself leave of it, in its plane.
        let clip = self.transforms.last().and_then(|t| t.clips.last());
        let shape = clip.and_then(|c| c.region.clone());
        let parts: Vec<ClipBox> = match (shape, cell) {
            (None, None) => vec![],
            (None, Some(cell)) => vec![clip.map_or(cell, |c| intersect_clip(c.bounds, cell))],
            (Some(shape), cell) => {
                let area = reach(item, (dx, dy)).unwrap_or_default();
                let area = cell.map_or(area, |cell| intersect_clip(cell, area));
                region::within(&shape, &area).collect()
            },
        };
        let shaped = clip.is_some_and(|c| c.region.is_some()) || cell.is_some();
        self.shaped_draws = self.shaped_draws.saturating_sub(parts.len());
        let parts = if shaped && self.shaped_draws > 0 {
            parts.into_iter().map(|part| Some(rect_of(part))).collect()
        } else {
            vec![through.clip]
        };
        for clip in parts {
            through.clip = clip;
            // (`blit` alone cannot tell how large a texture is.)
            if let Some(image) = image_of(item, dx, dy) {
                through.draw_image(image.0, image.1, image.2, image.3)?;
                continue;
            }
            self.draw(&mut through, item, dx, dy, color, fonts)?;
            self.flush(&mut through)?;
        }
        Ok(())
    }

    /// Draw an SVG or canvas under a translucent layer: opaque into an
    /// offscreen one, which is then faded.
    fn show_faded(
        &mut self,
        backend: &mut dyn SdiBackend,
        item: &'a DisplayItem,
        by: (i32, i32),
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        self.flush(backend)?;
        let Some(area) = reach(item, by) else {
            return Ok(());
        };
        let (x, y, w, h) = self.on_screen(area);
        let opacities = std::mem::take(&mut self.opacity_stack);
        let layer = PendingLayer {
            x,
            y,
            w,
            h,
            opacity: layer_opacity_product(&opacities),
            blend: BackendBlendMode::Normal,
            filters: &[],
            mask: None,
        };
        self.push_compositing_layer(backend, true, layer);
        let shown = self.show(backend, item, by, None, fonts);
        let popped = self.pop_compositing_layer(backend);
        self.opacity_stack = opacities;
        shown.and(popped)
    }

    /// Put what is on the surface inside `area` through a filter chain.
    fn filter_backdrop(
        &mut self,
        backend: &mut dyn SdiBackend,
        area: ClipBox,
        filters: &[FilterFunction],
        opacity: f32,
    ) -> Result<()> {
        // (A turned box would need its backdrop turned back.)
        if self
            .transforms
            .last()
            .is_some_and(|t| !t.projection.is_upright())
        {
            return Ok(());
        }
        let area = self.on_screen(area);
        let opacity = opacity * layer_opacity_product(&self.opacity_stack);
        let (dx, dy) = (self.compositor_dx, self.compositor_dy);
        let surface = match self.layer_stack.iter().rev().find(|l| l.id.is_some()) {
            Some(layer) => (-dx, -dy, layer.dst_w, layer.dst_h),
            None => {
                let (w, h) = backend.viewport_size();
                (0, 0, w, h)
            },
        };
        let shown = intersect_clip(area, surface);
        let shown = self.clip().map_or(shown, |c| intersect_clip(shown, c));
        let (x, y, w, h) = shown;
        let pixels = u64::from(w) * u64::from(h);
        if pixels == 0 || opacity <= 0.0 || pixels > self.backdrop_pixels {
            return Ok(());
        }
        self.backdrop_pixels -= pixels;
        // The element is still painted where a backend cannot do this.
        let Ok(mut buf) = backend.read_pixels(x + dx, y + dy, w, h) else {
            self.backdrop_pixels = 0;
            return Ok(());
        };
        if buf.len() as u64 != pixels * 4 {
            return Ok(());
        }
        crate::paint::filter_chain::apply_filter_chain(&mut buf, w, h, filters);
        if opacity < 1.0 {
            for px in buf.as_chunks_mut::<4>().0 {
                px[3] = (f32::from(px[3]) * opacity).round() as u8;
            }
        }
        let texture = backend.load_texture(w, h, &buf)?;
        let shape = self.clip_stack.last().and_then(|c| c.region.clone());
        let parts = match shape {
            Some(shape) => region::within(&shape, &shown).collect(),
            None => vec![shown],
        };
        let mut drawn = Ok(());
        for part in parts {
            drawn = drawn
                .and(self.apply_clip(backend, part))
                .and_then(|()| backend.blit(texture, x + dx, y + dy, w, h));
        }
        let _ = backend.destroy_texture(texture);
        match self.clip() {
            Some(clip) => drawn.and(self.apply_clip(backend, clip)),
            None => drawn.and(backend.reset_clip_rect()),
        }
    }

    /// Apply a screen-space clip to the bound surface.
    fn apply_clip(&self, backend: &mut dyn SdiBackend, clip: ClipBox) -> Result<()> {
        backend.set_clip_rect(
            clip.0 + self.compositor_dx,
            clip.1 + self.compositor_dy,
            clip.2,
            clip.3,
        )
    }

    /// Bounding box on the screen of a rectangle inside the open
    /// transforms.
    fn on_screen(&self, raw: ClipBox) -> ClipBox {
        match self.transforms.last() {
            Some(t) => t.projection.clip_box(&rect_of(raw)),
            None => raw,
        }
    }

    /// `backend` drawing through the open transforms, if any.
    fn projected<'b>(&self, backend: &'b mut dyn SdiBackend) -> Option<Projected<'b>> {
        let open = self.transforms.last()?;
        let (dx, dy) = (self.compositor_dx, self.compositor_dy);
        let (w, h) = backend.viewport_size();
        let surface = rect_of((0, 0, w, h));
        let visible = match self.clip() {
            Some((x, y, w, h)) => intersect(&surface, &rect_of((x + dx, y + dy, w, h))),
            None => surface,
        };
        Some(Projected {
            inner: backend,
            projection: open.projection.shown_at(dx, dy),
            clip: open.clips.last().map(|c| rect_of(c.bounds)),
            visible,
        })
    }

    /// Push a clip, intersected with the parent clip (or the base clip)
    /// for tighter bounds.
    fn push_clip(&mut self, backend: &mut dyn SdiBackend, clip: Clip) -> Result<()> {
        let clip = match self.transforms.last_mut() {
            None => clip,
            Some(open) => {
                let own = open
                    .clips
                    .last()
                    .map_or(clip.clone(), |o| o.and(clip.clone()));
                let shown = |r: &ClipBox| open.projection.clip_box(&rect_of(*r));
                if open.projection.is_upright() {
                    let region = clip.region.as_ref().map(|r| r.iter().map(shown).collect());
                    let clip = Clip {
                        bounds: shown(&clip.bounds),
                        region,
                    };
                    open.clips.push(Clip {
                        region: None,
                        ..own
                    });
                    clip
                } else {
                    let coarse = own
                        .region
                        .as_ref()
                        .map(|r| region::coarse(r, TURNED_ROWS).into());
                    open.clips.push(Clip {
                        region: coarse,
                        ..own
                    });
                    Clip {
                        bounds: shown(&clip.bounds),
                        region: None,
                    }
                }
            },
        };
        let effective = match (self.clip_stack.last(), self.base_clip) {
            (Some(parent), _) => parent.and(clip),
            (None, Some(bounds)) => Clip {
                bounds,
                region: None,
            }
            .and(clip),
            (None, None) => clip,
        };
        let bounds = effective.bounds;
        self.clip_stack.push(effective);
        self.apply_clip(backend, bounds)
    }

    /// Pop a clip, restoring the parent clip, the base clip (browser
    /// window), or no clip.
    fn pop_clip(&mut self, backend: &mut dyn SdiBackend) -> Result<()> {
        self.clip_stack.pop();
        if let Some(open) = self.transforms.last_mut() {
            open.clips.pop();
        }
        match self.clip() {
            Some(clip) => self.apply_clip(backend, clip),
            None => backend.reset_clip_rect(),
        }
    }

    /// Open a compositing layer: an offscreen render target when
    /// `supports_rt` and the backend can allocate one, otherwise plain
    /// opacity stacking (blend mode dropped, filters degraded to the
    /// per-color approximation — the accepted degradation in
    /// `docs/archive/compositor-overhaul-plan.md` §3.4 step 4).
    fn push_compositing_layer(
        &mut self,
        backend: &mut dyn SdiBackend,
        supports_rt: bool,
        layer: PendingLayer<'a>,
    ) {
        // Only the part in view, and as far around it as a blur here or
        // further out moves pixels. (With opacity on a page's main column
        // the layer is as tall as that, at the square of the window's
        // scale.) A mask is as large as its layer.
        let (mut x, mut y, mut w, mut h) = (layer.x, layer.y, layer.w, layer.h);
        let masked = layer.mask.is_some() || self.layer_stack.iter().any(|l| l.mask.is_some());
        if let Some(clip) = self.clip().filter(|_| !masked) {
            let outer = self.layer_stack.iter().map(|l| l.filters);
            let reach: i32 = outer.chain([layer.filters]).map(blur_reach).sum();
            // (As far as one blur goes at most.)
            let reach = reach.min(MAX_BLUR_REACH);
            let around = (
                clip.0 - reach,
                clip.1 - reach,
                clip.2 + 2 * reach as u32,
                clip.3 + 2 * reach as u32,
            );
            (x, y, w, h) = intersect_clip((x, y, w, h), around);
        }
        // Express the layer in the currently bound surface (the
        // framebuffer, or an enclosing layer's target), clipped to the
        // part that can reach it.
        // (A surface has at least one pixel; one out of view shows nothing.)
        let opacity = if w == 0 || h == 0 { 0.0 } else { layer.opacity };
        let (dst_x, dst_w) = bound_layer_axis(x.saturating_add(self.compositor_dx), w.max(1));
        let (dst_y, dst_h) = bound_layer_axis(y.saturating_add(self.compositor_dy), h.max(1));
        let id = if supports_rt {
            match backend.create_render_target(dst_w, dst_h) {
                Ok(id) if backend.bind_render_target(id).is_ok() => Some(id),
                Ok(id) => {
                    let _ = backend.destroy_render_target(id);
                    None
                },
                Err(_) => None,
            }
        } else {
            None
        };
        let saved_compositor = (self.compositor_dx, self.compositor_dy);
        if id.is_some() {
            // Contents draw at target-local coordinates: the layer's
            // current screen origin becomes (0, 0). Each render target
            // has its own space, so this absolute reset is right for
            // nested layers too.
            self.compositor_dx = -(dst_x - saved_compositor.0);
            self.compositor_dy = -(dst_y - saved_compositor.1);
        } else {
            self.opacity_stack.push(opacity);
        }
        let pixels = u64::from(dst_w) * u64::from(dst_h);
        let mut per_pixel_filter = id.is_some() && backend.supports_render_target_readback();
        if per_pixel_filter && !layer.filters.is_empty() {
            per_pixel_filter = pixels <= self.filter_pixels;
            self.filter_pixels = self.filter_pixels.saturating_sub(pixels);
        }
        let (by_pixel, by_color): (&[_], &[_]) = if per_pixel_filter {
            (layer.filters, &[])
        } else {
            (&[], layer.filters)
        };
        self.filter_stack.push(by_color);
        self.layer_stack.push(ActiveLayer {
            id,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            opacity,
            blend: layer.blend,
            filters: by_pixel,
            mask: layer.mask,
            saved_compositor,
        });
    }

    /// Close the innermost compositing layer, compositing its target
    /// onto the parent surface. The target is destroyed even when
    /// unbinding or compositing fails.
    fn pop_compositing_layer(&mut self, backend: &mut dyn SdiBackend) -> Result<()> {
        let Some(layer) = self.layer_stack.pop() else {
            return Ok(());
        };
        self.filter_stack.pop();
        let Some(id) = layer.id else {
            self.opacity_stack.pop();
            return Ok(());
        };
        (self.compositor_dx, self.compositor_dy) = layer.saved_compositor;
        let unbound = backend.unbind_render_target();
        // A filter spreads the contents past the shape they were clipped
        // to.
        let shape = self.clip_stack.last().and_then(|c| c.region.clone());
        let shape = shape.filter(|_| !layer.filters.is_empty() && self.shaped_draws > 0);
        let composited = if unbound.is_ok() {
            let mut clip_to = |backend: &mut dyn SdiBackend, part| self.apply_clip(backend, part);
            let done = composite_layer(backend, id, &layer, shape.as_deref(), &mut clip_to);
            match self.clip().filter(|_| shape.is_some()) {
                Some(clip) => done.and(self.apply_clip(backend, clip)),
                None => done,
            }
        } else {
            Ok(())
        };
        let destroyed = backend.destroy_render_target(id);
        unbound.and(composited).and(destroyed)
    }

    /// Draw one drawable item at offset `(dx, dy)`, batching
    /// consecutive `FillRect`s and same-style `DrawText`s. Text is drawn
    /// in the colour `painted`, if there is one.
    fn draw(
        &mut self,
        backend: &mut dyn SdiBackend,
        item: &'a DisplayItem,
        dx: i32,
        dy: i32,
        painted: Option<Color>,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        #[cfg(not(feature = "web-fonts"))]
        let _ = fonts;
        let opacity = layer_opacity_product(&self.opacity_stack);
        match item {
            DisplayItem::FillRect {
                x, y, w, h, color, ..
            } => {
                flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
                self.rect_batch.push(BatchRect {
                    x: x + dx,
                    y: y + dy,
                    w: *w,
                    h: *h,
                    color: layer_color(*color, opacity, &self.filter_stack),
                });
                return Ok(());
            },
            DisplayItem::FillRegion { rects, color } => {
                flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
                let color = layer_color(*color, opacity, &self.filter_stack);
                let rects = rects.iter().map(|&(x, y, w, h)| BatchRect {
                    x: x + dx,
                    y: y + dy,
                    w,
                    h,
                    color,
                });
                self.rect_batch.extend(rects);
                return Ok(());
            },
            DisplayItem::Shadow {
                x,
                y,
                shadow,
                parts,
                ..
            } => {
                flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
                // (The clip is in screen space, as `dx` and `dy` are but for
                // the origin of an offscreen layer.)
                let by = (self.compositor_dx, self.compositor_dy);
                let seen = self
                    .clip()
                    .filter(|_| self.transforms.is_empty())
                    .map(|c| (c.0 + by.0, c.1 + by.1, c.2, c.3));
                let base = layer_color(shadow.color, opacity, &self.filter_stack);
                let batch = &mut self.rect_batch;
                for &(r, part) in parts.iter() {
                    let r = (
                        r.0.saturating_add(x + dx),
                        r.1.saturating_add(y + dy),
                        r.2,
                        r.3,
                    );
                    let (x, y, w, h) = seen.map_or(r, |seen| intersect_clip(seen, r));
                    let color = base.with_alpha((f32::from(base.a) * part).round() as u8);
                    if w > 0 && h > 0 && color.a > 0 {
                        batch.push(BatchRect { x, y, w, h, color });
                    }
                }
                return Ok(());
            },
            DisplayItem::DrawText {
                text,
                x,
                y,
                font_size,
                color,
                bold,
                italic,
                #[cfg(feature = "web-fonts")]
                web_font_id,
                ..
            } => {
                flush_rect_batch(backend, &mut self.rect_batch)?;
                let color = painted.unwrap_or(*color);
                let c = layer_color(color, opacity, &self.filter_stack);

                // Web font path: render glyphs via the font registry
                // when a renderer is attached, else bitmap fallback.
                #[cfg(feature = "web-fonts")]
                if let Some(font_id) = web_font_id {
                    flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
                    let (tx, ty, size) = (x + dx, y + dy, *font_size);
                    return match fonts {
                        Some(renderer) => renderer.render(backend, text, tx, ty, size, c, *font_id),
                        None => backend.draw_text_styled(text, tx, ty, size, c, *bold, *italic),
                    };
                }

                let key = (*font_size, *bold, *italic);
                if !self.text_batch.is_empty() && self.text_batch_key != key {
                    flush_text_batch(backend, &mut self.text_batch, self.text_batch_key)?;
                }
                self.text_batch_key = key;
                self.text_batch.push(BatchText {
                    text,
                    x: x + dx,
                    y: y + dy,
                    color: c,
                });
                return Ok(());
            },
            // Any other item breaks both batches.
            _ => self.flush(backend)?,
        }

        let color = |c: Color| layer_color(c, opacity, &self.filter_stack);
        match item {
            DisplayItem::FillRoundedRect {
                x,
                y,
                w,
                h,
                radius,
                color: c,
                ..
            } => backend.fill_rounded_rect(x + dx, y + dy, *w, *h, *radius, color(*c)),
            DisplayItem::Blit {
                texture,
                x,
                y,
                w,
                h,
                ..
            } => backend.blit(*texture, x + dx, y + dy, *w, *h),
            DisplayItem::BlitSub {
                texture,
                src_x,
                src_y,
                src_w,
                src_h,
                dst_x,
                dst_y,
                dst_w,
                dst_h,
            } => backend.blit_sub(
                *texture,
                *src_x,
                *src_y,
                *src_w,
                *src_h,
                dst_x + dx,
                dst_y + dy,
                *dst_w,
                *dst_h,
            ),
            DisplayItem::Gradient { x, y, w, h, style } => {
                let g = layer_gradient(style, opacity, &self.filter_stack);
                backend.fill_rect_gradient(x + dx, y + dy, *w, *h, &g)
            },
            DisplayItem::BorderEdge {
                x,
                y,
                w,
                h,
                color: c,
                style,
                horizontal,
            } => replay_border_edge(
                backend,
                x + dx,
                y + dy,
                *w,
                *h,
                color(*c),
                *style,
                *horizontal,
                self.transforms.is_empty(),
            ),
            DisplayItem::Svg { .. } | DisplayItem::Canvas { .. } => {
                replay_embedded(backend, item, dx, dy)
            },
            // Batched above, or state items handled by the walk.
            DisplayItem::FillRect { .. }
            | DisplayItem::FillRegion { .. }
            | DisplayItem::Shadow { .. }
            | DisplayItem::DrawText { .. }
            | DisplayItem::PaintedText { .. }
            | DisplayItem::Backdrop { .. }
            | DisplayItem::PushClip { .. }
            | DisplayItem::PushClipRegion { .. }
            | DisplayItem::PopClip
            | DisplayItem::PushLayer { .. }
            | DisplayItem::PopLayer
            | DisplayItem::PushCompositingLayer { .. }
            | DisplayItem::PopCompositingLayer
            | DisplayItem::PushUnclipped
            | DisplayItem::PushSticky { .. }
            | DisplayItem::PopSticky
            | DisplayItem::PushTransform { .. }
            | DisplayItem::PopTransform => Ok(()),
        }
    }
}

/// Composite an unbound layer target onto the parent surface.
///
/// With a filter or mask and a backend that can read the target back,
/// the pixels run through the CPU chain (filters, mask, opacity, then a
/// CPU blend against the destination for non-`Normal` blend modes) and
/// are re-uploaded; otherwise the backend composites the target itself.
/// `clip_to` applies a clip in screen space.
fn composite_layer(
    backend: &mut dyn SdiBackend,
    id: RenderTargetId,
    layer: &ActiveLayer<'_>,
    shape: Option<&[ClipBox]>,
    clip_to: &mut dyn FnMut(&mut dyn SdiBackend, ClipBox) -> Result<()>,
) -> Result<()> {
    // Once, or for each rectangle of the shape it is clipped to.
    let mut each = |backend: &mut dyn SdiBackend,
                    draw: &dyn Fn(&mut dyn SdiBackend) -> Result<()>| {
        let Some(shape) = shape else {
            return draw(backend);
        };
        for part in shape {
            clip_to(backend, *part)?;
            draw(backend)?;
        }
        Ok(())
    };
    let (x, y, w, h) = (layer.dst_x, layer.dst_y, layer.dst_w, layer.dst_h);
    let cpu_pass = (!layer.filters.is_empty() || layer.mask.is_some())
        && backend.supports_render_target_readback();
    if cpu_pass {
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        if backend.read_render_target(id, &mut buf).is_ok() {
            if !layer.filters.is_empty() {
                crate::paint::filter_chain::apply_filter_chain(&mut buf, w, h, layer.filters);
            }
            if let Some(mask) = layer.mask {
                apply_mask(&mut buf, w, h, mask);
            }
            // Pre-multiply opacity into alpha.
            if (layer.opacity - 1.0).abs() > f32::EPSILON {
                let f = layer.opacity.clamp(0.0, 1.0);
                for px in buf.as_chunks_mut::<4>().0.iter_mut() {
                    px[3] = ((px[3] as f32) * f).round() as u8;
                }
            }
            // Non-Normal blend: composite against the destination on
            // the CPU so the blend mode survives the filter/mask path
            // (falling back to a Normal blit if it can't be read).
            if !layer.blend.is_normal()
                && let Ok(mut dst) = backend.read_pixels(x, y, w, h)
            {
                crate::paint::filter_chain::cpu_blend_composite(&buf, &mut dst, w, h, layer.blend);
                buf = dst;
            }
            if let Ok(tex) = backend.load_texture(w, h, &buf) {
                let _ = each(backend, &|backend| backend.blit(tex, x, y, w, h));
                let _ = backend.destroy_texture(tex);
            }
            return Ok(());
        }
    }
    each(backend, &|backend| {
        backend.composite_render_target(id, x, y, w, h, layer.blend, layer.opacity)
    })
}

// ---------------------------------------------------------------------------
// Replay helpers
// ---------------------------------------------------------------------------

/// Replay an [`DisplayItem::Svg`] / [`DisplayItem::Canvas`] item, whose
/// content issues its own backend calls, with its top-left at
/// `(x + dx, y + dy)`.
///
/// The active clip already applies (it is backend state). Under a
/// translucent layer this is drawn into an offscreen target
/// ([`ReplayState::show_faded`]), or opaque where the backend has none
/// (the same degradation `PushCompositingLayer` accepts on PSP).
fn replay_embedded(
    backend: &mut dyn SdiBackend,
    item: &DisplayItem,
    dx: i32,
    dy: i32,
) -> Result<()> {
    match item {
        DisplayItem::Svg {
            element,
            x,
            y,
            width,
            height,
        } if *width > 0.0 && *height > 0.0 => {
            crate::svg::paint_svg(element, backend, x + dx, y + dy, *width, *height)
        },
        DisplayItem::Canvas { state, x, y, w, h } if *w > 0 && *h > 0 => {
            match state.try_borrow() {
                Ok(state) => crate::canvas::paint_canvas(&state, backend, x + dx, y + dy, *w, *h),
                // A JS callback holding the canvas mid-replay can't
                // happen on the UI thread; skip rather than panic.
                Err(_) => Ok(()),
            }
        },
        _ => Ok(()),
    }
}

/// Flush accumulated `FillRect` items as a single batched call.
///
/// When the batch contains multiple rects, they are submitted via
/// `SdiBatch::submit_rect_batch` so backends can optimize them into
/// a single draw call. Single-rect batches fall through to `fill_rect`
/// to avoid the overhead of a batch submission for a trivial case.
fn flush_rect_batch(backend: &mut dyn SdiBackend, batch: &mut Vec<BatchRect>) -> Result<()> {
    match batch.len() {
        0 => {},
        1 => {
            let r = batch[0];
            backend.fill_rect(r.x, r.y, r.w, r.h, r.color)?;
        },
        _ => {
            backend.submit_rect_batch(batch)?;
        },
    }
    batch.clear();
    Ok(())
}

/// Flush accumulated `DrawText` items as a single batched call.
///
/// When the batch contains multiple texts with the same font style, they
/// are submitted via `SdiBatch::submit_text_batch` so backends can
/// coalesce glyph atlas lookups. Single-text batches fall through to
/// `draw_text_styled` to avoid overhead.
fn flush_text_batch(
    backend: &mut dyn SdiBackend,
    batch: &mut Vec<BatchText<'_>>,
    key: (u16, bool, bool),
) -> Result<()> {
    match batch.len() {
        0 => {},
        1 => {
            let t = &batch[0];
            backend.draw_text_styled(t.text, t.x, t.y, key.0, t.color, key.1, key.2)?;
        },
        _ => {
            backend.submit_text_batch(batch, key.0, key.1, key.2)?;
        },
    }
    batch.clear();
    Ok(())
}

fn rect_of((x, y, w, h): ClipBox) -> Rect {
    Rect::new(x as f32, y as f32, w as f32, h as f32)
}

fn moved(rects: &Region, dx: i32, dy: i32) -> Region {
    if (dx, dy) == (0, 0) {
        return Region::clone(rects);
    }
    rects
        .iter()
        .map(|r| (r.0 + dx, r.1 + dy, r.2, r.3))
        .collect()
}

/// The box an item draws in, moved by `(dx, dy)`: a little too large for
/// text, whose size in the backend's font is not known.
fn reach(item: &DisplayItem, (dx, dy): (i32, i32)) -> Option<ClipBox> {
    let b = item.bounds()?;
    let (left, top) = (b.x.floor() as i32, b.y.floor() as i32);
    let right = (b.x + b.width).ceil() as i32;
    let bottom = (b.y + b.height).ceil() as i32;
    let (x, y) = (left.saturating_add(dx), top.saturating_add(dy));
    let size = |from: i32, to: i32| to.saturating_sub(from).max(0) as u32;
    let (w, h) = (size(left, right), size(top, bottom));
    Some(match item {
        DisplayItem::DrawText { .. } => {
            let pad = h / 2;
            (
                x - pad as i32,
                y - pad as i32,
                w + w / 4 + 2 * pad,
                h + 2 * pad,
            )
        },
        _ => (x, y, w, h),
    })
}

/// The texture, its size, the part of it to draw and the place, moved by
/// `(dx, dy)`, of an image item.
#[allow(clippy::type_complexity)]
fn image_of(
    item: &DisplayItem,
    dx: i32,
    dy: i32,
) -> Option<(TextureId, (u32, u32), Option<(u32, u32, u32, u32)>, Rect)> {
    match *item {
        DisplayItem::Blit {
            texture,
            x,
            y,
            w,
            h,
            texture_size,
        } => Some((texture, texture_size, None, rect_of((x + dx, y + dy, w, h)))),
        DisplayItem::BlitSub {
            texture,
            src_x,
            src_y,
            src_w,
            src_h,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
        } => Some((
            texture,
            (src_w, src_h),
            Some((src_x, src_y, src_w, src_h)),
            rect_of((dst_x + dx, dst_y + dy, dst_w, dst_h)),
        )),
        _ => None,
    }
}

/// Compute the intersection of two clip rectangles.
///
/// Returns the overlapping region. If the rectangles don't overlap,
/// returns a zero-size rect at the intersection point (the GPU will
/// clip everything, which is correct — nothing should be visible).
fn intersect_clip(a: (i32, i32, u32, u32), b: (i32, i32, u32, u32)) -> (i32, i32, u32, u32) {
    let x1 = a.0.max(b.0);
    let y1 = a.1.max(b.1);
    // (A `clip-path` can reach as far as the numbers do.)
    let x2 =
        a.0.saturating_add_unsigned(a.2)
            .min(b.0.saturating_add_unsigned(b.2));
    let y2 =
        a.1.saturating_add_unsigned(a.3)
            .min(b.1.saturating_add_unsigned(b.3));
    let w = x2.saturating_sub(x1).max(0) as u32;
    let h = y2.saturating_sub(y1).max(0) as u32;
    (x1, y1, w, h)
}

/// Compute the product of all opacities in the layer stack.
///
/// Returns `1.0` when the stack is empty (no layers active), meaning
/// colors are passed through unmodified.
fn layer_opacity_product(stack: &[f32]) -> f32 {
    if stack.is_empty() {
        return 1.0;
    }
    stack.iter().copied().fold(1.0f32, |acc, o| acc * o)
}

/// Apply the cumulative layer opacity to a color's alpha channel.
///
/// When `opacity` is `1.0` this is a no-op (the compiler can often
/// elide the multiplication entirely).
fn apply_layer_opacity(color: Color, opacity: f32) -> Color {
    if (opacity - 1.0).abs() < f32::EPSILON {
        return color;
    }
    let a = (color.a as f32 * opacity).round().clamp(0.0, 255.0) as u8;
    Color::rgba(color.r, color.g, color.b, a)
}

/// A recorded color as drawn inside the active layers: each layer's
/// per-color filter approximation (innermost first, as filters apply to
/// a layer's content before its ancestors'), then the layer opacity.
fn layer_color(color: Color, opacity: f32, filters: &[&[FilterFunction]]) -> Color {
    let mut c = color;
    for chain in filters.iter().rev() {
        if !chain.is_empty() {
            c = crate::paint::filters::apply_filters(c, chain);
        }
    }
    apply_layer_opacity(c, opacity)
}

/// [`layer_color`] applied to every stop of a gradient (the recorder
/// leaves layer opacity and filters to replay, like for flat fills).
fn layer_gradient(
    style: &GradientStyle,
    opacity: f32,
    filters: &[&[FilterFunction]],
) -> GradientStyle {
    let c = |color: Color| layer_color(color, opacity, filters);
    match *style {
        GradientStyle::Vertical { top, bottom } => GradientStyle::Vertical {
            top: c(top),
            bottom: c(bottom),
        },
        GradientStyle::Horizontal { left, right } => GradientStyle::Horizontal {
            left: c(left),
            right: c(right),
        },
        GradientStyle::FourCorner {
            top_left,
            top_right,
            bottom_left,
            bottom_right,
        } => GradientStyle::FourCorner {
            top_left: c(top_left),
            top_right: c(top_right),
            bottom_left: c(bottom_left),
            bottom_right: c(bottom_right),
        },
    }
}

/// Most dashes or dots drawn of a side in a transform.
const MAX_TURNED_DASHES: usize = 2000;

/// Replay a border edge using the correct style (solid, dashed, dotted, double).
#[allow(clippy::too_many_arguments)]
fn replay_border_edge(
    backend: &mut dyn SdiBackend,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: Color,
    style: BorderStyle,
    horizontal: bool,
    in_place: bool,
) -> Result<()> {
    // The dashes in view (only known without a transform, `in_place`), or
    // the first ones: those of a hostile height are millions.
    let (surface_w, surface_h) = backend.viewport_size();
    let in_view = |period: u32| {
        if !in_place {
            let length = if horizontal { w } else { h };
            return (0..length).step_by(period as usize).take(MAX_TURNED_DASHES);
        }
        let (start, length, limit) = if horizontal {
            (x, w, surface_w)
        } else {
            (y, h, surface_h)
        };
        let before = start.min(0).unsigned_abs();
        let end = i64::from(limit) - i64::from(start);
        let first = before / period * period;
        (first..length.min(end.clamp(0, i64::from(u32::MAX)) as u32))
            .step_by(period as usize)
            .take(usize::MAX)
    };
    match style {
        BorderStyle::Solid => {
            backend.fill_rect(x, y, w, h, color)?;
        },
        BorderStyle::Dashed => {
            let length = if horizontal { w } else { h };
            let thickness = if horizontal { h } else { w };
            let dash_len = thickness.saturating_mul(3).max(4);
            for pos in in_view(dash_len.saturating_mul(2)) {
                let seg = dash_len.min(length - pos);
                if horizontal {
                    backend.fill_rect(x + pos as i32, y, seg, thickness, color)?;
                } else {
                    backend.fill_rect(x, y + pos as i32, thickness, seg, color)?;
                }
            }
        },
        BorderStyle::Dotted => {
            let thickness = if horizontal { h } else { w };
            let dot_size = thickness.max(1);
            for pos in in_view(dot_size.saturating_mul(2)) {
                if horizontal {
                    backend.fill_rect(x + pos as i32, y, dot_size, thickness, color)?;
                } else {
                    backend.fill_rect(x, y + pos as i32, thickness, dot_size, color)?;
                }
            }
        },
        // (Too thin for two lines, it is one.)
        BorderStyle::Double if (if horizontal { h } else { w }) < 3 => {
            backend.fill_rect(x, y, w, h, color)?;
        },
        BorderStyle::Double => {
            let thickness = if horizontal { h } else { w };
            let line = (thickness / 3).max(1);
            let gap = thickness.saturating_sub(line * 2);
            if horizontal {
                backend.fill_rect(x, y, w, line, color)?;
                backend.fill_rect(x, y + (line + gap) as i32, w, line, color)?;
            } else {
                backend.fill_rect(x, y, line, h, color)?;
                backend.fill_rect(x + (line + gap) as i32, y, line, h, color)?;
            }
        },
        BorderStyle::Groove | BorderStyle::Ridge => {
            // 3D effect with two halves.
            let (outer, inner) = if style == BorderStyle::Groove {
                (darken_color(color), lighten_color(color))
            } else {
                (lighten_color(color), darken_color(color))
            };
            let thickness = if horizontal { h } else { w };
            let half = thickness / 2;
            let other = thickness - half;
            if horizontal {
                backend.fill_rect(x, y, w, half.max(1), outer)?;
                backend.fill_rect(x, y + half as i32, w, other.max(1), inner)?;
            } else {
                backend.fill_rect(x, y, half.max(1), h, outer)?;
                backend.fill_rect(x + half as i32, y, other.max(1), h, inner)?;
            }
        },
        // (Those of a box are recorded as solid sides; this is a rule.)
        BorderStyle::Inset => backend.fill_rect(x, y, w, h, darken_color(color))?,
        BorderStyle::Outset => backend.fill_rect(x, y, w, h, color)?,
        BorderStyle::None => {},
    }
    Ok(())
}

pub(crate) fn darken_color(c: Color) -> Color {
    Color::rgba(
        (c.r as f32 * 0.6) as u8,
        (c.g as f32 * 0.6) as u8,
        (c.b as f32 * 0.6) as u8,
        c.a,
    )
}

fn lighten_color(c: Color) -> Color {
    Color::rgba(
        (c.r as f32 + (255.0 - c.r as f32) * 0.4) as u8,
        (c.g as f32 + (255.0 - c.g as f32) * 0.4) as u8,
        (c.b as f32 + (255.0 - c.b as f32) * 0.4) as u8,
        c.a,
    )
}

#[cfg(test)]
mod tests {
    use oasis_types::backend::Color;

    use super::super::{DisplayItem, DisplayList};
    use super::intersect_clip;
    use crate::css::values::types::BlendMode as CssBlendMode;
    use crate::layout::box_model::Rect;
    use crate::test_utils::{DrawCall, MockBackend};

    fn layer_rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    fn push_cl(bounds: Rect, opacity: f32) -> DisplayItem {
        DisplayItem::PushCompositingLayer {
            bounds,
            opacity,
            blend: CssBlendMode::Multiply,
            filters: Vec::new(),
            mask: None,
        }
    }

    /// Regression: a layer's offscreen target was sized from its full
    /// bounds, so a 33-million-pixel box with `opacity` asked every
    /// backend for terabytes. Normal layers keep their exact rect.
    #[test]
    fn oversized_layer_axes_are_clipped_to_the_surface() {
        use super::{LAYER_PAD, LAYER_SURFACE_SPAN, MAX_LAYER_SIDE, bound_layer_axis};
        assert_eq!(bound_layer_axis(-500, 800), (-500, 800));
        assert_eq!(bound_layer_axis(10, MAX_LAYER_SIDE), (10, MAX_LAYER_SIDE));
        let (x, w) = bound_layer_axis(-33_554_432, 67_108_864);
        assert_eq!(x, -LAYER_PAD);
        assert_eq!(w, MAX_LAYER_SIDE);
        // Entirely past the surface: a 1-pixel placeholder.
        assert_eq!(
            bound_layer_axis(LAYER_SURFACE_SPAN * 4, 10_000),
            (LAYER_SURFACE_SPAN * 4, 1)
        );
    }

    #[test]
    fn intersect_clip_overlapping() {
        let result = intersect_clip((10, 10, 100, 100), (50, 50, 100, 100));
        assert_eq!(result, (50, 50, 60, 60));
    }

    #[test]
    fn intersect_clip_non_overlapping() {
        let result = intersect_clip((0, 0, 10, 10), (20, 20, 10, 10));
        assert_eq!(result, (20, 20, 0, 0));
    }

    #[test]
    fn intersect_clip_contained() {
        let result = intersect_clip((0, 0, 100, 100), (10, 10, 20, 20));
        assert_eq!(result, (10, 10, 20, 20));
    }

    #[test]
    fn replay_applies_layer_opacity_to_fill_rect() {
        let mut dl = DisplayList::new();
        dl.push(DisplayItem::PushLayer { opacity: 0.5 });
        dl.push(DisplayItem::FillRect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgba(255, 0, 0, 200),
        });
        dl.push(DisplayItem::PopLayer);

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        assert_eq!(backend.fill_rect_count(), 1);
        if let DrawCall::FillRect { color, .. } = &backend.calls[0] {
            assert_eq!(color.a, 100);
            assert_eq!(color.r, 255);
        } else {
            panic!("expected FillRect");
        }
    }

    #[test]
    fn replay_applies_nested_layer_opacity() {
        let mut dl = DisplayList::new();
        dl.push(DisplayItem::PushLayer { opacity: 0.5 });
        dl.push(DisplayItem::PushLayer { opacity: 0.5 });
        dl.push(DisplayItem::FillRect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgba(255, 0, 0, 200),
        });
        dl.push(DisplayItem::PopLayer);
        dl.push(DisplayItem::PopLayer);

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        assert_eq!(backend.fill_rect_count(), 1);
        if let DrawCall::FillRect { color, .. } = &backend.calls[0] {
            // 200 * 0.5 * 0.5 = 50
            assert_eq!(color.a, 50);
        } else {
            panic!("expected FillRect");
        }
    }

    #[test]
    fn replay_no_layer_passes_color_through() {
        let mut dl = DisplayList::new();
        dl.push(DisplayItem::FillRect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgba(255, 0, 0, 200),
        });

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        if let DrawCall::FillRect { color, .. } = &backend.calls[0] {
            assert_eq!(color.a, 200);
        } else {
            panic!("expected FillRect");
        }
    }

    #[test]
    fn replay_layer_opacity_applies_to_text() {
        let mut dl = DisplayList::new();
        dl.push(DisplayItem::PushLayer { opacity: 0.5 });
        dl.push(DisplayItem::DrawText {
            text: "hello".into(),
            x: 0,
            y: 0,
            font_size: 12,
            color: Color::rgba(0, 0, 0, 254),
            bold: false,
            italic: false,
            width: 0,
            #[cfg(feature = "web-fonts")]
            web_font_id: None,
        });
        dl.push(DisplayItem::PopLayer);

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        assert_eq!(backend.draw_text_count(), 1);
        if let DrawCall::DrawText { color, .. } = &backend.calls[0] {
            assert_eq!(color.a, 127);
        } else {
            panic!("expected DrawText");
        }
    }

    #[test]
    fn replay_batches_consecutive_fill_rects() {
        let mut dl = DisplayList::new();
        for i in 0..3 {
            dl.push(DisplayItem::FillRect {
                x: i * 10,
                y: 0,
                w: 10,
                h: 10,
                color: Color::rgb(255, 0, 0),
            });
        }

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        assert_eq!(backend.fill_rect_count(), 3);
    }

    #[test]
    fn replay_flushes_batch_on_non_rect_item() {
        let mut dl = DisplayList::new();
        dl.push(DisplayItem::FillRect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgb(255, 0, 0),
        });
        dl.push(DisplayItem::DrawText {
            text: "hi".into(),
            x: 0,
            y: 0,
            font_size: 12,
            color: Color::BLACK,
            bold: false,
            italic: false,
            width: 1,
            #[cfg(feature = "web-fonts")]
            web_font_id: None,
        });
        dl.push(DisplayItem::FillRect {
            x: 10,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgb(0, 255, 0),
        });

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();

        assert_eq!(backend.fill_rect_count(), 2);
        assert_eq!(backend.draw_text_count(), 1);
        assert!(matches!(&backend.calls[0], DrawCall::FillRect { .. }));
        assert!(matches!(&backend.calls[1], DrawCall::DrawText { .. }));
        assert!(matches!(&backend.calls[2], DrawCall::FillRect { .. }));
    }

    #[test]
    fn push_compositing_layer_replays_as_opacity_fallback() {
        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(0.0, 0.0, 100.0, 100.0), 0.5));
        dl.push(DisplayItem::FillRect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            color: Color::rgba(100, 100, 100, 200),
        });
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = MockBackend::new();
        dl.replay(&mut backend, 0, 0, None).unwrap();
        assert_eq!(backend.fill_rect_count(), 1);
        match &backend.calls[0] {
            DrawCall::FillRect { color, .. } => {
                assert_eq!(color.a, 100);
            },
            _ => panic!("expected FillRect"),
        }
    }

    #[test]
    fn compositing_layer_drives_render_target_commands() {
        // Against a backend that reports `supports_render_targets()`,
        // replay() must create+bind+draw+unbind+composite+destroy.
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(10.0, 20.0, 80.0, 60.0), 0.75));
        dl.push(DisplayItem::FillRect {
            x: 10,
            y: 20,
            w: 40,
            h: 30,
            color: Color::rgba(100, 150, 200, 255),
        });
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, 0, None).unwrap();

        let cmds = backend.commands();
        let create_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::CreateRenderTarget { .. }))
            .expect("create fired");
        let bind_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::BindRenderTarget { .. }))
            .expect("bind fired");
        let unbind_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::UnbindRenderTarget))
            .expect("unbind fired");
        let composite_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::CompositeRenderTarget { .. }))
            .expect("composite fired");
        let destroy_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::DestroyRenderTarget { .. }))
            .expect("destroy fired");
        assert!(create_idx < bind_idx);
        assert!(bind_idx < unbind_idx);
        assert!(unbind_idx < composite_idx);
        assert!(composite_idx < destroy_idx);

        let composite = &cmds[composite_idx];
        match composite {
            DrawCommand::CompositeRenderTarget {
                dst_x,
                dst_y,
                dst_w,
                dst_h,
                blend,
                opacity,
                ..
            } => {
                assert_eq!((*dst_x, *dst_y, *dst_w, *dst_h), (10, 20, 80, 60));
                assert_eq!(*blend, oasis_types::backend::BlendMode::Multiply);
                assert!((*opacity - 0.75).abs() < 1e-5);
            },
            _ => panic!("expected CompositeRenderTarget"),
        }

        let inner_fill = cmds[bind_idx + 1..unbind_idx]
            .iter()
            .any(|c| matches!(c, DrawCommand::FillRect { .. }));
        assert!(inner_fill, "inner fill recorded outside the layer");
    }

    #[test]
    fn compositing_layer_translates_contents_to_local_space() {
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(50.0, 100.0, 30.0, 20.0), 1.0));
        dl.push(DisplayItem::FillRect {
            x: 60,
            y: 110,
            w: 10,
            h: 10,
            color: Color::rgba(0, 0, 0, 255),
        });
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, 0, None).unwrap();

        let cmds = backend.commands();
        let bind_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::BindRenderTarget { .. }))
            .expect("bind");
        let unbind_idx = cmds
            .iter()
            .position(|c| matches!(c, DrawCommand::UnbindRenderTarget))
            .expect("unbind");
        let inner = cmds[bind_idx + 1..unbind_idx]
            .iter()
            .find_map(|c| match c {
                DrawCommand::FillRect { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .expect("inner fill");
        assert_eq!(inner, (10, 10, 10, 10), "local-space translation wrong");
    }

    /// Regression test for the nested compositing layer coordinate
    /// bug found in PR #114 review. Outer layer at (10, 20), inner
    /// layer at (50, 60), inner content at screen (55, 65). The
    /// inner content must land at inner-local (5, 5), and after the
    /// inner pop the outer content at screen (15, 25) must land at
    /// outer-local (5, 5) — not at compositor_dx +/- accumulated
    /// junk.
    #[test]
    fn nested_compositing_layers_use_per_layer_local_space() {
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(10.0, 20.0, 200.0, 200.0), 1.0));
        dl.push(DisplayItem::FillRect {
            x: 15,
            y: 25,
            w: 1,
            h: 1,
            color: Color::rgba(255, 0, 0, 255),
        });
        dl.push(push_cl(layer_rect(50.0, 60.0, 100.0, 100.0), 1.0));
        dl.push(DisplayItem::FillRect {
            x: 55,
            y: 65,
            w: 2,
            h: 2,
            color: Color::rgba(0, 255, 0, 255),
        });
        dl.push(DisplayItem::PopCompositingLayer);
        dl.push(DisplayItem::FillRect {
            x: 16,
            y: 26,
            w: 3,
            h: 3,
            color: Color::rgba(0, 0, 255, 255),
        });
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, 0, None).unwrap();
        let cmds = backend.commands();

        let mut fills = cmds.iter().filter_map(|c| match c {
            DrawCommand::FillRect { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
            _ => None,
        });
        assert_eq!(fills.next(), Some((5, 5, 1, 1)), "outer-before");
        assert_eq!(fills.next(), Some((5, 5, 2, 2)), "inner");
        assert_eq!(fills.next(), Some((6, 6, 3, 3)), "outer-after");

        // The inner layer composites into the outer target, so its
        // destination is in outer-local space: (50, 60) - (10, 20).
        let dsts: Vec<(i32, i32)> = cmds
            .iter()
            .filter_map(|c| match c {
                DrawCommand::CompositeRenderTarget { dst_x, dst_y, .. } => Some((*dst_x, *dst_y)),
                _ => None,
            })
            .collect();
        assert_eq!(dsts, vec![(40, 40), (10, 20)], "inner then outer composite");
    }

    /// Replaying a cached list with a scroll delta must move the layer
    /// with its contents: before the fix the target stayed at the
    /// recorded position while the contents shifted inside it, so a
    /// scrolled filter / blend / isolation layer drew clipped or empty.
    #[test]
    fn compositing_layer_follows_replay_scroll_delta() {
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(10.0, 120.0, 40.0, 40.0), 1.0));
        dl.push(DisplayItem::FillRect {
            x: 15,
            y: 125,
            w: 4,
            h: 4,
            color: Color::rgba(0, 0, 0, 255),
        });
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, -50, None).unwrap();
        let cmds = backend.commands();
        let inner = cmds.iter().find_map(|c| match c {
            DrawCommand::FillRect { x, y, .. } => Some((*x, *y)),
            _ => None,
        });
        assert_eq!(inner, Some((5, 5)), "contents stay at layer-local (5, 5)");
        let dst = cmds.iter().find_map(|c| match c {
            DrawCommand::CompositeRenderTarget { dst_x, dst_y, .. } => Some((*dst_x, *dst_y)),
            _ => None,
        });
        assert_eq!(
            dst,
            Some((10, 70)),
            "layer composited at its scrolled position"
        );
    }

    /// Regression: a clip pushed inside an offscreen layer was
    /// intersected, in layer-local coordinates, with the screen-space
    /// base clip, so an `overflow: hidden` child of a translucent box
    /// lost its top rows (here: everything above screen y = 30 mapped
    /// to layer-local y = 30). Clips now intersect in screen space and
    /// are translated into the bound target when applied.
    #[test]
    fn clip_inside_offscreen_layer_intersects_in_screen_space() {
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(100.0, 100.0, 100.0, 100.0), 0.5));
        dl.push(DisplayItem::PushClip {
            x: 110,
            y: 110,
            w: 50,
            h: 50,
        });
        dl.push(DisplayItem::FillRect {
            x: 110,
            y: 110,
            w: 50,
            h: 50,
            color: Color::rgba(0, 0, 0, 255),
        });
        dl.push(DisplayItem::PopClip);
        dl.push(DisplayItem::PopCompositingLayer);

        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, 0, Some((0, 30, 480, 242)))
            .unwrap();

        let cmds = backend.commands();
        let clip = cmds.iter().find_map(|c| match c {
            DrawCommand::SetClip { x, y, w, h } => Some((*x, *y, *w, *h)),
            _ => None,
        });
        assert_eq!(clip, Some((10, 10, 50, 50)), "clip in layer-local space");
    }

    /// A layer is as large as the part of it in view: an `opacity` on a
    /// whole article took a target of the article's height, 9 times that
    /// in a window drawn at 3x. A blur needs what is around that, too.
    #[test]
    fn layer_targets_cover_the_part_in_view() {
        use super::{ClipBox, FilterFunction};
        use oasis_test_backend::{DrawCommand, RecordingBackend};

        let target = |filters: Vec<FilterFunction>, clip: Option<ClipBox>| {
            let mut dl = DisplayList::new();
            if let Some((x, y, w, h)) = clip {
                dl.push(DisplayItem::PushClip { x, y, w, h });
            }
            dl.push(DisplayItem::PushCompositingLayer {
                bounds: layer_rect(10.0, -500.0, 300.0, 3000.0),
                opacity: 0.5,
                blend: CssBlendMode::Normal,
                filters,
                mask: None,
            });
            dl.push(DisplayItem::PopCompositingLayer);
            if clip.is_some() {
                dl.push(DisplayItem::PopClip);
            }
            let mut backend = RecordingBackend::new(480, 272);
            dl.replay(&mut backend, 0, 0, Some((0, 30, 480, 242)))
                .unwrap();
            let created = backend.commands().iter().find_map(|c| match c {
                DrawCommand::CreateRenderTarget { w, h, .. } => Some((*w, *h)),
                _ => None,
            });
            created.expect("created")
        };
        assert_eq!(target(Vec::new(), None), (300, 242));
        let inner = Some((20, 40, 50, 60));
        assert_eq!(target(Vec::new(), inner), (50, 60));
        let blur = vec![FilterFunction::Blur(4.0)];
        assert_eq!(target(blur, None), (300, 242 + 2 * 12));
        let gray = vec![FilterFunction::Grayscale(1.0)];
        assert_eq!(target(gray, None), (300, 242));
        // Out of view altogether.
        let out = Some((400, 40, 50, 60));
        assert_eq!(target(Vec::new(), out).0, 1);
    }

    /// Regression: a clip from the least `i32` (a huge `clip-path`) moved
    /// by the scroll offset wrapped around and hid the page.
    #[test]
    fn unbounded_clips_survive_scrolling() {
        use oasis_test_backend::{DrawCommand, RecordingBackend};

        let mut dl = DisplayList::new();
        dl.push(DisplayItem::PushClip {
            x: i32::MIN,
            y: i32::MIN,
            w: u32::MAX,
            h: u32::MAX,
        });
        dl.push(DisplayItem::PopClip);
        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, -5, -40, Some((0, 30, 480, 242)))
            .unwrap();
        assert!(matches!(
            backend.commands()[0],
            DrawCommand::SetClip {
                x: 0,
                y: 30,
                w: 480,
                h: 242
            }
        ));
    }

    /// Regression: a layer left open (an unbalanced list, or a backend
    /// error mid-walk) kept its offscreen target bound after replay, so
    /// everything drawn afterwards went into it.
    #[test]
    fn open_layers_are_closed_after_replay() {
        use oasis_test_backend::DrawCommand;
        use oasis_test_backend::RecordingBackend;

        let mut dl = DisplayList::new();
        dl.push(push_cl(layer_rect(0.0, 0.0, 50.0, 50.0), 0.5));
        dl.push(DisplayItem::FillRect {
            x: 1,
            y: 1,
            w: 5,
            h: 5,
            color: Color::rgba(0, 0, 0, 255),
        });
        let mut backend = RecordingBackend::new(480, 272);
        dl.replay(&mut backend, 0, 0, None).unwrap();
        let cmds = backend.commands();
        let count = |f: &dyn Fn(&DrawCommand) -> bool| cmds.iter().filter(|c| f(c)).count();
        assert_eq!(
            count(&|c| matches!(c, DrawCommand::BindRenderTarget { .. })),
            1
        );
        assert_eq!(count(&|c| matches!(c, DrawCommand::UnbindRenderTarget)), 1);
        assert_eq!(
            count(&|c| matches!(c, DrawCommand::DestroyRenderTarget { .. })),
            1
        );
    }
}
