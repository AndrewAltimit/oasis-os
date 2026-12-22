//! Display list recording: walks the layout tree and emits [`DisplayItem`]s.
//!
//! This is the only painter: it never calls backend draw methods. The
//! recorded [`DisplayList`] is cached by the widget and replayed (see
//! `display_list/replay.rs`), or recorded and replayed in one go by
//! [`super::paint`].

use std::collections::HashMap;

use crate::css::values::types::{BackfaceVisibility, TransformStyle};
use crate::css::values::{
    BorderStyle, Float, Overflow, Position, TextDecorationStyle, TextOverflow, Visibility,
    WhiteSpace,
};
use crate::html::dom::NodeId;
use crate::layout::box_model::{BoxType, LayoutBox, Rect};
use crate::transform::Matrix3d;
use oasis_types::backend::Color;

use crate::layout::sticky::{ScrollView, StickyFrame};

use super::display_list::{DisplayItem, DisplayList};
use super::intersect_rects;
use super::projected::Projection;
use super::{LinkRegion, PaintViewport};

mod controls;
mod decorations;
#[cfg(test)]
mod form_tests;
mod replaced;
mod text;

// The component recorders see each other (and this module's private
// context types) through these.
#[allow(unused_imports)]
use {controls::*, decorations::*, replaced::*, text::*};

// -------------------------------------------------------------------
// Internal recording context
// -------------------------------------------------------------------

/// Mutable state threaded through the recursive recording walk.
struct RecordContext<'a> {
    /// Accumulated link regions.
    links: Vec<LinkRegion>,
    /// When recording inside an `<a>` element, holds `(href, node_id)`.
    current_link: Option<(String, NodeId)>,
    /// Vertical scroll offset (includes nested container offsets).
    scroll_y: f32,
    /// Horizontal scroll offset (includes nested container offsets).
    scroll_x: f32,
    /// Viewport height for offscreen culling (includes buffer zone).
    viewport_height: f32,
    /// Viewport width for offscreen culling.
    viewport_width: f32,
    /// Screen position of the viewport.
    viewport_pos: (i32, i32),
    /// Page scroll, visible viewport size and per-element scroll offsets
    /// of nested scroll containers.
    view: ScrollView<'a>,
    /// Containing block and scrollport of the current box, for sticky
    /// positioning. `None` at the root.
    sticky_frame: Option<StickyFrame>,
    /// Index of the innermost open sticky group.
    sticky: Option<usize>,
    /// Active clipping rectangle from ancestor `overflow: hidden` boxes.
    clip_rect: Option<Rect>,
    /// When true, text overflowing the clip rect gets "..." appended.
    text_overflow_ellipsis: bool,
    /// DOM node id with keyboard focus, used to draw a caret in
    /// focused `<input>` / `<textarea>` form controls.
    focused_node: Option<NodeId>,
    /// `@counter-style` rules for custom list markers.
    counter_styles: Vec<crate::css::parser::CounterStyleRule>,
    /// The open transforms: from the coordinates items are recorded in
    /// to the screen. `None` while the two are the same.
    projection: Option<Projection>,
    /// Inherited perspective frame from a `perspective:` ancestor.
    /// Children of an element with `perspective: d` see their
    /// transforms projected through `Persp(d)` centred at the
    /// parent's `perspective-origin`.
    perspective_context: Option<PerspectiveContext>,
    /// Matrix of a `transform-style: preserve-3d` parent, relative to
    /// the innermost open transform. Its children are drawn through it
    /// one by one instead of flattened into its plane.
    preserved_3d: Option<Matrix3d>,
    /// The canvas has the background of the root box, which paints none.
    root_background_moved: bool,
}

/// A perspective frustum inherited from a `perspective:` parent.
///
/// `vanishing_x`/`vanishing_y` are the absolute screen-space
/// coordinates of the perspective vanishing point (the ancestor's
/// content box offset by `perspective-origin`).
#[derive(Debug, Clone, Copy)]
struct PerspectiveContext {
    distance: f32,
    vanishing_x: f32,
    vanishing_y: f32,
}

// -------------------------------------------------------------------
// Public entry point
// -------------------------------------------------------------------

