//! Block-level layout algorithm.
//!
//! Implements CSS 2.1 block formatting context (BFC) layout. Block
//! boxes are stacked vertically; their widths expand to fill the
//! containing block and heights are determined by content.
//!
//! ## Block formatting context (BFC)
//!
//! A BFC is established by the root element, floats, absolutely
//! positioned boxes, and `overflow` values other than `visible`.
//! Inside a BFC the algorithm works as follows:
//!
//! ``text
//!   containing block (available width W)
//!   +------------------------------------+
//!   | child A  (width = W, height = ?)   |  <- laid out first
//!   +------------------------------------+
//!   | collapsed margin                   |  <- max(A.margin-bottom, B.margin-top)
//!   +------------------------------------+
//!   | child B  (width = W, height = ?)   |  <- cursor advances by A.height + margin
//!   +------------------------------------+
//! ``
//!
//! ## Margin collapsing
//!
//! Adjacent vertical margins between siblings collapse to the larger
//! of the two (see [`collapse_margins`]). Parent-child margins also
//! collapse when no border, padding, or clearance separates them.
//!
//! ## Float interaction
//!
//! Floated boxes are removed from normal flow and placed left or right.
//! One [`FloatContext`] serves the whole BFC, through any nesting of
//! ordinary blocks: those extend under the floats and their *lines* are
//! shortened, children that start a BFC of their own (tables, flex and
//! grid containers, `overflow: hidden`, ...) are placed beside the floats
//! or below them, and `clear` moves a block past them. Only the box that
//! establishes the BFC grows to contain its floats.
//!
//! ## Relayout
//!
//! A built tree can be laid out again in place with [`relayout_tree`]
//! (the browser does after images decode, to keep canvas state and
//! textures). That is a full layout of the existing boxes, and gives
//! the same geometry as building the tree afresh: layout keeps nothing
//! between passes that it does not recompute (inline content is laid
//! out from [`LayoutBox::inline_source`], flex / grid sizes go through
//! [`SizingState`] rather than the style). There is no partial,
//! dirty-subtree relayout: the one that existed skipped repositioning
//! clean subtrees, floats and `clear`, and diverged from a full layout.

mod tree_builder;

#[cfg(test)]
mod tests;

// Re-export public API so external paths don't change.
pub use tree_builder::{build_layout_tree, relayout_tree};
pub(crate) use tree_builder::{image_size, leaves_no_box, make_anonymous_block};

use super::box_model::*;
use super::flex::layout_flex;
use super::float::{ClearSide, FIT_EPSILON, FloatContext, FloatSide, LineClamp};
use super::grid::layout_grid;
use super::inline::layout_inline;
use super::intrinsic::{self, PassGuard};
use super::multicol::layout_multicol;
use super::table::layout_table;
use crate::css::values::{BoxSizing, ComputedStyle, Dimension, Display, Float, Overflow, Position};

// -------------------------------------------------------------------
// TextMeasurer trait
// -------------------------------------------------------------------

/// Trait for measuring text width at a given font size.
///
/// Backends supply concrete implementations. The layout engine calls
/// [`measure_text`](TextMeasurer::measure_text) to determine how much
/// horizontal space a text run occupies so it can compute line breaks
/// and box dimensions.
pub trait TextMeasurer {
    /// Return the width in pixels of `text` rendered at `font_size`.
    fn measure_text(&self, text: &str, font_size: u16) -> u32;

    /// Width of `text` in the run's `@font-face` font (`web_font`, a
    /// `ComputedStyle::web_font_id`), so layout measures with the face the
    /// text is painted in. The default ignores the font; the web-font
    /// measurer (`crate::font::FontAwareTextMeasurer`) overrides it.
    fn measure_text_font(&self, text: &str, font_size: u16, web_font: Option<u32>) -> u32 {
        let _ = web_font;
        self.measure_text(text, font_size)
    }
}

// -------------------------------------------------------------------
// Block layout algorithm
// -------------------------------------------------------------------

