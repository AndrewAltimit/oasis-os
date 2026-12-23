//! Display list recording: walks the layout tree and emits [`DisplayItem`]s.
//!
//! This is the only painter: it never calls backend draw methods. The
//! recorded [`DisplayList`] is cached by the widget and replayed (see
//! `display_list/replay.rs`), or recorded and replayed in one go by
//! [`super::paint`].

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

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
use super::filter_chain::blur_reach;
use super::intersect_rects;
use super::projected::Projection;
use super::region::{self, ClipBox, Region};
use super::{Editing, Level, LinkRegion, PaintViewport, Step};
pub(crate) use controls::range_geometry;

pub(super) mod controls;
mod decorations;
#[cfg(test)]
mod form_tests;
mod gradient;
mod replaced;
mod text;

// The component recorders see each other (and this module's private
// context types) through these.
#[allow(unused_imports)]
use {controls::*, decorations::*, gradient::*, replaced::*, text::*};

// -------------------------------------------------------------------
// Internal recording context
// -------------------------------------------------------------------

/// Mutable state threaded through the recursive recording walk.
struct RecordContext<'a> {
    /// Accumulated link regions, with the place of their box in the tree.
    links: Vec<(u32, LinkRegion)>,
    /// When recording inside an `<a>` element, holds `(href, node_id)`.
    current_link: Option<(&'a str, NodeId)>,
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
    /// Active clip from ancestor `overflow: hidden` boxes and
    /// `clip-path`s.
    clip: Clip,
    /// What the text is filled with inside a `background-clip: text`.
    text_paint: Option<Rc<TextPaint>>,
    /// How many more pieces text may be cut into for that.
    text_cells: usize,
    /// Where text that goes on gets cut off and "..." appended.
    ellipsis_at: Option<f32>,
    /// The text control being edited.
    editing: Option<Editing>,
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
    /// The state in the containing block of absolutely positioned boxes.
    containing: Around,
    /// Boxes met that the current stacking context paints after its other
    /// content, by `z-index`, tree order and order of discovery.
    deferred: BTreeMap<(Level, u32, u32), Box<Deferred<'a>>>,
    /// The canvas has the background of the root box, which paints none.
    root_background_moved: bool,
}

impl RecordContext<'_> {
    /// The editing state of `b`, if it is the control being edited.
    fn editing(&self, b: &LayoutBox) -> Option<&Editing> {
        self.editing.as_ref().filter(|e| b.node == Some(e.node))
    }
}

/// What clips, scrolls and holds the content of a box.
#[derive(Clone, Default)]
struct Around {
    scroll: (f32, f32),
    clip: Clip,
    sticky_frame: Option<StickyFrame>,
    ellipsis_at: Option<f32>,
}

impl Around {
    /// That of what is recorded next.
    fn of(ctx: &RecordContext) -> Self {
        Self {
            scroll: (ctx.scroll_x, ctx.scroll_y),
            clip: ctx.clip.clone(),
            sticky_frame: ctx.sticky_frame,
            ellipsis_at: ctx.ellipsis_at,
        }
    }
}

/// What the boxes recorded next are clipped to.
#[derive(Debug, Clone, Default)]
struct Clip {
    rect: Option<Rect>,
    /// The shape inside `rect`, when it is not all of it.
    region: Option<Region>,
}

impl PartialEq for Clip {
    fn eq(&self, other: &Self) -> bool {
        self.rect == other.rect
            && match (&self.region, &other.region) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
    }
}

/// A box to paint later, and the state it is recorded in. (The transform
/// and the sticky group are those of its stacking context.)
struct Deferred<'a> {
    b: &'a LayoutBox,
    /// Whether it is a stacking context itself.
    isolated: bool,
    offset: (i32, i32),
    scroll: (f32, f32),
    link: Option<(&'a str, NodeId)>,
    sticky_frame: Option<StickyFrame>,
    clip: Clip,
    text_paint: Option<Rc<TextPaint>>,
    ellipsis_at: Option<f32>,
    perspective_context: Option<PerspectiveContext>,
    preserved_3d: Option<Matrix3d>,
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
pub fn record<'a>(
    layout: &'a LayoutBox,
    viewport: PaintViewport,
    link_map: &'a HashMap<NodeId, String>,
    display_list: &mut DisplayList,
    nested_scroll_offsets: &'a HashMap<NodeId, (f32, f32)>,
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
        clip: Clip::default(),
        text_paint: None,
        text_cells: MAX_TEXT_CELLS,
        ellipsis_at: None,
        editing: viewport.editing,
        counter_styles: viewport.counter_styles.clone(),
        projection: None,
        perspective_context: None,
        preserved_3d: None,
        containing: Around {
            scroll,
            ..Around::default()
        },
        deferred: BTreeMap::new(),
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
        true,
        display_list,
        viewport.x,
        viewport.y,
        &mut ctx,
        link_map,
    );

    link_regions(ctx.links)
}