/// Record a layout tree into `display_list` (cleared first) and return
/// the link hit regions.
///
/// `nested_scroll_offsets` maps scroll-container node ids
/// (`overflow: auto/scroll`) to their `(scroll_x, scroll_y)`.
pub fn record(
    layout: &LayoutBox,
    viewport: PaintViewport,
    link_map: &HashMap<NodeId, String>,
    display_list: &mut DisplayList,
    nested_scroll_offsets: &HashMap<NodeId, (f32, f32)>,
) -> Vec<LinkRegion> {
    display_list.clear();
    let scroll = (viewport.scroll_x, viewport.scroll_y);
    display_list.set_recording_scroll(scroll);

    let mut ctx = RecordContext {
        links: Vec::new(),
        current_link: None,
        scroll_y: viewport.scroll_y,
        scroll_x: viewport.scroll_x,
        viewport_height: viewport.height,
        viewport_width: viewport.width,
        viewport_pos: (viewport.x, viewport.y),
        view: ScrollView {
            scroll,
            // (The buffer zone recorded past it is not visible.)
            size: (viewport.width, viewport.visible_height),
            nested: nested_scroll_offsets,
        },
        sticky_frame: None,
        sticky: None,
        clip_rect: None,
        text_overflow_ellipsis: false,
        focused_node: viewport.focused_node,
        counter_styles: viewport.counter_styles.clone(),
        projection: None,
        perspective_context: None,
        preserved_3d: None,
        root_background_moved: false,
    };

    // The buffer zone reaches above the viewport as well as below it. (The
    // page does not scroll sideways.)
    let buffer = (viewport.height - viewport.visible_height).max(0.0);
    let area = (
        viewport.x,
        viewport.y - buffer as i32,
        viewport.width.max(0.0) as u32,
        (viewport.height + buffer).max(0.0) as u32,
    );
    ctx.root_background_moved =
        record_canvas_background(layout, display_list, (viewport.x, viewport.y), area, &ctx);

    record_box(
        layout,
        display_list,
        viewport.x,
        viewport.y,
        &mut ctx,
        link_map,
    );

    ctx.links
}

// -------------------------------------------------------------------
// Recursive box recorder
// -------------------------------------------------------------------

/// Which kind of compositing layer a `record_box` call opened for
/// the current box, so the matching pop can close it.
#[derive(Copy, Clone, Debug)]
enum LayerKind {
    /// Fast path: `PushLayer { opacity }`. Opacity only.
    Opacity,
    /// Slow path: `PushCompositingLayer { .. }`. Needs a real
    /// offscreen render target to paint correctly; backends without
    /// that capability fall back to the opacity fast path during
    /// replay.
    Compositing,
}

