//! Stacking-context and compositing-layer predicates used by the
//! paint pass.
//!
//! Pure predicates over [`LayoutBox`] / [`ComputedStyle`] that decide
//! which boxes start a new stacking context, which need a real
//! offscreen render target (vs. the cheap `PushLayer` opacity fast
//! path), and which are positioned at all. The recursive walker uses
//! these to drive paint ordering and layer promotion.

use crate::css::values::Position;
use crate::css::values::types::TransformStyle;
use crate::layout::box_model::{BoxType, LayoutBox};

/// Returns `true` if a layout box creates a new stacking context.
///
/// Per CSS 2.1, a stacking context is created by:
/// - Positioned elements (non-static) with an explicit z-index (not `auto`)
/// - Fixed and sticky elements
/// - Elements with a perspective, `preserve-3d` or a clip path
/// - Elements with opacity < 1.0
/// - Elements with CSS transforms
/// - Elements with CSS filters
/// - Elements with will-change: transform
///
/// Note: positioned elements with `z-index: auto` do NOT create a stacking
/// context -- they participate in the parent's stacking context at level 0.
pub(crate) fn creates_stacking_context(layout_box: &LayoutBox) -> bool {
    let style = &layout_box.style;

    // Positioned + explicit z-index (not auto).
    if style.position != Position::Static && !style.z_index_auto {
        return true;
    }

    if matches!(style.position, Position::Fixed | Position::Sticky) {
        return true;
    }

    // Opacity < 1.0 creates a stacking context.
    if style.opacity < 1.0 {
        return true;
    }

    // Non-empty transforms create a stacking context.
    // (They do not apply to inline boxes.)
    if !matches!(layout_box.box_type, BoxType::Inline)
        && (!style.transforms.is_empty()
            || style.perspective.is_some()
            || style.transform_style == TransformStyle::Preserve3d)
    {
        return true;
    }

    if style.clip_path.is_some() {
        return true;
    }

    // Filters create a stacking context.
    if !style.filters.is_empty() {
        return true;
    }

    // will-change: transform/opacity/filter creates a stacking context.
    if style.will_change_promotes_layer {
        return true;
    }

    // `isolation: isolate` forces a stacking context so descendant
    // `mix-blend-mode` is contained (CSS Compositing and Blending L1).
    if matches!(
        style.isolation,
        crate::css::values::types::Isolation::Isolate
    ) {
        return true;
    }

    // `mix-blend-mode` on a non-Normal value implies a stacking context
    // so the blend applies to the entire painted subtree.
    if !matches!(
        style.mix_blend_mode,
        crate::css::values::types::BlendMode::Normal
    ) {
        return true;
    }

    // Non-empty backdrop-filter chain implies a stacking context
    // (the backdrop is sampled at the layer's own boundary).
    if !style.backdrop_filters.is_empty() {
        return true;
    }

    // `mask-image: <image>` forces a stacking context so the mask can
    // be applied to the entire painted subtree in one destination-in
    // pass instead of per-box.
    if !matches!(style.mask_image, crate::css::values::BackgroundImage::None) {
        return true;
    }

    false
}

/// Whether this layout box needs a *real* compositing layer — i.e. an
/// offscreen render target — rather than just the cheap `PushLayer`
/// opacity fast path.
///
/// True when any of `mix-blend-mode`, `filter`, `isolation: isolate`, or
/// `will-change: transform/opacity/filter` is active. Plain
/// `opacity < 1.0` stays on the fast path, and `backdrop-filter` changes
/// only what is under the element.
pub(crate) fn creates_compositing_layer(layout_box: &LayoutBox) -> bool {
    let style = &layout_box.style;

    if !matches!(
        style.mix_blend_mode,
        crate::css::values::types::BlendMode::Normal
    ) {
        return true;
    }

    if !style.filters.is_empty() {
        return true;
    }

    if matches!(
        style.isolation,
        crate::css::values::types::Isolation::Isolate
    ) {
        return true;
    }

    if style.will_change_promotes_layer {
        return true;
    }

    // `mask-image` needs a real offscreen layer so we can apply a
    // destination-in pass to the full painted subtree. Without this
    // promotion, the mask would have nothing to bite into at
    // `PopCompositingLayer` time.
    if !matches!(style.mask_image, crate::css::values::BackgroundImage::None) {
        return true;
    }

    false
}

/// Whether the children of `parent` are flex or grid items, which
/// `z-index` applies to without being positioned.
pub(crate) fn sorts_items(parent: &LayoutBox) -> bool {
    matches!(parent.box_type, BoxType::Flex | BoxType::Grid)
}

/// Where a stacking context paints a box: by `z-index`, and in that by
/// step. Its content in normal flow comes before all those of level 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Level(pub i32, pub Step);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    Flow,
    /// Floats that [hang out](crate::layout::box_model::Layering::hangs)
    /// of their parent.
    Float,
    Positioned,
}

/// How the stacking context around `b` paints it: its level, and whether
/// it is a stacking context of its own. `None` when the parent paints it
/// with its other content. `item` says whether the parent
/// [`sorts_items`].
pub(crate) fn stack_level(b: &LayoutBox, item: bool) -> Option<(Level, bool)> {
    let style = &b.style;
    let positioned = style.position != Position::Static;
    if (positioned || item) && !style.z_index_auto {
        return Some((Level(style.z_index, Step::Positioned), true));
    }
    if creates_stacking_context(b) {
        return Some((Level(0, Step::Positioned), true));
    }
    if positioned {
        return Some((Level(0, Step::Positioned), false));
    }
    (b.layering.hangs && !item).then_some((Level(0, Step::Float), false))
}

/// Whether `b` is the containing block of the fixed and absolute boxes in
/// it although it is not positioned.
pub(crate) fn contains_fixed_boxes(b: &LayoutBox) -> bool {
    let style = &b.style;
    !matches!(b.box_type, BoxType::Inline)
        && (!style.transforms.is_empty()
            || style.perspective.is_some()
            || style.transform_style == TransformStyle::Preserve3d
            || !style.filters.is_empty()
            || !style.backdrop_filters.is_empty()
            || style.will_change_promotes_layer)
}