/// The regions in tree order, without those that add nothing: the parts
/// of a link on one line are one region, and what is in a region of the
/// same link needs none of its own.
fn link_regions(mut found: Vec<(u32, LinkRegion)>) -> Vec<LinkRegion> {
    found.sort_by_key(|&(order, _)| order);
    let mut regions: Vec<LinkRegion> = Vec::with_capacity(found.len());
    for (_, link) in found {
        if let Some(last) = regions.last_mut()
            && last.node == link.node
            && last.sticky == link.sticky
        {
            let (a, b) = (last.rect, link.rect);
            // (Give or take the rounding of a transform.)
            let shown = intersect_rects(a, b);
            if b.width - shown.width < 0.01 && b.height - shown.height < 0.01 {
                continue;
            }
            let near = b.x >= a.x && b.x <= a.x + a.width + LINK_GAP;
            if a.y == b.y && a.height == b.height && near {
                last.rect.width = (b.x + b.width - a.x).max(a.width);
                continue;
            }
        }
        regions.push(link);
    }
    regions
}

/// Widest space between two words of a link that is part of its region.
const LINK_GAP: f32 = 8.0;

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

/// Record a box where it is in paint order. When it is a stacking context
/// (`isolated`) that includes everything in it; else the positioned boxes
/// in it are left in [`RecordContext::deferred`].
///
/// This recurses to the depth of the document, on a main thread with 1 MB
/// of stack on Windows: what needs much of it goes into functions of their
/// own that are not inlined (`deep_pages_leave_stack_to_spare`).
fn record_box<'a>(
    layout_box: &'a LayoutBox,
    isolated: bool,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext<'a>,
    link_map: &'a HashMap<NodeId, String>,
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
    let mut offset_x = offset_x + sticky_shift.0;
    let mut offset_y = offset_y + sticky_shift.1;

    // A fixed box is that far from its containing block. For the page
    // that is a sticky group which undoes all of a scroll delta, outside
    // the clips around the box.
    let outer_scroll = (ctx.scroll_x, ctx.scroll_y);
    let mut outer_clip: Option<Clip> = None;
    let is_fixed = layout_box.style.position == Position::Fixed;
    let is_page_fixed = frame.as_ref().is_some_and(|f| f.fixes_to_page(layout_box));
    if let Some(frame) = frame.as_ref().filter(|_| is_fixed) {
        if is_page_fixed {
            ctx.sticky = Some(dl.push_sticky(frame.sticky_box(layout_box, None)));
            (offset_x, offset_y) = ctx.viewport_pos;
            (ctx.scroll_x, ctx.scroll_y) = (0.0, 0.0);
            if ctx.clip.rect.is_some() {
                outer_clip = Some(std::mem::take(&mut ctx.clip));
                dl.push(DisplayItem::PushUnclipped);
            }
        } else {
            let shift = frame.shift(layout_box);
            offset_x += shift.0.round() as i32;
            offset_y += shift.1.round() as i32;
        }
    }

    // Every way out has to close the sticky group.
    let close_sticky = |dl: &mut DisplayList, ctx: &mut RecordContext| {
        if let Some(clip) = &outer_clip {
            dl.push(DisplayItem::PopClip);
            ctx.clip = clip.clone();
        }
        (ctx.scroll_x, ctx.scroll_y) = outer_scroll;
        if is_sticky || is_page_fixed {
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
        Some((x, y)) => (
            region::pixel(offset_x as f32 + x),
            region::pixel(offset_y as f32 + y),
        ),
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
    let blur = blur_reach(&layout_box.style.filters) as f32;
    let painted = layout_box.painted_box().inflate(blur);
    let extent = Rect {
        x: painted.x + shown.x - content.x,
        y: painted.y + shown.y - content.y,
        ..painted
    };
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
    // (Boxes fixed to the page may show wherever the boxes around are, and
    // so may absolutely positioned ones whose containing block is outside.)
    let clips =
        layout_box.clips_overflow() && !layout_box.layering.fixed && !layout_box.layering.escapes;
    if offscreen && (clips || layout_box.children.is_empty()) {
        close_sticky(dl, ctx);
        return;
    }

    // An off-screen box that survived culling is only visited for its
    // overflowing descendants; it paints nothing of its own.
    let is_visible = layout_box.style.visibility == Visibility::Visible && !offscreen;

    // Track link entry.
    let outer_link = ctx.current_link;
    for node in [layout_box.node, layout_box.link].into_iter().flatten() {
        if let Some(href) = link_map.get(&node) {
            ctx.current_link = Some((href, node));
            break;
        }
    }

    // A stacking context collects the boxes it paints by itself.
    let outer_deferred = isolated.then(|| std::mem::take(&mut ctx.deferred));

    let prev_projection = ctx.projection;
    let style = &layout_box.style;
    let clips = own.is_some() || style.clip_path.is_some() || style.overflow != Overflow::Visible;
    let prev_group_clip = clips.then(|| ctx.clip.clone());
    if let Some(projection_of_box) = own {
        dl.push(DisplayItem::PushTransform {
            projection: projection_of_box,
        });
        ctx.projection = projection;
        // (Replay keeps the clips outside the group applied to it.)
        ctx.clip = Clip::default();
    }

    // `ctx.clip` is in the coordinates items are recorded in (layout
    // minus scroll plus the box offset) so clips from different nested
    // scroll containers intersect, and cull children, in one coordinate
    // space.
    let (scroll_x, scroll_y) = (ctx.scroll_x, ctx.scroll_y);
    let to_screen = |r: Rect| Rect {
        x: r.x - scroll_x + offset_x as f32,
        y: r.y - scroll_y + offset_y as f32,
        ..r
    };
    // CSS `clip-path` clips the box's own decorations too.
    let path_clipped = layout_box.style.clip_path.as_ref().is_some_and(|shape| {
        let border = to_screen(layout_box.dimensions.border_box());
        push_clip_region(dl, ctx, region::clip_path(shape, &border));
        true
    });

    if is_visible {
        record_backdrop(layout_box, dl, offset_x, offset_y, ctx);
    }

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
        record_box_shadow(layout_box, false, dl, offset_x, offset_y, ctx);

        // 1. Background.
        // (Only the root box has no sticky frame.)
        if frame.is_some() || !ctx.root_background_moved {
            record_background(layout_box, dl, offset_x, offset_y, ctx, effective_opacity);
        }

        // 1b. Inset shadows.
        record_box_shadow(layout_box, true, dl, offset_x, offset_y, ctx);

        // 2. Borders.
        record_borders(layout_box, dl, offset_x, offset_y, ctx);

        // 2b. Outline.
        record_outline(layout_box, dl, offset_x, offset_y, ctx);
    }

    // The children of a `preserve-3d` box are not in its plane.
    if keeps_3d {
        dl.push(DisplayItem::PopTransform);
        ctx.projection = prev_projection;
        ctx.clip = prev_group_clip.clone().unwrap_or_default();
    }

    // What is painted of the content clips itself, and then what the
    // context paints of it does, relative to this.
    let content_start = dl.len();
    let content_clip = clips.then(|| ctx.clip.clone());

    // Overflow clipping.
    let prev_ellipsis = ctx.ellipsis_at;
    let prev_scroll_x = ctx.scroll_x;
    let prev_scroll_y = ctx.scroll_y;
    let has_overflow_clip = matches!(
        layout_box.style.overflow,
        Overflow::Hidden | Overflow::Scroll | Overflow::Auto
    );
    let mut overflow_clipped = false;
    if has_overflow_clip {
        let padding = to_screen(layout_box.dimensions.padding_box());
        overflow_clipped = match rounded_padding_box(layout_box, offset_x, offset_y, ctx) {
            Some(shape) => {
                push_clip_region(dl, ctx, shape);
                true
            },
            None => push_clip(dl, ctx, padding),
        };
        // text-overflow: ellipsis only activates when white-space
        // prevents wrapping (nowrap / pre), so multi-line content is
        // never ellipsized.
        let cuts = layout_box.style.text_overflow == TextOverflow::Ellipsis
            && matches!(
                layout_box.style.white_space,
                WhiteSpace::NoWrap | WhiteSpace::Pre
            );
        ctx.ellipsis_at = cuts.then_some(shown.x + shown.width);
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

    let outer_containing =
        crate::layout::positioning::contains_absolute_boxes(layout_box).then(|| {
            let around = Around::of(ctx);
            std::mem::replace(&mut ctx.containing, around)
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

    let prev_text_paint = text_paint(layout_box, offset_x, offset_y, ctx)
        .map(|paint| ctx.text_paint.replace(Rc::new(paint)));

    // Children / inline / replaced / markers.
    match &layout_box.box_type {
        BoxType::Block
        | BoxType::Flex
        | BoxType::Grid
        | BoxType::Anonymous
        | BoxType::TableWrapper
        | BoxType::TableRowGroup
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
                record_inline_text(layout_box, dl, offset_x, offset_y, ctx);
            }
            if is_visible || layout_box.layering.positioned {
                record_block_children(layout_box, None, dl, offset_x, offset_y, ctx, link_map);
            }
        },
        BoxType::ListItem { marker } => {
            if is_visible {
                record_list_marker(marker, layout_box, dl, offset_x, offset_y, ctx);
            }
            record_block_children(layout_box, None, dl, offset_x, offset_y, ctx, link_map);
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
    if let Some(clip) = content_clip {
        ctx.clip = clip;
    }
    if let Some(outer) = outer_deferred {
        record_deferred(content_start, dl, ctx, link_map);
        ctx.deferred = outer;
    }
    match layer_kind {
        Some(LayerKind::Compositing) => dl.push(DisplayItem::PopCompositingLayer),
        Some(LayerKind::Opacity) => dl.push(DisplayItem::PopLayer),
        None => {},
    }
    if path_clipped {
        dl.push(DisplayItem::PopClip);
    }
    if let Some(clip) = prev_group_clip {
        ctx.clip = clip;
    }
    if let Some(paint) = prev_text_paint {
        ctx.text_paint = paint;
    }
    ctx.ellipsis_at = prev_ellipsis;
    if let Some(containing) = outer_containing {
        ctx.containing = containing;
    }
    ctx.scroll_x = prev_scroll_x;
    ctx.scroll_y = prev_scroll_y;
    ctx.sticky_frame = frame;

    if own.is_some() && !keeps_3d {
        dl.push(DisplayItem::PopTransform);
    }

    if !offscreen {
        record_link(layout_box, &projection, offset_x, offset_y, ctx);
    }
    // Close the sticky group (outermost, pushed before opacity).
    close_sticky(dl, ctx);

    // Restore the transform context.
    ctx.projection = prev_projection;
    ctx.perspective_context = prev_perspective_context;
    ctx.preserved_3d = prev_preserved_3d;
    ctx.current_link = outer_link;
}

/// Record the hit region of the current link: the box of the link itself,
/// what is on the lines of an inline one, and the inline content of others.
#[inline(never)]
fn record_link(
    layout_box: &LayoutBox,
    projection: &Option<Projection>,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext,
) {
    if let Some((href, link_node)) = ctx.current_link
        && (layout_box.node == Some(link_node)
            || layout_box.link == Some(link_node)
            || has_text_content(layout_box)
            || matches!(layout_box.box_type, BoxType::Replaced(_)))
    {
        let border = layout_box.dimensions.border_box();
        let rect = Rect {
            x: border.x - ctx.scroll_x + offset_x as f32,
            y: border.y - ctx.scroll_y + offset_y as f32,
            width: border.width,
            height: border.height,
        };
        let rect = match projection {
            Some(p) => p.bounds(&rect).unwrap_or_default(),
            None => rect,
        };
        let region = LinkRegion {
            rect,
            href: href.to_string(),
            node: link_node,
            sticky: ctx.sticky,
        };
        ctx.links.push((layout_box.layering.order, region));
    }
}

/// Paint the boxes that the current stacking context collected from its
/// content, recorded from `content_start` on: those with a negative
/// `z-index` below it, the others above.
#[inline(never)]
fn record_deferred<'a>(
    content_start: usize,
    dl: &mut DisplayList,
    ctx: &mut RecordContext<'a>,
    link_map: &'a HashMap<NodeId, String>,
) {
    if ctx.deferred.is_empty() {
        return;
    }
    // (Painting one that is not a stacking context finds more, of any
    // level, and only then are all the negative ones known.)
    let mut start = (Level(0, Step::Flow), 0, 0);
    let mut above = None;
    // The clip between the context and the box; often the same one for
    // many boxes.
    let mut open = None;
    loop {
        let key = ctx.deferred.range(start..).next().map(|(key, _)| *key);
        let Some(mut d) = key.and_then(|key| ctx.deferred.remove(&key)) else {
            if open.take().is_some() {
                dl.push(DisplayItem::PopClip);
            }
            if above.is_some() {
                break;
            }
            above = Some(dl.len());
            start = (Level(i32::MIN, Step::Flow), 0, 0);
            continue;
        };
        if open.as_ref() != Some(&d.clip) {
            if open.take().is_some() {
                dl.push(DisplayItem::PopClip);
            }
            let own_clip = ctx.clip.clone();
            if reopen_clip(dl, ctx, &d.clip) {
                open = Some(d.clip.clone());
            }
            ctx.clip = own_clip;
        }
        d.swap(ctx);
        record_box(d.b, d.isolated, dl, d.offset.0, d.offset.1, ctx, link_map);
        d.swap(ctx);
    }
    if let Some(above) = above {
        dl.move_to(above, content_start);
    }
}

impl<'a> Deferred<'a> {
    /// Put the state into `ctx` and that of `ctx` here.
    fn swap(&mut self, ctx: &mut RecordContext<'a>) {
        use std::mem::swap;
        swap(&mut ctx.scroll_x, &mut self.scroll.0);
        swap(&mut ctx.scroll_y, &mut self.scroll.1);
        swap(&mut ctx.current_link, &mut self.link);
        swap(&mut ctx.sticky_frame, &mut self.sticky_frame);
        swap(&mut ctx.clip, &mut self.clip);
        swap(&mut ctx.text_paint, &mut self.text_paint);
        swap(&mut ctx.ellipsis_at, &mut self.ellipsis_at);
        swap(&mut ctx.perspective_context, &mut self.perspective_context);
        swap(&mut ctx.preserved_3d, &mut self.preserved_3d);
    }
}

/// Clip what is recorded next to `clip` as well. Returns whether that
/// changed anything, and a `PopClip` is due.
#[inline(never)]
fn push_clip(dl: &mut DisplayList, ctx: &mut RecordContext, clip: Rect) -> bool {
    let clip = match ctx.clip.rect {
        Some(outer) => intersect_rects(outer, clip),
        None => clip,
    };
    if ctx.clip.rect == Some(clip) {
        return false;
    }
    ctx.clip.rect = Some(clip);
    let (x, y, w, h) = whole_pixels(clip);
    dl.push(DisplayItem::PushClip { x, y, w, h });
    true
}

/// Clip what is recorded next to a shape as well, up to a `PopClip`.
#[inline(never)]
fn push_clip_region(dl: &mut DisplayList, ctx: &mut RecordContext, shape: Vec<ClipBox>) {
    let shape = match &ctx.clip.region {
        Some(outer) => region::intersect(outer, &shape),
        None => shape,
    };
    let (x, y, w, h) = region::bounds(&shape);
    let bounds = Rect::new(x as f32, y as f32, w as f32, h as f32);
    // One rectangle, or nothing.
    if shape.len() < 2 {
        ctx.clip.rect = Some(match ctx.clip.rect {
            Some(outer) => intersect_rects(outer, bounds),
            None => bounds,
        });
        dl.push(DisplayItem::PushClip { x, y, w, h });
        return;
    }
    let rects: Region = shape.into();
    ctx.clip = Clip {
        rect: Some(match ctx.clip.rect {
            Some(outer) => intersect_rects(outer, bounds),
            None => bounds,
        }),
        region: Some(Rc::clone(&rects)),
    };
    dl.push(DisplayItem::PushClipRegion { rects });
}

/// Clip what is recorded next to `clip`, which was in effect inside the
/// current one. Returns whether a `PopClip` is due.
fn reopen_clip(dl: &mut DisplayList, ctx: &mut RecordContext, clip: &Clip) -> bool {
    let (Some(rect), Some(shape)) = (clip.rect, &clip.region) else {
        return clip.rect.is_some_and(|rect| push_clip(dl, ctx, rect));
    };
    if *clip == ctx.clip {
        return false;
    }
    let shape = region::within(shape, &whole_pixels(rect)).collect();
    push_clip_region(dl, ctx, shape);
    true
}

/// A clip rectangle on the pixel grid.
fn whole_pixels(r: Rect) -> ClipBox {
    (
        r.x.floor() as i32,
        r.y.floor() as i32,
        r.width.max(0.0) as u32,
        r.height.max(0.0) as u32,
    )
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
#[inline(never)]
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
///   `mix-blend-mode`, box-level `filter`, masks,
///   `isolation: isolate`, or `will-change: transform/opacity/filter`.
///   Backends without `SdiRenderTarget` support fall back to plain
///   opacity stacking at replay.
/// * Fast path (`PushLayer`) — the opacity-only common case. No
///   offscreen surface needed.
#[inline(never)]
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
    // The layer holds all there is in the box. A mask is sized by the
    // border box, and hides what is outside. Like every other item it is
    // in screen space.
    let masked = !matches!(style.mask_image, crate::css::values::BackgroundImage::None);
    let extent = layout_box.painted_extent();
    let covered = if masked {
        layout_box.dimensions.border_box()
    } else {
        extent.unwrap_or_else(|| layout_box.painted_box())
    };
    let bounds = Rect {
        x: covered.x - ctx.scroll_x + offset_x as f32,
        y: covered.y - ctx.scroll_y + offset_y as f32,
        ..covered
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
    // (Boxes fixed to the page, or moved by a transform, can be anywhere on
    // it: also where it is scrolled to with this list.)
    let bounds = if extent.is_none() && !masked {
        let (x, y) = ctx.viewport_pos;
        let (width, height) = ctx.view.size;
        let buffer = (ctx.viewport_height - height).max(0.0);
        let (top, height) = (y as f32 - buffer, height + 2.0 * buffer);
        bounds.union(&Rect::new(x as f32, top, width, height))
    } else {
        bounds
    };
    // (A blur spreads what is in the layer.)
    let spread = if masked {
        0
    } else {
        blur_reach(&style.filters)
    };
    let bounds = bounds.inflate(spread as f32);
    dl.push(DisplayItem::PushCompositingLayer {
        bounds,
        opacity: style.opacity,
        blend: style.mix_blend_mode,
        filters: style.filters.clone(),
        mask: mask.map(Box::new),
    });
    Some(LayerKind::Compositing)
}

/// Record the children of a box: its in-flow, non-positioned ones in tree
/// order, then the floats (over the backgrounds and borders of the in-flow
/// blocks whose text wraps around them). The others are left to the
/// stacking context ([`stack_level`](super::stack_level)), which paints in
/// the order of CSS 2.1 appendix E.
///
/// Inside a `preserve-3d` context (`preserve3d_parent`) the children
/// without an explicit z-index are instead Z-sorted back to front.
/// Children entirely outside the active clip are skipped.
fn record_block_children<'a>(
    layout_box: &'a LayoutBox,
    preserve3d_parent: Option<Matrix3d>,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext<'a>,
    link_map: &'a HashMap<NodeId, String>,
) {
    if let Some(m_parent) = preserve3d_parent {
        // Children with an explicit z-index opt out of the 3D context
        // (CSS Transforms 2 §6.1). The sort is stable, so ties keep DOM
        // order.
        let (mut sorted, others): (Vec<_>, Vec<_>) = layout_box
            .children
            .iter()
            .partition(|c| c.style.z_index_auto || c.style.position == Position::Static);
        for child in others {
            defer_or_record(layout_box, child, dl, offset_x, offset_y, ctx, link_map);
        }
        let z = |c: &LayoutBox| preserve3d_child_z(c, &m_parent, ctx, offset_x, offset_y);
        let mut z_keys: Vec<(f32, &LayoutBox)> = sorted.drain(..).map(|c| (z(c), c)).collect();
        z_keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, child) in z_keys {
            record_box(child, true, dl, offset_x, offset_y, ctx, link_map);
        }
        return;
    }
    let mut has_floats = false;
    for child in &layout_box.children {
        if child.style.float != Float::None {
            has_floats = true;
        } else {
            defer_or_record(layout_box, child, dl, offset_x, offset_y, ctx, link_map);
        }
    }
    if has_floats {
        for child in &layout_box.children {
            if child.style.float != Float::None {
                defer_or_record(layout_box, child, dl, offset_x, offset_y, ctx, link_map);
            }
        }
    }
}

/// Record `child`, unless its stacking context paints it.
fn defer_or_record<'a>(
    parent: &LayoutBox,
    child: &'a LayoutBox,
    dl: &mut DisplayList,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext<'a>,
    link_map: &'a HashMap<NodeId, String>,
) {
    if !hidden_or_deferred(parent, child, offset_x, offset_y, ctx) {
        record_box(child, false, dl, offset_x, offset_y, ctx, link_map);
    }
}