fn record_box(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext,
    link_map: &HashMap<NodeId, String>,
) {
    // A sticky group moves its contents by the shift at the recording
    // scroll; replay corrects it for a scroll delta without re-recording.
    let prev_sticky = ctx.sticky;
    let mut sticky_shift = (0, 0);
    let frame = ctx.sticky_frame;
    let is_sticky = layout_box.style.position == Position::Sticky && frame.is_some();
    if is_sticky && let Some(frame) = &frame {
        let index = dl.push_sticky(frame.sticky_box(layout_box, prev_sticky));
        let shift_of = |i| dl.sticky_shift(i, ctx.view.scroll);
        let (own, outer) = (shift_of(index), prev_sticky.map_or((0, 0), shift_of));
        sticky_shift = (own.0 - outer.0, own.1 - outer.1);
        ctx.sticky = Some(index);
    }
    let offset_x = offset_x + sticky_shift.0;
    let offset_y = offset_y + sticky_shift.1;

    // Every way out has to close the sticky group.
    let close_sticky = |dl: &mut DisplayList, ctx: &mut RecordContext| {
        if is_sticky {
            dl.push(DisplayItem::PopSticky);
        }
        ctx.sticky = prev_sticky;
    };

    // The element's transform. A plain move is an offset; any other opens
    // a group whose items replay projects.
    let keeps_3d = keeps_3d(layout_box);
    let matrix = transform_matrix(layout_box, keeps_3d, ctx, offset_x, offset_y);
    let own = matrix.as_ref().map(Projection::new);
    let shift = own.filter(|_| !keeps_3d).and_then(|p| p.as_translation());
    let (offset_x, offset_y) = match shift {
        Some((x, y)) => (offset_x + x.round() as i32, offset_y + y.round() as i32),
        None => (offset_x, offset_y),
    };
    let own = own.filter(|_| shift.is_none());
    let content = &layout_box.dimensions.content;
    let shown = Rect::new(
        content.x - ctx.scroll_x + offset_x as f32,
        content.y - ctx.scroll_y + offset_y as f32,
        content.width,
        content.height,
    );
    if let Some(own) = &own {
        let hidden = layout_box.style.backface_visibility == BackfaceVisibility::Hidden;
        // Turned away, seen edge-on or scaled to nothing.
        if (hidden && own.shows_back(&shown)) || own.inverse().is_none() {
            close_sticky(dl, ctx);
            return;
        }
    }
    // From this box's items to the screen.
    let projection = match (&ctx.projection, &own) {
        (Some(outer), Some(own)) => Some(outer.after(own)),
        (outer, own) => outer.or(*own),
    };

    // Culling in viewport coordinates, with all the shifts and transforms
    // the box and its ancestors have.
    let margin = layout_box.dimensions.margin_box();
    let extent = Rect::new(shown.x, shown.y, margin.width, margin.height);
    let on_screen = match &projection {
        Some(p) => p.bounds(&extent),
        None => Some(extent),
    };
    // A box that doesn't clip may have descendants overflowing into the
    // viewport even when its own box is off-screen (e.g. a `height: 100%`
    // body holding the whole page), so only cull it when it can't.
    // (The buffer zone is above the visible area as well as below it: the
    // list is also replayed scrolled up.)
    let buffer = (ctx.viewport_height - ctx.view.size.1).max(0.0);
    let offscreen = on_screen.is_none_or(|r| {
        let (x, y) = (
            r.x - ctx.viewport_pos.0 as f32,
            r.y - ctx.viewport_pos.1 as f32,
        );
        y + r.height < -buffer
            || y > ctx.viewport_height
            || x + r.width < 0.0
            || x > ctx.viewport_width
    });
    if offscreen && (layout_box.clips_overflow() || layout_box.children.is_empty()) {
        close_sticky(dl, ctx);
        return;
    }

    // An off-screen box that survived culling is only visited for its
    // overflowing descendants; it paints nothing of its own.
    let is_visible = layout_box.style.visibility == Visibility::Visible && !offscreen;

    // Track link entry.
    let entered_link = if let Some(node_id) = layout_box.node {
        if let Some(href) = link_map.get(&node_id) {
            ctx.current_link = Some((href.clone(), node_id));
            true
        } else {
            false
        }
    } else {
        false
    };

    let prev_projection = ctx.projection;
    let prev_group_clip = ctx.clip_rect;
    if let Some(projection_of_box) = own {
        dl.push(DisplayItem::PushTransform {
            projection: projection_of_box,
        });
        ctx.projection = projection;
        // (Replay keeps the clips outside the group applied to it.)
        ctx.clip_rect = None;
    }

    // `ctx.clip_rect` is in the coordinates items are recorded in (layout
    // minus scroll plus the box offset) so clips from different nested
    // scroll containers intersect, and cull children, in one coordinate
    // space.
    let (scroll_x, scroll_y) = (ctx.scroll_x, ctx.scroll_y);
    let to_screen = |r: Rect| Rect {
        x: r.x - scroll_x + offset_x as f32,
        y: r.y - scroll_y + offset_y as f32,
        ..r
    };
    // CSS `clip-path` clips the box's own decorations too: intersect with
    // the resolved shape's bounding rect. True shape clipping
    // (circle/ellipse edges) needs stencil support the backend trait does
    // not expose, so the element is clipped to the shape's bounding box.
    let path_clip = layout_box.style.clip_path.as_ref().and_then(|shape| {
        super::resolve_clip_path_rect(shape, &layout_box.dimensions.border_box())
    });
    let path_clipped = path_clip.is_some_and(|shape| push_clip(dl, ctx, to_screen(shape)));

    let layer_kind = push_layer(layout_box, dl, ctx, offset_x, offset_y);
    let needs_layer = layer_kind.is_some();

    // When opacity is handled by PushLayer, recording should use 1.0
    // to avoid applying opacity twice (once during recording, once during replay).
    let effective_opacity = if needs_layer {
        1.0
    } else {
        layout_box.style.opacity
    };

    if is_visible {
        // 0. Box shadow.
        record_box_shadow(layout_box, dl, offset_x, offset_y, ctx, effective_opacity);

        // 1. Background.
        // (Only the root box has no sticky frame.)
        if frame.is_some() || !ctx.root_background_moved {
            record_background(layout_box, dl, offset_x, offset_y, ctx, effective_opacity);
        }

        // 2. Borders.
        record_borders(layout_box, dl, offset_x, offset_y, ctx);

        // 2b. Outline.
        record_outline(layout_box, dl, offset_x, offset_y, ctx);
    }

    // The children of a `preserve-3d` box are not in its plane.
    if keeps_3d {
        dl.push(DisplayItem::PopTransform);
        ctx.projection = prev_projection;
        ctx.clip_rect = prev_group_clip;
    }

    // Overflow clipping.
    let prev_ellipsis = ctx.text_overflow_ellipsis;
    let prev_scroll_x = ctx.scroll_x;
    let prev_scroll_y = ctx.scroll_y;
    let has_overflow_clip = matches!(
        layout_box.style.overflow,
        Overflow::Hidden | Overflow::Scroll | Overflow::Auto
    );
    let mut overflow_clipped = false;
    if has_overflow_clip {
        overflow_clipped = push_clip(dl, ctx, to_screen(layout_box.dimensions.content));
        // text-overflow: ellipsis only activates when white-space
        // prevents wrapping (nowrap / pre), so multi-line content is
        // never ellipsized.
        ctx.text_overflow_ellipsis = layout_box.style.text_overflow == TextOverflow::Ellipsis
            && matches!(
                layout_box.style.white_space,
                WhiteSpace::NoWrap | WhiteSpace::Pre
            );
    }
    // Apply the nested scroll offset for this container AFTER pushing
    // the clip so the clip boundary uses the parent's scroll offset,
    // not this container's own scroll.
    let nested_scroll = ctx.view.offset_of(layout_box);
    ctx.scroll_x += nested_scroll.0;
    ctx.scroll_y += nested_scroll.1;
    ctx.sticky_frame = Some(match &frame {
        Some(frame) => frame.enter(layout_box, &ctx.view),
        None => StickyFrame::new(layout_box, &ctx.view),
    });

    // A `perspective:` element establishes a frustum for its children,
    // centred at its `perspective-origin` (resolved against the border
    // box, the transform reference box) in screen space.
    // It reaches no further than them.
    let prev_perspective_context = ctx.perspective_context;
    if layout_box.node.is_some() {
        ctx.perspective_context = None;
    }
    if let Some(d) = layout_box.style.perspective
        && d > 0.0
    {
        let border = layout_box.dimensions.border_box();
        let (po_x, po_y) = super::resolve_perspective_origin(
            layout_box.style.perspective_origin.as_ref(),
            &border,
        );
        ctx.perspective_context = Some(PerspectiveContext {
            distance: d,
            vanishing_x: border.x - ctx.scroll_x + offset_x as f32 + po_x,
            vanishing_y: border.y - ctx.scroll_y + offset_y as f32 + po_y,
        });
    }

    let preserve3d_parent = matrix.filter(|_| keeps_3d);
    let prev_preserved_3d = ctx.preserved_3d;
    ctx.preserved_3d = preserve3d_parent;

    // Children / inline / replaced / markers.
    match &layout_box.box_type {
        BoxType::Block
        | BoxType::Flex
        | BoxType::Grid
        | BoxType::Anonymous
        | BoxType::TableWrapper
        | BoxType::TableRow
        | BoxType::TableCell
        | BoxType::InlineBlock => {
            record_block_children(
                layout_box,
                preserve3d_parent,
                dl,
                offset_x,
                offset_y,
                ctx,
                link_map,
            );
        },
        BoxType::Inline => {
            if is_visible {
                record_inline_content(layout_box, dl, offset_x, offset_y, ctx, link_map);
            }
        },
        BoxType::ListItem { marker } => {
            if is_visible {
                record_list_marker(marker, layout_box, dl, offset_x, offset_y, ctx);
            }
            for child in &layout_box.children {
                record_box(child, dl, offset_x, offset_y, ctx, link_map);
            }
        },
        BoxType::Replaced(replaced) => {
            if is_visible {
                record_replaced(replaced, layout_box, dl, offset_x, offset_y, ctx);
            }
        },
    }

    if overflow_clipped {
        dl.push(DisplayItem::PopClip);
    }
    match layer_kind {
        Some(LayerKind::Compositing) => dl.push(DisplayItem::PopCompositingLayer),
        Some(LayerKind::Opacity) => dl.push(DisplayItem::PopLayer),
        None => {},
    }
    if path_clipped {
        dl.push(DisplayItem::PopClip);
    }
    ctx.clip_rect = prev_group_clip;
    ctx.text_overflow_ellipsis = prev_ellipsis;
    ctx.scroll_x = prev_scroll_x;
    ctx.scroll_y = prev_scroll_y;
    ctx.sticky_frame = frame;

    if own.is_some() && !keeps_3d {
        dl.push(DisplayItem::PopTransform);
    }

    // Close the sticky group (outermost, pushed before opacity).
    if is_sticky {
        dl.push(DisplayItem::PopSticky);
    }

    // Record link hit region.
    if let Some((ref href, link_node)) = ctx.current_link {
        if !offscreen && (layout_box.node == Some(link_node) || has_text_content(layout_box)) {
            let border = layout_box.dimensions.border_box();
            let rect = Rect {
                x: border.x - ctx.scroll_x + offset_x as f32,
                y: border.y - ctx.scroll_y + offset_y as f32,
                width: border.width,
                height: border.height,
            };
            let rect = match &projection {
                Some(p) => p.bounds(&rect).unwrap_or_default(),
                None => rect,
            };
            ctx.links.push(LinkRegion {
                rect,
                href: href.clone(),
                node: link_node,
                sticky: ctx.sticky,
            });
        }
    }
    ctx.sticky = prev_sticky;

    // Restore the transform context.
    ctx.projection = prev_projection;
    ctx.perspective_context = prev_perspective_context;
    ctx.preserved_3d = prev_preserved_3d;

    // Reset link tracking.
    if entered_link {
        if let Some(node_id) = layout_box.node {
            if ctx
                .current_link
                .as_ref()
                .is_some_and(|(_, n)| *n == node_id)
            {
                ctx.current_link = None;
            }
        }
    }
}