#[cfg(test)]
thread_local! {
    /// Box layouts run on this thread (tests pin layout complexity).
    pub(crate) static LAYOUT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Lay out a block-level box and all its children.
///
/// The block's `content.x` and `content.y` must be set by the caller
/// (the parent positions each child). This function calculates width,
/// lays out children, and determines height.
pub fn layout_block(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) {
    layout_block_with_height(layout_box, containing_width, None, measurer);
}

/// The formatting context a box is laid out in.
pub(crate) enum Flow<'a> {
    /// A new one with its own floats: the root, or a caller outside
    /// block flow.
    New,
    /// A new one that also keeps the margins of the box's children
    /// inside it, whatever its style: flex and grid items, inline-blocks.
    Contained,
    /// The block formatting context of the parent, with its floats
    /// (unless the box establishes one itself).
    Parent(&'a mut FloatContext),
}

/// Lay out a box as an independent item of its container: `sizing`
/// already holds the width forced on it.
pub(crate) fn layout_contained(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) {
    layout_block_in(
        layout_box,
        containing_width,
        None,
        Flow::Contained,
        measurer,
    );
}

/// Lay out an inline-block, shrunk to fit its content unless it has a
/// width.
pub(crate) fn layout_shrink_to_fit(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) {
    if layout_box.style.width == Dimension::Auto {
        resolve_edge_sizes(layout_box, containing_width);
        layout_box.sizing.forced_width =
            Some(fit_content_in(layout_box, containing_width, measurer));
    }
    layout_contained(layout_box, containing_width, measurer);
}

/// Shrink-to-fit content width of `layout_box` in `containing_width`
/// (its edges must be resolved).
fn fit_content_in(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let d = &layout_box.dimensions;
    // (Auto margins resolve to 0 on boxes that shrink to fit.)
    let margin = |v: f32, auto: bool| if auto { 0.0 } else { v };
    let edges = d.padding.horizontal()
        + d.border.horizontal()
        + margin(d.margin.left, layout_box.style.margin_left_auto)
        + margin(d.margin.right, layout_box.style.margin_right_auto);
    intrinsic::fit_content(layout_box, (containing_width - edges).max(0.0), measurer)
}

/// Root layout with the viewport height for percentage height
/// resolution.
pub(crate) fn layout_block_with_height(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    containing_height: Option<f32>,
    measurer: &dyn TextMeasurer,
) {
    layout_block_in(
        layout_box,
        containing_width,
        containing_height,
        Flow::New,
        measurer,
    );
}

fn layout_block_in(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    containing_height: Option<f32>,
    flow: Flow<'_>,
    measurer: &dyn TextMeasurer,
) {
    #[cfg(test)]
    LAYOUT_CALLS.with(|c| c.set(c.get() + 1));
    let _pass = PassGuard::enter();
    // 1. Resolve padding, border, and margin from the computed style.
    resolve_edge_sizes(layout_box, containing_width);

    if let BoxType::Replaced(replaced) = &layout_box.box_type
        && !matches!(replaced, ReplacedContent::HorizontalRule)
    {
        let (w, h) = super::inline::replaced_used_size(
            replaced,
            &layout_box.style,
            Some(containing_width),
            (
                layout_box.sizing.forced_width,
                layout_box.sizing.forced_height,
            ),
            replaced_edges(layout_box),
        );
        zero_auto_margins(layout_box);
        layout_box.dimensions.content.width = w;
        layout_box.dimensions.content.height = h;
        return;
    }

    // 2. Calculate width.
    calculate_block_width(layout_box, containing_width, measurer);

    // 3. Layout children.
    if matches!(layout_box.box_type, BoxType::Flex) {
        layout_flex(layout_box, containing_width, measurer);
        // `layout_flex` sizes an auto height from its lines; an explicit
        // one resolves like any block's. It was never set, so
        // `display:flex; height:100px` was 0 px tall.
        if !layout_box.has_auto_height() {
            calculate_block_height(layout_box, containing_height, ContentExtent::default());
        }
    } else if matches!(layout_box.box_type, BoxType::Grid) {
        layout_grid(layout_box, containing_width, measurer);
    } else if matches!(layout_box.box_type, BoxType::TableWrapper) {
        layout_table_children(layout_box, measurer);
    } else if (layout_box.style.column_count > 0 || layout_box.style.column_width > 0.0)
        && layout_multicol(layout_box, containing_width, measurer)
    {
        calculate_block_height(layout_box, containing_height, ContentExtent::default());
    } else {
        // Plain block flow (also a multicol box that resolves to a
        // single column, e.g. `column-width: 15em` in a 480 px viewport).
        let contained = matches!(flow, Flow::Contained);
        let extent = match flow {
            Flow::Parent(floats) if !establishes_bfc(&layout_box.style) => {
                layout_block_children(layout_box, floats, false, measurer);
                ContentExtent::default()
            },
            _ => layout_own_flow(layout_box, contained, measurer),
        };
        // 4. Calculate height.
        calculate_block_height(layout_box, containing_height, extent);
    }
}

thread_local! {
    /// Clamped boxes being laid out inside each other on this thread.
    static CLAMPED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Most clamped boxes inside each other that are laid out a second time to
/// end in an ellipsis. Each doubles the work for what is in it; one nested
/// deeper does without the ellipsis.
const MAX_NESTED_CLAMPS: u32 = 2;

/// A clamped box, while it is laid out.
struct Clamped;

impl Clamped {
    fn enter() -> Self {
        CLAMPED.set(CLAMPED.get() + 1);
        Self
    }
}

impl Drop for Clamped {
    fn drop(&mut self) {
        CLAMPED.set(CLAMPED.get() - 1);
    }
}

/// Lay out the children of a box that establishes a block formatting
/// context, showing no more lines than its `line-clamp` allows.
#[inline(never)]
pub(super) fn layout_own_flow(
    layout_box: &mut LayoutBox,
    contained: bool,
    measurer: &dyn TextMeasurer,
) -> ContentExtent {
    let mut floats = FloatContext::new();
    floats.clamp = layout_box.style.clamped_lines().map(LineClamp::new);
    let _clamped = floats.clamp.is_some().then(Clamped::enter);
    layout_block_children(layout_box, &mut floats, contained, measurer);
    if let Some(LineClamp {
        overflowed: true,
        ellipsized: false,
        ..
    }) = floats.clamp
        && CLAMPED.get() <= MAX_NESTED_CLAMPS
    {
        // The last line shown ended its paragraph, and later blocks turned
        // out to hold more lines: again, now with an ellipsis there.
        floats = FloatContext::new();
        floats.clamp = layout_box.style.clamped_lines().map(|lines| LineClamp {
            force_ellipsis: true,
            ..LineClamp::new(lines)
        });
        layout_block_children(layout_box, &mut floats, contained, measurer);
    }
    ContentExtent {
        float_bottom: floats.bottom(),
        clamp_bottom: floats.clamp.filter(|c| c.overflowed).map(|c| c.bottom),
    }
}

/// Resolve padding, border, and margin from the computed style into
/// the layout box's dimensions. Percentage padding/margin resolves
/// against the containing block's width (per CSS spec, even for
/// vertical padding/margin).
pub fn resolve_edge_sizes(layout_box: &mut LayoutBox, containing_width: f32) {
    let s = &layout_box.style;

    layout_box.dimensions.padding = EdgeSizes {
        top: s
            .padding_top_pct
            .map_or(s.padding_top, |p| containing_width * p / 100.0),
        right: s
            .padding_right_pct
            .map_or(s.padding_right, |p| containing_width * p / 100.0),
        bottom: s
            .padding_bottom_pct
            .map_or(s.padding_bottom, |p| containing_width * p / 100.0),
        left: s
            .padding_left_pct
            .map_or(s.padding_left, |p| containing_width * p / 100.0),
    };

    // Per CSS spec, border-style:none/hidden → border-width computes to 0.
    use crate::css::values::BorderStyle;
    layout_box.dimensions.border = EdgeSizes {
        top: if s.border_top_style == BorderStyle::None {
            0.0
        } else {
            s.border_top_width
        },
        right: if s.border_right_style == BorderStyle::None {
            0.0
        } else {
            s.border_right_width
        },
        bottom: if s.border_bottom_style == BorderStyle::None {
            0.0
        } else {
            s.border_bottom_width
        },
        left: if s.border_left_style == BorderStyle::None {
            0.0
        } else {
            s.border_left_width
        },
    };

    layout_box.dimensions.margin = EdgeSizes {
        top: s
            .margin_top_pct
            .map_or(s.margin_top, |p| containing_width * p / 100.0),
        right: s
            .margin_right_pct
            .map_or(s.margin_right, |p| containing_width * p / 100.0),
        bottom: s
            .margin_bottom_pct
            .map_or(s.margin_bottom, |p| containing_width * p / 100.0),
        left: s
            .margin_left_pct
            .map_or(s.margin_left, |p| containing_width * p / 100.0),
    };
}

/// Resolve a `min-` / `max-` size to content-box px: percentages against
/// `basis` (`None` without one), and less the box's padding and border
/// (`edges`) under `box-sizing: border-box`. `None` when it sets no
/// limit.
pub(crate) fn content_limit(
    limit: Dimension,
    basis: Option<f32>,
    edges: f32,
    style: &ComputedStyle,
) -> Option<f32> {
    let px = match limit {
        Dimension::Px(px) => px,
        Dimension::Percent(p) => basis? * p / 100.0,
        _ => return None,
    };
    Some(if style.box_sizing == BoxSizing::BorderBox {
        (px - edges).max(0.0)
    } else {
        px.max(0.0)
    })
}

/// `size` within `[min, max]`; `min` wins when they conflict.
pub(crate) fn clamp_size(size: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let size = max.map_or(size, |max| size.min(max));
    min.map_or(size, |min| size.max(min))
}

/// Zero the margins declared `auto` on a box that does not share out the
/// space around it.
fn zero_auto_margins(layout_box: &mut LayoutBox) {
    if layout_box.style.margin_left_auto {
        layout_box.dimensions.margin.left = 0.0;
    }
    if layout_box.style.margin_right_auto {
        layout_box.dimensions.margin.right = 0.0;
    }
}

/// Calculate the width of a block-level box.
///
/// If width is `auto`, the box fills the available space in the
/// containing block. If explicit, auto margins are used for centering.
/// The constraint equation is:
///
///   margin-left + border-left + padding-left + width
///     + padding-right + border-right + margin-right
///     = containing_width
///
/// If over-constrained, `margin-right` absorbs the overflow.
///
/// `width: min-content | max-content | fit-content`, and `auto` on a
/// float, size the box to its content.
fn calculate_block_width(
    layout_box: &mut LayoutBox,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) {
    let pad_h = layout_box.dimensions.padding.horizontal();
    let bdr_h = layout_box.dimensions.border.horizontal();
    let mar_h = layout_box.dimensions.margin.horizontal();
    let total_extra = pad_h + bdr_h + mar_h;

    let ml_auto = layout_box.style.margin_left_auto;
    let mr_auto = layout_box.style.margin_right_auto;

    let is_border_box = layout_box.style.box_sizing == BoxSizing::BorderBox;

    // Absolute and fixed positioning run their own constraint-solving
    // pass in `positioning::apply_absolute_position` using `top`/`left`/
    // `right`/`bottom`. For those boxes the normal-flow "over-constrained
    // → margin-right absorbs the overflow" rule does not apply — CSS
    // 2.1 §10.3.7 lets the `right`/`left` properties take the slack.
    // If we run that rule here anyway, a box that declares a fixed
    // width of 124.8 inside a 436.8-wide containing block ends up with
    // margin-right = 312, which later multiplies into the absolute-
    // positioning formula (margin_box.width) and drags the box
    // hundreds of pixels off-screen (Wikipedia's 10-language circle).
    let is_abs = matches!(
        layout_box.style.position,
        Position::Absolute | Position::Fixed
    );
    // CSS 2.1 §10.3.5: floated, non-replaced elements use the declared
    // width (shrink-to-fit if auto) and `auto` margins compute to 0.
    // The normal-flow over-constrained rule (§10.3.3) that absorbs
    // leftover space into `margin-right` must NOT apply to floats —
    // otherwise a `float: right; width: 300px` inside an 1280px
    // container gets `margin-right: 960px`, which makes its margin box
    // span the whole container and `place_float` anchors it at x=0
    // instead of the right edge. This is the old.reddit sidebar bug.
    let is_float = layout_box.style.float != Float::None;

    let declared = match layout_box.style.width {
        Dimension::Px(w) => Some(w),
        Dimension::Percent(pct) => Some(containing_width * (pct / 100.0)),
        _ => None,
    };
    let declared = declared.map(|w| {
        if is_border_box {
            (w - pad_h - bdr_h).max(0.0)
        } else {
            w
        }
    });
    let min = content_limit(
        layout_box.style.min_width,
        Some(containing_width),
        pad_h + bdr_h,
        &layout_box.style,
    );
    let max = content_limit(
        layout_box.style.max_width,
        Some(containing_width),
        pad_h + bdr_h,
        &layout_box.style,
    );

    if let Some(w) = layout_box.sizing.forced_width {
        // A flex / grid container resolved this box's width; its auto
        // margins take no space (the container placed the box).
        layout_box.dimensions.content.width = clamp_size(w, min, max);
        zero_auto_margins(layout_box);
        return;
    }
    let content_sized = match layout_box.style.width {
        Dimension::MinContent => Some(intrinsic::content_widths(layout_box, measurer).min),
        Dimension::MaxContent => Some(intrinsic::content_widths(layout_box, measurer).max),
        Dimension::FitContent => Some(fit_content_in(layout_box, containing_width, measurer)),
        Dimension::Auto if is_float => Some(fit_content_in(layout_box, containing_width, measurer)),
        _ => None,
    };
    let Some(content_w) = declared.or(content_sized) else {
        // `auto` fills the containing block.
        let w = (containing_width - total_extra).max(0.0);
        layout_box.dimensions.content.width = clamp_size(w, min, max);
        if !is_abs && layout_box.dimensions.content.width < w {
            // A `max-width` leaves space over: auto margins share it
            // (`max-width: 800px; margin: 0 auto`).
            share_auto_margins(layout_box, containing_width);
        }
        return;
    };
    layout_box.dimensions.content.width = clamp_size(content_w, min, max);
    if is_abs {
        // Auto margins on absolute boxes resolve against the
        // `top`/`left`/`right`/`bottom` constraints in the positioning
        // pass; here we just leave declared margins in place.
    } else if is_float {
        zero_auto_margins(layout_box);
    } else {
        share_auto_margins(layout_box, containing_width);
        if matches!(layout_box.style.width, Dimension::Px(_)) && !ml_auto && !mr_auto {
            // Over-constrained: margin-right absorbs overflow.
            let d = &mut layout_box.dimensions;
            d.margin.right = containing_width - d.content.width - pad_h - bdr_h - d.margin.left;
        }
    }
}

/// Give the space a block leaves in its containing block to its `auto`
/// horizontal margins, halved when both are.
fn share_auto_margins(layout_box: &mut LayoutBox, containing_width: f32) {
    let (left, right) = (
        layout_box.style.margin_left_auto,
        layout_box.style.margin_right_auto,
    );
    let d = &mut layout_box.dimensions;
    let free = containing_width - d.content.width - d.padding.horizontal() - d.border.horizontal();
    match (left, right) {
        (true, true) => {
            let half = free.max(0.0) / 2.0;
            d.margin.left = half;
            d.margin.right = half;
        },
        (true, false) => d.margin.left = (free - d.margin.right).max(0.0),
        (false, true) => d.margin.right = (free - d.margin.left).max(0.0),
        (false, false) => {},
    }
}

/// Lay out a table wrapper's children using the table layout algorithm.
///
/// Delegates to [`layout_table`] which computes column widths, row heights,
/// and positions cells. The results are copied back into the table's layout
/// box and offset into the table's content coordinate space.
#[inline(never)]
fn layout_table_children(layout_box: &mut LayoutBox, measurer: &dyn TextMeasurer) {
    let content_width = layout_box.dimensions.content.width;
    // `layout_table` takes the table's own padding and border off the
    // width it is given.
    let result = layout_table(
        std::mem::take(&mut layout_box.children),
        &layout_box.style,
        content_width + super::table::table_edges(&layout_box.style),
        measurer,
    );
    // A table is never narrower than its columns' minimum widths.
    let d = &mut layout_box.dimensions;
    d.content.width = d.content.width.max(result.dimensions.content.width);
    let offset_x = layout_box.dimensions.content.x;
    let offset_y = layout_box.dimensions.content.y;
    layout_box.dimensions.content.height = result.dimensions.content.height;
    layout_box.children = result.children;
    // Offset all children into the table's content coordinate space.
    for child in &mut layout_box.children {
        offset_descendant(child, offset_x, offset_y);
    }
}

/// Recursively offset a layout box and its descendants by `(dx, dy)`.
pub(crate) fn offset_descendant(layout_box: &mut LayoutBox, dx: f32, dy: f32) {
    layout_box.dimensions.content.x += dx;
    layout_box.dimensions.content.y += dy;
    for child in &mut layout_box.children {
        offset_descendant(child, dx, dy);
    }
}

/// Whether a box takes no space in its container's flow.
pub(crate) fn is_out_of_flow(layout_box: &LayoutBox) -> bool {
    matches!(
        layout_box.style.position,
        Position::Absolute | Position::Fixed
    )
}

/// Note the static position of an absolutely positioned box, with the
/// margin-box corner `(x, y)`: where it stays unless `top` / `left` / ...
/// move it. The box itself is laid out once its containing block is
/// known ([`layout_absolute`]).
pub(crate) fn place_out_of_flow(child: &mut LayoutBox, x: f32, y: f32) {
    child.dimensions = Dimensions::default();
    child.dimensions.content.x = x;
    child.dimensions.content.y = y;
}

/// Lay out an absolutely positioned box, at its static position, for its
/// containing block `cb` (CSS 2.1 sections 10.3.7 and 10.6.4): `auto` sizes
/// stretch between two insets, and an `auto` width shrinks to fit
/// otherwise.
pub(crate) fn layout_absolute(b: &mut LayoutBox, cb: &Rect, measurer: &dyn TextMeasurer) {
    let _pass = PassGuard::enter();
    let corner = b.dimensions.margin_box();
    resolve_edge_sizes(b, cb.width);
    zero_auto_margins(b);
    let d = &mut b.dimensions;
    d.content.x = corner.x + d.margin.left + d.border.left + d.padding.left;
    d.content.y = corner.y + d.margin.top + d.border.top + d.padding.top;
    let inner = (
        d.border.horizontal() + d.padding.horizontal(),
        d.border.vertical() + d.padding.vertical(),
    );
    let outer = (
        inner.0 + d.margin.horizontal(),
        inner.1 + d.margin.vertical(),
    );

    let inset = |d: Dimension, basis: f32| match d {
        Dimension::Px(v) => Some(v),
        Dimension::Percent(p) => Some(basis * p / 100.0),
        _ => None,
    };
    let s = &b.style;
    let (left, right) = (inset(s.left, cb.width), inset(s.right, cb.width));
    let (top, bottom) = (inset(s.top, cb.height), inset(s.bottom, cb.height));
    let replaced = matches!(&b.box_type, BoxType::Replaced(r)
        if !matches!(r, ReplacedContent::HorizontalRule));

    b.sizing.forced_height = match (b.style.height, top, bottom) {
        (Dimension::Percent(_), ..) => {
            content_limit(b.style.height, Some(cb.height), inner.1, &b.style)
        },
        (Dimension::Auto, Some(top), Some(bottom)) if !replaced => {
            Some((cb.height - top - bottom - outer.1).max(0.0))
        },
        _ => None,
    };
    b.sizing.forced_width = None;
    if b.style.width == Dimension::Auto && !replaced {
        b.sizing.forced_width = Some(match (left, right) {
            (Some(left), Some(right)) => (cb.width - left - right - outer.0).max(0.0),
            _ => {
                let left = left.or(right).unwrap_or(corner.x - cb.x);
                fit_content_in(b, (cb.width - left).max(0.0), measurer)
            },
        });
    }
    let height = Some(cb.height);
    layout_block_in(b, cb.width, height, Flow::Contained, measurer);
    // (A table cell stays one, and the next layout of the table reads
    // these.)
    (b.sizing.forced_width, b.sizing.forced_height) = (None, None);

    // What is left between two insets goes to the auto margins.
    let (width, height) = (
        b.dimensions.border_box().width,
        b.dimensions.border_box().height,
    );
    let share = |free: f32, start: &mut f32, end: &mut f32, auto: (bool, bool)| match auto {
        (true, true) => {
            *start = free.max(0.0) / 2.0;
            *end = free - *start;
        },
        (true, false) => *start = free - *end,
        (false, true) => *end = free - *start,
        (false, false) => {},
    };
    let (s, m) = (&b.style, &mut b.dimensions.margin);
    let before = (m.left, m.top);
    if let (Some(left), Some(right)) = (left, right) {
        let auto = (s.margin_left_auto, s.margin_right_auto);
        let free = cb.width - left - right - width;
        share(free, &mut m.left, &mut m.right, auto);
    }
    if let (Some(top), Some(bottom)) = (top, bottom) {
        let auto = (s.margin_top_auto, s.margin_bottom_auto);
        let free = cb.height - top - bottom - height;
        share(free, &mut m.top, &mut m.bottom, auto);
    }
    // (The margin box stays where it is.)
    let moved = (m.left - before.0, m.top - before.1);
    if moved != (0.0, 0.0) {
        offset_descendant(b, moved.0, moved.1);
    }
}

/// Returns true if a box establishes a new block formatting context
/// (BFC), which keeps its floats and its children's margins inside and
/// other floats out.
pub(crate) fn establishes_bfc(style: &ComputedStyle) -> bool {
    style.overflow != Overflow::Visible
        || style.clamped_lines().is_some()
        || style.column_count > 0
        || style.column_width > 0.0
        || style.float != Float::None
        || matches!(style.position, Position::Absolute | Position::Fixed)
        || matches!(
            style.display,
            Display::InlineBlock
                | Display::Table
                | Display::TableCell
                | Display::Flex
                | Display::InlineFlex
                | Display::Grid
                | Display::InlineGrid
        )
}

/// Layout block-level children, stacking them vertically.
///
/// If all children are inline-level (no block-level siblings), the
/// parent establishes an inline formatting context and we delegate
/// to [`layout_inline`] directly. This handles the common case of
/// `<p>text</p>` or `<p><a>link</a></p>` where the block box
/// contains only inline content.
///
/// `floats` are those of the block formatting context `parent` is in or
/// establishes; `contained` keeps the children's margins inside `parent`
/// even when its style would let them collapse with its own.
pub(crate) fn layout_block_children(
    parent: &mut LayoutBox,
    floats: &mut FloatContext,
    contained: bool,
    measurer: &dyn TextMeasurer,
) {
    // If all children are inline, establish an IFC on the parent. (After
    // an earlier layout they are line fragments, which may be blocks.)
    if parent.holds_inline_content() {
        layout_inline(parent, floats, measurer);
        return;
    }

    let content_x = parent.dimensions.content.x;
    let content_width = parent.dimensions.content.width;
    let mut cursor_y = parent.dimensions.content.y;

    let mut prev_margin_bottom: f32 = 0.0;
    let mut list_counter: usize = 1;

    // Parent-child margin collapsing (CSS 2.1 §8.3.1):
    // Margins collapse when there's no padding, border, or BFC
    // between parent and first/last child.
    let parent_bfc = contained || establishes_bfc(&parent.style);
    let can_collapse_top =
        !parent_bfc && parent.dimensions.padding.top == 0.0 && parent.dimensions.border.top == 0.0;
    let can_collapse_bottom = !parent_bfc
        && parent.dimensions.padding.bottom == 0.0
        && parent.dimensions.border.bottom == 0.0
        && parent.style.height == Dimension::Auto;

    let mut is_first_in_flow = true;

    for child in &mut parent.children {
        // Assign sequential numbers to ordered list items.
        if let BoxType::ListItem { ref mut marker } = child.box_type
            && let ListMarker::Ordered(_, n) = marker
        {
            *n = list_counter;
            list_counter += 1;
        }
        if is_out_of_flow(child) && child.is_block_level() {
            let y = cursor_y + prev_margin_bottom.max(0.0);
            place_out_of_flow(child, content_x, y);
            continue;
        }

        // Handle clear property: the y of the floats to move below.
        let clear_y = ClearSide::of(child.style.clear).map(|side| floats.clear_y(side));

        // Handle floated children: position via float context.
        if child.style.float != Float::None {
            layout_block(child, content_width, measurer);
            // The float starts where the next line would: below the
            // previous block's bottom margin.
            let top = cursor_y + prev_margin_bottom.max(0.0);
            place_float(child, floats, top, content_x, content_width);
            continue;
        }

        match child.box_type {
            BoxType::Block
            | BoxType::ListItem { .. }
            | BoxType::TableWrapper
            | BoxType::Flex
            | BoxType::Grid => {
                // Resolve child's edge sizes first so we can read
                // margins for positioning.
                resolve_edge_sizes(child, content_width);

                calculate_block_width(child, content_width, measurer);

                let child_margin_top = child.dimensions.margin.top;

                // Parent-first-child top margin collapsing:
                // When this is the first in-flow block child and
                // there's no padding/border/BFC separating parent
                // from child, their top margins collapse. The
                // child's margin is absorbed into the parent.
                let mut did_collapse_top = is_first_in_flow && can_collapse_top;
                let collapsed = if did_collapse_top {
                    0.0
                } else {
                    // Sibling margin collapsing: the collapsed
                    // margin replaces both the previous bottom and
                    // the current top margin.
                    collapse_margins(prev_margin_bottom, child_margin_top)
                };
                // Clearance puts the border box right below the floats
                // when it would start higher, and separates the margins.
                let mut border_top = cursor_y + collapsed;
                let mut has_clearance = false;
                if let Some(clear_y) = clear_y
                    && clear_y > border_top
                {
                    border_top = clear_y;
                    has_clearance = true;
                    did_collapse_top = false;
                }
                if did_collapse_top {
                    let parent_mt = parent.dimensions.margin.top;
                    parent.dimensions.margin.top = collapse_margins(parent_mt, child_margin_top);
                }
                is_first_in_flow = false;

                // CSS 2.1 §9.5: the border box of a block that
                // establishes a new BFC must not overlap the margin
                // box of any floats in the same BFC: it goes beside
                // them, or below when it does not fit. Standard blocks
                // extend underneath floats and share `floats`, so their
                // lines wrap around them.
                let own_bfc = establishes_bfc(&child.style);
                let slot = if own_bfc && floats.bottom().is_some_and(|b| b > border_top) {
                    slot_beside_floats(
                        child,
                        floats,
                        border_top,
                        content_x,
                        content_width,
                        measurer,
                    )
                } else {
                    Slot {
                        y: border_top,
                        left: content_x + child.dimensions.margin.left,
                        containing_width: content_width,
                    }
                };

                // Position child's content area. Its width (and with it
                // any auto margins) is already resolved: descendants
                // must be laid out in place to line up with the floats.
                child.dimensions.content.x =
                    slot.left + child.dimensions.border.left + child.dimensions.padding.left;
                child.dimensions.content.y =
                    slot.y + child.dimensions.border.top + child.dimensions.padding.top;

                layout_block_in(
                    child,
                    slot.containing_width,
                    None,
                    Flow::Parent(&mut *floats),
                    measurer,
                );

                // layout_block re-resolves edge sizes from the
                // style, so re-zero the top margin that was
                // absorbed into the parent.
                if did_collapse_top {
                    child.dimensions.margin.top = 0.0;
                }

                // Empty block self-collapsing: if a block has zero
                // content height, no padding, and no border, its own
                // top and bottom margins collapse into one margin.
                let is_empty = child.dimensions.content.height == 0.0
                    && child.dimensions.padding.vertical() == 0.0
                    && child.dimensions.border.vertical() == 0.0
                    && child.children.iter().all(LayoutBox::takes_no_space);

                if is_empty {
                    let self_collapsed = collapse_margins(
                        child.dimensions.margin.top,
                        child.dimensions.margin.bottom,
                    );
                    if has_clearance {
                        // (`<div style="clear:both"></div>`)
                        cursor_y = border_top;
                        prev_margin_bottom = self_collapsed;
                    } else {
                        // Empty block takes no vertical space beyond
                        // its collapsed margin.
                        prev_margin_bottom = collapse_margins(prev_margin_bottom, self_collapsed);
                    }
                } else {
                    // Advance cursor_y to this child's border-box
                    // bottom (not margin-box). Margin collapsing
                    // will be handled when positioning the next
                    // sibling.
                    let bb = child.dimensions.border_box();
                    cursor_y = bb.y + bb.height;
                    prev_margin_bottom = child.dimensions.margin.bottom;
                }
            },
            BoxType::Anonymous => {
                // Anonymous box wrapping inline content -- prevents
                // parent-child margin collapsing with later siblings.
                is_first_in_flow = false;

                child.dimensions.content.x = content_x;
                child.dimensions.content.y = cursor_y;
                child.dimensions.content.width = content_width;

                // Layout as inline formatting context.
                layout_inline(child, floats, measurer);

                cursor_y += child.dimensions.content.height;
                prev_margin_bottom = 0.0;
            },
            BoxType::Replaced(ref replaced) => {
                // Block-level replaced elements: `<hr>`, which stretches
                // to the containing width, and `display: block` images,
                // controls, ..., which keep their own size.
                let is_rule = matches!(replaced, ReplacedContent::HorizontalRule);
                resolve_edge_sizes(child, content_width);
                let pad_h = child.dimensions.padding.horizontal();
                let bdr_h = child.dimensions.border.horizontal();

                let child_margin_top = child.dimensions.margin.top;

                // Parent-first-child collapsing for replaced elements.
                let collapsed = if is_first_in_flow && can_collapse_top {
                    let parent_mt = parent.dimensions.margin.top;
                    parent.dimensions.margin.top = collapse_margins(parent_mt, child_margin_top);
                    child.dimensions.margin.top = 0.0;
                    0.0
                } else {
                    collapse_margins(prev_margin_bottom, child_margin_top)
                };
                is_first_in_flow = false;

                let mut border_top = cursor_y + collapsed;
                if let Some(clear_y) = clear_y {
                    border_top = border_top.max(clear_y);
                }
                if !is_rule {
                    place_replaced_block(
                        child,
                        floats,
                        border_top,
                        content_x,
                        content_width,
                        measurer,
                    );
                    let bb = child.dimensions.border_box();
                    cursor_y = bb.y + bb.height;
                    prev_margin_bottom = child.dimensions.margin.bottom;
                    continue;
                }
                // A rule stretches between the margins or the floats
                // beside it, whichever are closer.
                let (band_l, band_r) =
                    floats.band(border_top, 1.0, content_x, content_x + content_width);
                let border_left = band_l.max(content_x + child.dimensions.margin.left);
                let border_right =
                    band_r.min(content_x + content_width - child.dimensions.margin.right);

                child.dimensions.content.x =
                    border_left + child.dimensions.border.left + child.dimensions.padding.left;
                child.dimensions.content.y =
                    border_top + child.dimensions.border.top + child.dimensions.padding.top;

                // Width: stretch to container (like a block), minus
                // edges, unless it has one.
                let space = (border_right - border_left - pad_h - bdr_h).max(0.0);
                let edges = pad_h + bdr_h;
                let resolve = |size| content_limit(size, Some(content_width), edges, &child.style);
                let w = clamp_size(
                    resolve(child.style.width).unwrap_or(space),
                    resolve(child.style.min_width),
                    resolve(child.style.max_width),
                );
                child.dimensions.content.width = w;
                // Auto margins take what a narrower rule leaves.
                if child.style.margin_left_auto {
                    let free = (space - w).max(0.0);
                    let both = child.style.margin_right_auto;
                    child.dimensions.content.x += if both { free / 2.0 } else { free };
                }

                // Height: use explicit CSS height or intrinsic height.
                let h = match child.style.height {
                    Dimension::Px(h) => h,
                    _ => match child.style.aspect_ratio {
                        Some(ratio) if ratio > 0.0 => w / ratio,
                        _ => 2.0,
                    },
                };
                child.dimensions.content.height = h;

                let bb = child.dimensions.border_box();
                cursor_y = bb.y + bb.height;
                prev_margin_bottom = child.dimensions.margin.bottom;
            },
            _ => {
                // Inline-level boxes inside a block context should
                // have been wrapped in anonymous boxes. If we get here,
                // just skip.
            },
        }
    }

    // Parent-last-child bottom margin collapsing (CSS 2.1 §8.3.1):
    // When height is auto and no padding/border separates parent
    // from its last in-flow block child, their bottom margins
    // collapse. The child's bottom margin is absorbed into the
    // parent's.
    if can_collapse_bottom {
        let last_block = parent
            .children
            .iter()
            .rposition(|c| c.is_block_level() && !matches!(c.box_type, BoxType::Anonymous));
        if let Some(idx) = last_block {
            let child_mb = parent.children[idx].dimensions.margin.bottom;
            if child_mb > 0.0 {
                let parent_mb = parent.dimensions.margin.bottom;
                parent.dimensions.margin.bottom = collapse_margins(parent_mb, child_mb);
                parent.children[idx].dimensions.margin.bottom = 0.0;
            }
        }
    }
}

/// Place a float, already laid out, in its formatting context at or
/// below `top` in the containing block at `left`, `width` wide.
pub(crate) fn place_float(
    b: &mut LayoutBox,
    floats: &mut FloatContext,
    top: f32,
    left: f32,
    width: f32,
) {
    let margin_box = b.dimensions.margin_box();
    let side = match b.style.float {
        Float::Right => FloatSide::Right,
        _ => FloatSide::Left,
    };
    let top = ClearSide::of(b.style.clear).map_or(top, |side| top.max(floats.clear_y(side)));
    let rect = floats
        .place_float(side, margin_box.width, margin_box.height, top, left, width)
        .rect;
    let (dx, dy) = (rect.x - margin_box.x, rect.y - margin_box.y);
    if dx != 0.0 || dy != 0.0 {
        offset_descendant(b, dx, dy);
    }
}

/// Horizontal and vertical padding and border of a box, once resolved.
fn replaced_edges(b: &LayoutBox) -> (f32, f32) {
    let d = &b.dimensions;
    (
        d.padding.horizontal() + d.border.horizontal(),
        d.padding.vertical() + d.border.vertical(),
    )
}

fn is_form_control(content: &ReplacedContent) -> bool {
    matches!(
        content,
        ReplacedContent::TextInput { .. }
            | ReplacedContent::TextArea { .. }
            | ReplacedContent::SelectBox { .. }
            | ReplacedContent::SubmitButton { .. }
            | ReplacedContent::Checkbox { .. }
            | ReplacedContent::RadioButton { .. }
    )
}

/// Size a block-level image, control, ... (its edges must be resolved)
/// and place its border box at or below `border_top`, beside the floats.
#[inline(never)]
fn place_replaced_block(
    child: &mut LayoutBox,
    floats: &FloatContext,
    border_top: f32,
    content_x: f32,
    content_width: f32,
    measurer: &dyn TextMeasurer,
) {
    let BoxType::Replaced(replaced) = &child.box_type else {
        return;
    };
    let edges = replaced_edges(child);
    let (mut w, mut h) = super::inline::replaced_used_size(
        replaced,
        &child.style,
        Some(content_width),
        (None, None),
        edges,
    );
    if is_form_control(replaced) {
        // A control draws its own frame and insets its text by itself:
        // the box is all content.
        w += edges.0;
        h += edges.1;
        child.dimensions.padding = EdgeSizes::default();
        child.dimensions.border = EdgeSizes::default();
    }
    child.dimensions.content.width = w;
    child.dimensions.content.height = h;
    share_auto_margins(child, content_width);
    let slot = slot_beside_floats(
        child,
        floats,
        border_top,
        content_x,
        content_width,
        measurer,
    );
    let d = &mut child.dimensions;
    d.content.x = slot.left + d.border.left + d.padding.left;
    d.content.y = slot.y + d.border.top + d.padding.top;
}

/// Where a block goes: its border box's top left corner, and the
/// containing width it is laid out for.
struct Slot {
    y: f32,
    left: f32,
    containing_width: f32,
}

/// Find the place at or below `border_top` where `child`, which starts
/// its own formatting context, does not overlap any float. An `auto`
/// width shrinks to the space beside them; a box too wide for it moves
/// down.
///
/// Only the band at the box's top edge is considered, its height not
/// being known yet: a tall box beside two stacked floats takes its width
/// from the upper one.
#[inline(never)]
fn slot_beside_floats(
    child: &mut LayoutBox,
    floats: &FloatContext,
    border_top: f32,
    content_x: f32,
    content_width: f32,
    measurer: &dyn TextMeasurer,
) -> Slot {
    let content_right = content_x + content_width;
    // (`calculate_block_width` has run; `margin.left` includes a share of
    // the free space when it is auto.)
    let margin = child.dimensions.margin;
    let edges = child.dimensions.padding.horizontal() + child.dimensions.border.horizontal();
    let auto_width = child.style.width == Dimension::Auto
        && child.sizing.forced_width.is_none()
        && !matches!(child.box_type, BoxType::Replaced(_));
    let needed = if !auto_width {
        child.dimensions.content.width + edges
    } else if matches!(child.box_type, BoxType::TableWrapper) {
        intrinsic::content_widths(child, measurer).min + edges
    } else {
        edges.max(1.0)
    };
    let mut y = border_top;
    let (left, right) = loop {
        let (band_l, band_r) = floats.band(y, 1.0, content_x, content_right);
        let left = band_l.max(content_x + margin.left);
        let right = if auto_width {
            band_r.min(content_right - margin.right)
        } else {
            band_r
        };
        if right - left >= needed - FIT_EPSILON {
            break (left, right);
        }
        match floats.next_clear_y_after(y, 1.0) {
            Some(next) if next > y => y = next,
            // Nothing narrows the band any more: it overflows.
            _ => break (left, right),
        }
    };
    Slot {
        y,
        left,
        containing_width: if auto_width {
            // (Auto margins count as 0 when it is laid out again.)
            let declared = |v: f32, auto: bool| if auto { 0.0 } else { v };
            (right - left).max(0.0)
                + declared(margin.left, child.style.margin_left_auto)
                + declared(margin.right, child.style.margin_right_auto)
        } else {
            content_width
        },
    }
}

/// What bounds the content of a box that establishes a block formatting
/// context, besides its in-flow children.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ContentExtent {
    /// Lowest edge of the floats inside, which the box contains.
    pub float_bottom: Option<f32>,
    /// Where a `line-clamp` cut the content off.
    pub clamp_bottom: Option<f32>,
}

/// Calculate the height of a block-level box.
///
/// If `height` is explicit, use it. Otherwise, height is the distance
/// from the top of the content area to the bottom of the last child's
/// margin box. Percentage heights resolve against `containing_height`
/// when available. `extent` is that of a box that establishes a BFC.
pub(crate) fn calculate_block_height(
    layout_box: &mut LayoutBox,
    containing_height: Option<f32>,
    extent: ContentExtent,
) {
    let is_border_box = layout_box.style.box_sizing == BoxSizing::BorderBox;
    let pad_v = layout_box.dimensions.padding.vertical();
    let bdr_v = layout_box.dimensions.border.vertical();

    if let Some(h) = layout_box.sizing.forced_height {
        layout_box.dimensions.content.height = h;
    } else {
        match layout_box.style.height {
            Dimension::Px(h) => {
                let content_h = if is_border_box {
                    (h - pad_v - bdr_v).max(0.0)
                } else {
                    h
                };
                layout_box.dimensions.content.height = content_h;
            },
            Dimension::Percent(pct) => {
                if let Some(ch) = containing_height {
                    let declared_h = ch * (pct / 100.0);
                    let content_h = if is_border_box {
                        (declared_h - pad_v - bdr_v).max(0.0)
                    } else {
                        declared_h
                    };
                    layout_box.dimensions.content.height = content_h;
                } else {
                    // No definite containing height: treat as auto (CSS spec).
                    calculate_auto_height(layout_box, extent);
                }
            },
            Dimension::Auto
            | Dimension::MinContent
            | Dimension::MaxContent
            | Dimension::FitContent => {
                // Use `aspect-ratio` to derive height from width when
                // height is auto, matching the CSS Box Sizing Level 4
                // rule that `aspect-ratio` applies to non-replaced blocks
                // whose width is definite. Only honor the ratio when the
                // author explicitly set a width — with `width: auto` the
                // block fills its containing block and we'd rather let
                // content drive the height.
                if let Some(ratio) = layout_box.style.aspect_ratio
                    && ratio > 0.0
                    && !matches!(layout_box.style.width, Dimension::Auto)
                {
                    let content_w = layout_box.dimensions.content.width;
                    let derived = content_w / ratio;
                    let content_h = if is_border_box {
                        (derived - pad_v - bdr_v).max(0.0)
                    } else {
                        derived.max(0.0)
                    };
                    layout_box.dimensions.content.height = content_h;
                } else {
                    calculate_auto_height(layout_box, extent);
                }
            },
        }
    }

    // Apply min-height / max-height constraints.
    let limit = |l| content_limit(l, containing_height, pad_v + bdr_v, &layout_box.style);
    let (min, max) = (
        limit(layout_box.style.min_height),
        limit(layout_box.style.max_height),
    );
    let h = &mut layout_box.dimensions.content.height;
    *h = clamp_size(*h, min, max);
}

/// Compute auto height from the space the in-flow children occupy.
/// Floats stick out of the box unless it establishes a BFC: then `extent`
/// has their lowest edge.
pub(crate) fn calculate_auto_height(layout_box: &mut LayoutBox, extent: ContentExtent) {
    let content_top = layout_box.dimensions.content.y;
    let mut bottom = extent
        .float_bottom
        .map_or(content_top, |b| b.max(content_top));

    for child in &layout_box.children {
        if child.takes_no_space() {
            continue;
        }
        let child_mb = child.dimensions.margin_box();
        let child_bottom = child_mb.y + child_mb.height;
        if child_bottom > bottom {
            bottom = child_bottom;
        }
    }

    if let Some(clamp_bottom) = extent.clamp_bottom {
        bottom = bottom.min(clamp_bottom);
    }
    layout_box.dimensions.content.height = (bottom - content_top).max(0.0);
}

// -------------------------------------------------------------------
// Margin collapsing
// -------------------------------------------------------------------

/// Collapse adjacent vertical margins between siblings.
///
/// - If both are positive: use the larger one.
/// - If one is negative: sum them.
/// - If both are negative: use the more negative one (min).
///
/// Returns the effective vertical gap to insert between the previous
/// sibling's bottom and the current sibling's top.
pub fn collapse_margins(prev_bottom: f32, next_top: f32) -> f32 {
    if prev_bottom >= 0.0 && next_top >= 0.0 {
        prev_bottom.max(next_top)
    } else if prev_bottom < 0.0 && next_top < 0.0 {
        prev_bottom.min(next_top)
    } else {
        prev_bottom + next_top
    }
}