/// Whether `child` is not to be recorded now: it is out of view, or left
/// to its stacking context. (Not inlined: see [`record_box`].)
#[inline(never)]
fn hidden_or_deferred<'a>(
    parent: &LayoutBox,
    child: &'a LayoutBox,
    offset_x: i32,
    offset_y: i32,
    ctx: &mut RecordContext<'a>,
) -> bool {
    // What is between an absolutely positioned box and its containing block
    // does not clip or scroll it.
    let around = if child.style.position == Position::Absolute {
        ctx.containing.clone()
    } else {
        Around::of(ctx)
    };
    if out_of_view(child, around.scroll.1, ctx, offset_y)
        || clipped_out(child, &around, ctx, offset_x, offset_y)
    {
        return true;
    }
    let Some((level, isolated)) = super::stack_level(child, super::sorts_items(parent)) else {
        return false;
    };
    let found = ctx.deferred.len() as u32;
    ctx.deferred.insert(
        (level, child.layering.order, found),
        Box::new(Deferred {
            b: child,
            isolated,
            offset: (offset_x, offset_y),
            scroll: around.scroll,
            link: ctx.current_link,
            sticky_frame: around.sticky_frame,
            clip: around.clip,
            text_paint: ctx.text_paint.clone(),
            ellipsis_at: around.ellipsis_at,
            perspective_context: ctx.perspective_context,
            preserved_3d: ctx.preserved_3d,
        }),
    );
    true
}