/// Clip what is recorded next to `clip` as well. Returns whether that
/// changed anything, and a `PopClip` is due.
fn push_clip(dl: &mut DisplayList, ctx: &mut RecordContext, clip: Rect) -> bool {
    let clip = match ctx.clip_rect {
        Some(outer) => intersect_rects(outer, clip),
        None => clip,
    };
    if ctx.clip_rect == Some(clip) {
        return false;
    }
    ctx.clip_rect = Some(clip);
    dl.push(DisplayItem::PushClip {
        x: clip.x.floor() as i32,
        y: clip.y.floor() as i32,
        w: clip.width.max(0.0) as u32,
        h: clip.height.max(0.0) as u32,
    });
    true
}

/// Whether `transform-style: preserve-3d` is in effect: the children keep
/// their own depth. Boxes that clip or need a layer are flat whatever
/// they ask for (CSS Transforms 2, section 4.1), and here so are boxes of
/// text.
fn keeps_3d(b: &LayoutBox) -> bool {
    b.style.transform_style == TransformStyle::Preserve3d
        && matches!(
            b.box_type,
            BoxType::Block | BoxType::Flex | BoxType::Grid | BoxType::InlineBlock
        )
        && !b.clips_overflow()
        && b.style.clip_path.is_none()
        && b.style.opacity >= 1.0
        && !super::creates_compositing_layer(b)
        && !b.holds_inline_content()
}