/// Whether neither `child` nor anything in it is on a row being recorded:
/// [`record_box`] would find each of them to be off screen.
fn out_of_view(child: &LayoutBox, scroll_y: f32, ctx: &RecordContext, offset_y: i32) -> bool {
    let Some((top, bottom)) = child.layering.rows else {
        return false;
    };
    if ctx.projection.is_some() || ctx.preserved_3d.is_some() {
        return false;
    }
    let shift = offset_y as f32 - scroll_y - ctx.viewport_pos.1 as f32;
    let buffer = (ctx.viewport_height - ctx.view.size.1).max(0.0);
    // (The sums round differently from those for each box.)
    let slack = 1.0 + (top.abs() + bottom.abs() + shift.abs()) * 1e-6;
    bottom + shift < -buffer - slack || top + shift > ctx.viewport_height + slack
}

/// Whether `child` is entirely outside the active clip, with all in it.
fn clipped_out(
    child: &LayoutBox,
    around: &Around,
    ctx: &RecordContext,
    offset_x: i32,
    offset_y: i32,
) -> bool {
    let Some(clip) = &around.clip.rect else {
        return false;
    };
    // (`None`: what is in it may be anywhere.)
    let Some((top, bottom)) = child.layering.rows.filter(|_| ctx.preserved_3d.is_none()) else {
        return false;
    };
    let (left, right) = child.layering.columns;
    let (dx, dy) = (
        offset_x as f32 - around.scroll.0,
        offset_y as f32 - around.scroll.1,
    );
    bottom + dy < clip.y
        || top + dy > clip.y + clip.height
        || right + dx < clip.x
        || left + dx > clip.x + clip.width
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