/// The matrix that shows `b`, whose offset is `(offset_x, offset_y)`,
/// relative to the innermost open transform. `None` when it is shown as
/// it is laid out.
fn transform_matrix(
    b: &LayoutBox,
    keeps_3d: bool,
    ctx: &RecordContext,
    offset_x: i32,
    offset_y: i32,
) -> Option<Matrix3d> {
    let border = b.dimensions.border_box();
    let shown = Rect::new(
        border.x - ctx.scroll_x + offset_x as f32,
        border.y - ctx.scroll_y + offset_y as f32,
        border.width,
        border.height,
    );
    let own = super::element_matrix(b, &shown);
    if let Some(parent) = &ctx.preserved_3d {
        // (The parent's matrix has the perspective in it.)
        return Some(own.map_or(*parent, |own| parent.multiply(&own)));
    }
    if own.is_none() && !keeps_3d {
        return None;
    }
    let own = own.unwrap_or_else(Matrix3d::identity);
    Some(match &ctx.perspective_context {
        Some(p) => Matrix3d::translate(p.vanishing_x, p.vanishing_y, 0.0)
            .multiply(&Matrix3d::perspective(p.distance))
            .multiply(&Matrix3d::translate(-p.vanishing_x, -p.vanishing_y, 0.0))
            .multiply(&own),
        None => own,
    })
}

/// Open the compositing layer (if any) `layout_box` needs and return
/// its kind, so the caller can close it after the subtree:
///
/// * Slow path (`PushCompositingLayer`) — required for
///   `mix-blend-mode`, `backdrop-filter`, box-level `filter`, masks,
///   `isolation: isolate`, or `will-change: transform/opacity/filter`.
///   Backends without `SdiRenderTarget` support fall back to plain
///   opacity stacking at replay.
/// * Fast path (`PushLayer`) — the opacity-only common case. No
///   offscreen surface needed.
fn push_layer(
    layout_box: &LayoutBox,
    dl: &mut DisplayList,
    ctx: &RecordContext,
    offset_x: i32,
    offset_y: i32,
) -> Option<LayerKind> {
    let style = &layout_box.style;
    if !super::creates_compositing_layer(layout_box) {
        if style.opacity < 1.0 {
            dl.push(DisplayItem::PushLayer {
                opacity: style.opacity,
            });
            return Some(LayerKind::Opacity);
        }
        return None;
    }
    // The margin box covers box shadow, borders and contents; it is
    // in screen space like every other item.
    let mb = layout_box.dimensions.margin_box();
    let bounds = Rect {
        x: mb.x - ctx.scroll_x + offset_x as f32,
        y: mb.y - ctx.scroll_y + offset_y as f32,
        width: mb.width,
        height: mb.height,
    };
    let mask = match &style.mask_image {
        crate::css::values::BackgroundImage::None => None,
        image => Some(crate::paint::display_list::MaskParams {
            image: image.clone(),
            mode: style.mask_mode,
            composite: style.mask_composite,
            // URL masks carry the decoded image bytes so replay can
            // sample without a GPU round-trip; gradient masks have none.
            texture: if matches!(image, crate::css::values::BackgroundImage::Url(_)) {
                layout_box.mask_image_data.clone()
            } else {
                None
            },
            size: style.mask_size,
            position: style.mask_position,
            repeat: style.mask_repeat,
        }),
    };
    dl.push(DisplayItem::PushCompositingLayer {
        bounds,
        opacity: style.opacity,
        blend: style.mix_blend_mode,
        filters: style.filters.clone(),
        mask,
    });
    Some(LayerKind::Compositing)
}

/// Record the children of a block-level container in CSS 2.1 painting
/// order (appendix E), after the box's own background and borders:
///
/// 1. stacking-context children with negative z-index (ascending),
/// 2. in-flow, non-positioned children in tree order,
/// 3. floats in tree order (over the backgrounds and borders of the
///    in-flow blocks whose text wraps around them),
/// 4. positioned children with `z-index: auto` in tree order,
/// 5. stacking-context children with z-index >= 0 (ascending).
///
/// A sticky cell counts as a positioned child of the table, not of its
/// row: it sticks over the rows that scroll past.
///
/// Inside a `preserve-3d` context (`preserve3d_parent`) the children
/// without an explicit z-index are instead Z-sorted back to front.
/// Children entirely outside the active clip are skipped.
fn record_block_children(
    layout_box: &LayoutBox,
    preserve3d_parent: Option<Matrix3d>,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext,
    link_map: &HashMap<NodeId, String>,
) {
    let mut normal_children: Vec<&LayoutBox> = Vec::new();
    let mut floats: Vec<&LayoutBox> = Vec::new();
    let mut positioned_auto: Vec<&LayoutBox> = Vec::new();
    let mut stacking_neg: Vec<(i32, usize, &LayoutBox)> = Vec::new();
    let mut stacking_pos: Vec<(i32, usize, &LayoutBox)> = Vec::new();

    let is_row = matches!(layout_box.box_type, BoxType::TableRow);
    for (idx, child) in layout_box.children.iter().enumerate() {
        if is_row && child.style.position == Position::Sticky {
            // The table paints it, above the rows it sticks over.
            continue;
        }
        // Children with an explicit z-index opt out of the 3D context
        // (CSS Transforms 2 §6.1) and keep the CSS 2.1 stacking tiers.
        let stacking = super::creates_stacking_context(child);
        let in_3d_sort = preserve3d_parent.is_some() && (child.style.z_index_auto || !stacking);
        if in_3d_sort {
            normal_children.push(child);
        } else if stacking {
            if child.style.z_index < 0 {
                stacking_neg.push((child.style.z_index, idx, child));
            } else {
                stacking_pos.push((child.style.z_index, idx, child));
            }
        } else if super::is_positioned(child) {
            positioned_auto.push(child);
        } else if child.style.float != Float::None {
            floats.push(child);
        } else {
            normal_children.push(child);
        }
    }

    // Back-to-front Z sort of the 3D context's children (stable, so
    // ties keep DOM order).
    if let Some(m_parent) = preserve3d_parent
        && normal_children.len() > 1
    {
        let mut z_keys: Vec<(f32, &LayoutBox)> = normal_children
            .iter()
            .map(|c| {
                (
                    preserve3d_child_z(c, &m_parent, ctx, offset_x, offset_y),
                    *c,
                )
            })
            .collect();
        z_keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        normal_children = z_keys.into_iter().map(|(_, c)| c).collect();
    }
    stacking_neg.sort_by_key(|&(z, idx, _)| (z, idx));
    stacking_pos.sort_by_key(|&(z, idx, _)| (z, idx));

    let sticky_cells = layout_box
        .children
        .iter()
        .filter(|row| matches!(row.box_type, BoxType::TableRow))
        .flat_map(|row| &row.children)
        .filter(|cell| cell.style.position == Position::Sticky);

    let ordered = stacking_neg
        .iter()
        .map(|&(_, _, c)| c)
        .chain(normal_children)
        .chain(floats)
        .chain(positioned_auto)
        .chain(sticky_cells)
        .chain(stacking_pos.iter().map(|&(_, _, c)| c));
    for child in ordered {
        // (Sticky and transformed children are not where normal flow put
        // them.)
        if let Some(clip) = &ctx.clip_rect
            && child.style.position != Position::Sticky
            && child.style.transforms.is_empty()
            && ctx.preserved_3d.is_none()
        {
            let cb = child.dimensions.border_box();
            let x = cb.x - ctx.scroll_x + offset_x as f32;
            let y = cb.y - ctx.scroll_y + offset_y as f32;
            if y + cb.height < clip.y
                || y > clip.y + clip.height
                || x + cb.width < clip.x
                || x > clip.x + clip.width
            {
                continue;
            }
        }
        record_box(child, dl, offset_x, offset_y, ctx, link_map);
    }
}

// -------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------

/// Sort key for `transform-style: preserve-3d` child ordering: the Z
/// (after the perspective divide) of the child's centre once its own
/// local 3D transform and the parent's screen matrix are applied.
/// Smaller Z is farther from the viewer, so ascending order is
/// back-to-front.
fn preserve3d_child_z(
    child: &LayoutBox,
    parent_screen_matrix: &Matrix3d,
    ctx: &RecordContext,
    offset_x: i32,
    offset_y: i32,
) -> f32 {
    let c = child.dimensions.border_box();
    let ccx = c.x - ctx.scroll_x + offset_x as f32 + c.width / 2.0;
    let ccy = c.y - ctx.scroll_y + offset_y as f32 + c.height / 2.0;
    let shown = Rect::new(
        c.x - ctx.scroll_x + offset_x as f32,
        c.y - ctx.scroll_y + offset_y as f32,
        c.width,
        c.height,
    );
    let child_local = super::element_matrix(child, &shown).unwrap_or_else(Matrix3d::identity);
    let (_, _, z) = parent_screen_matrix
        .multiply(&child_local)
        .apply_point_3d(ccx, ccy, 0.0);
    z
}

/// Returns `true` if the layout box or any descendant is an inline
/// box (i.e. can carry text), used to decide which boxes contribute
/// to a link's hit region.
pub(super) fn has_text_content(layout_box: &LayoutBox) -> bool {
    match &layout_box.box_type {
        BoxType::Inline => true,
        _ => layout_box.children.iter().any(has_text_content),
    }
}

fn apply_opacity(color: Color, opacity: f32) -> Color {
    color.apply_opacity(opacity)
}
