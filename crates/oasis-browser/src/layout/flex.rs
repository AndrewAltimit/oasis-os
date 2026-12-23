//! CSS Flexbox layout algorithm.
//!
//! Implements CSS Flexible Box Layout (Level 1) for the OASIS browser
//! engine: `flex-direction`, `flex-wrap`, `justify-content`,
//! `align-items` / `align-self`,
//! `align-content`, `flex-grow` / `-shrink` / `-basis`, `order`, `gap`,
//! auto margins on both axes, `min-` / `max-` sizes and the automatic
//! minimum size.
//!
//! ## Algorithm phases
//!
//! 1. **Resolve base sizes** -- Each item's flex base size comes from
//!    `flex-basis`, `width` / `height` or its content, its limits from
//!    `min-` / `max-` sizes. An item with `min-width: auto` (or `-height`)
//!    is never flexed below its min-content size (§4.5).
//!
//! 2. **Split into flex lines** -- When `flex-wrap` is enabled, items
//!    are distributed across lines so that each line does not exceed
//!    the container's main size.
//!
//! 3. **Resolve flexible lengths** -- Free space (or deficit) on each
//!    line is distributed among items by their `flex-grow` /
//!    `flex-shrink` factors, freezing items at their limits (§9.7).
//!
//! 4. **Lay out, size lines, stretch** -- Items are laid out at their
//!    main size, each line is as large as its largest item on the cross
//!    axis, and `stretch` items with an auto cross size grow to it.
//!
//! 5. **Position items** -- Items are placed along the main axis
//!    according to `justify-content` (and reversed if `*-reverse`),
//!    then aligned on the cross axis.
//!
//! In a *multi-line column* container the items are first laid out as wide
//! as their content, and again at the width of their line. Containers
//! nested too deep ([`RetryGuard`]) skip that, for it doubles the work per
//! level: their items are as wide as the container.

use super::block::{
    ContentExtent, TextMeasurer, calculate_block_height, clamp_size, content_limit, frame_control,
    is_out_of_flow, layout_contained, offset_descendant, place_out_of_flow, resolve_edge_sizes,
};
use super::box_model::*;
use super::intrinsic::{self, PassGuard, RetryGuard, current_pass};
use crate::css::values::{
    AlignContent, AlignItems, AlignSelf, BoxSizing, Dimension, FlexDirection, FlexWrap,
    JustifyContent, Overflow,
};

// -------------------------------------------------------------------
// Item layout, shared with the grid algorithm
// -------------------------------------------------------------------

/// Lay out a flex or grid item at a content-box `width` and, when it is
/// stretched or flexed, `height`, unless its last layout in this pass was
/// for the same sizes.
///
/// An item may be laid out twice: at its content height, to size its
/// line or row, and again at the height it is given. Doing both at every
/// level of nested containers would double the work per level; skipping
/// repeats (here and in [`auto_height`]) keeps it to one layout of each
/// kind per level.
pub(super) fn layout_item(
    child: &mut LayoutBox,
    containing_width: f32,
    width: f32,
    height: Option<f32>,
    measurer: &dyn TextMeasurer,
) {
    let _pass = PassGuard::enter();
    let constraint = ItemConstraint {
        containing_width,
        width,
        height,
    };
    let key = Some((current_pass(), constraint));
    if child.sizing.laid_out == key {
        return;
    }
    let same_content = child.sizing.laid_out.is_some_and(|(pass, c)| {
        pass == current_pass() && c.width == width && c.containing_width == containing_width
    });
    child.sizing.forced_width = Some(width);
    child.sizing.forced_height = height;
    child.sizing.laid_out = key;
    if same_content && !height_affects_content(child) {
        // Same lines, same children: only the box itself changes height.
        if height.is_some() {
            calculate_block_height(child, None, ContentExtent::default());
            return;
        }
        if let Some(auto) = child.sizing.auto_height
            && auto.constraint == constraint
            && auto.pass == current_pass()
        {
            child.dimensions.content.height = auto.used;
            return;
        }
    }
    child.dimensions.content.x = 0.0;
    child.dimensions.content.y = 0.0;
    layout_contained(child, containing_width, measurer);
    if height.is_none() {
        let content = child
            .children
            .iter()
            .filter(|c| !is_out_of_flow(c))
            .map(|c| {
                let mb = c.dimensions.margin_box();
                mb.y + mb.height
            })
            .fold(0.0f32, f32::max);
        let used = child.dimensions.content.height;
        child.sizing.auto_height = Some(AutoHeight {
            pass: current_pass(),
            constraint,
            used,
            content: if child.children.is_empty() {
                used
            } else {
                content
            },
        });
    }
}

/// Whether the layout *inside* `item` depends on the height it is given
/// (other boxes just end higher or lower).
fn height_affects_content(item: &LayoutBox) -> bool {
    matches!(
        item.box_type,
        BoxType::Flex | BoxType::Grid | BoxType::Replaced(_)
    )
}

/// The item's height at `width` when its content decides it. Known from
/// an earlier layout in this pass, or found by laying it out.
fn auto_height(
    child: &mut LayoutBox,
    containing_width: f32,
    width: f32,
    measurer: &dyn TextMeasurer,
) -> AutoHeight {
    let constraint = ItemConstraint {
        containing_width,
        width,
        height: None,
    };
    let known = |child: &LayoutBox| {
        child
            .sizing
            .auto_height
            .filter(|a| a.pass == current_pass() && a.constraint == constraint)
    };
    if let Some(known) = known(child) {
        return known;
    }
    // (A layout at the same constraint that skipped the height.)
    child.sizing.laid_out = None;
    layout_item(child, containing_width, width, None, measurer);
    known(child).unwrap_or(AutoHeight {
        pass: current_pass(),
        constraint,
        used: child.dimensions.content.height,
        content: child.dimensions.content.height,
    })
}

/// The `(min, max)` content-box limits of an item's `min-` / `max-`
/// width or height (`None`: no limit; the automatic minimum is the
/// caller's).
pub(super) fn item_limits(
    child: &LayoutBox,
    horizontal: bool,
    basis: Option<f32>,
) -> (Option<f32>, Option<f32>) {
    let (s, d) = (&child.style, &child.dimensions);
    let (min, max, edges) = if horizontal {
        let edges = d.padding.horizontal() + d.border.horizontal();
        (s.min_width, s.max_width, edges)
    } else {
        let edges = d.padding.vertical() + d.border.vertical();
        (s.min_height, s.max_height, edges)
    };
    (
        content_limit(min, basis, edges, s),
        content_limit(max, basis, edges, s),
    )
}

/// A declared size in content-box px; `None` for `auto`, the content
/// keywords and percentages without a `basis`.
pub(super) fn definite_size(
    child: &LayoutBox,
    size: Dimension,
    horizontal: bool,
    basis: Option<f32>,
) -> Option<f32> {
    let px = match size {
        Dimension::Px(px) => px,
        Dimension::Percent(p) => basis? * p / 100.0,
        _ => return None,
    };
    let d = &child.dimensions;
    let edges = if child.style.box_sizing != BoxSizing::BorderBox {
        0.0
    } else if horizontal {
        d.padding.horizontal() + d.border.horizontal()
    } else {
        d.padding.vertical() + d.border.vertical()
    };
    Some((px - edges).max(0.0))
}

/// Content width of an item that does not stretch: its `width`, else
/// shrunk to fit `available` (its margin box's space), within its limits.
pub(super) fn unstretched_width(
    child: &mut LayoutBox,
    available: f32,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let (min, max) = item_limits(child, true, Some(available));
    let width = match definite_size(child, child.style.width, true, Some(available)) {
        Some(w) => w,
        None => {
            let space = (available - outer_edges(child, true)).max(0.0);
            match child.style.width {
                Dimension::MinContent => intrinsic::content_widths(child, measurer).min,
                Dimension::MaxContent => intrinsic::content_widths(child, measurer).max,
                _ => intrinsic::fit_content(child, space, measurer),
            }
        },
    };
    clamp_size(width, min, max)
}

/// An item's margins (auto ones count as `0`), border and padding on one
/// axis.
pub(super) fn outer_edges(child: &LayoutBox, horizontal: bool) -> f32 {
    let d = &child.dimensions;
    if horizontal {
        d.margin.horizontal() + d.border.horizontal() + d.padding.horizontal()
    } else {
        d.margin.vertical() + d.border.vertical() + d.padding.vertical()
    }
}

/// `(start, end)` auto margins on one axis.
pub(super) fn auto_margins(child: &LayoutBox, horizontal: bool) -> (bool, bool) {
    let s = &child.style;
    if horizontal {
        (s.margin_left_auto, s.margin_right_auto)
    } else {
        (s.margin_top_auto, s.margin_bottom_auto)
    }
}

/// Move a laid-out item so its margin box's corner is at `(x, y)`.
pub(super) fn place_item(child: &mut LayoutBox, x: f32, y: f32) {
    let d = &child.dimensions;
    let dx = x + d.margin.left + d.border.left + d.padding.left - d.content.x;
    let dy = y + d.margin.top + d.border.top + d.padding.top - d.content.y;
    offset_descendant(child, dx, dy);
    frame_control(child);
}

/// Offset of an item in `free` space on an axis where it has auto
/// margins (they take the space before any alignment does); `None`
/// without them.
pub(super) fn auto_margin_offset((start, end): (bool, bool), free: f32) -> Option<f32> {
    let free = free.max(0.0);
    match (start, end) {
        (true, true) => Some(free / 2.0),
        (true, false) => Some(free),
        (false, true) => Some(0.0),
        (false, false) => None,
    }
}

// -------------------------------------------------------------------
// Flex layout
// -------------------------------------------------------------------

/// How far a laid-out row item reaches above and below the baseline it is
/// aligned by; `None` when it is not aligned by one (§8.3).
fn baseline_reach(child: &LayoutBox, align: AlignItems) -> Option<(f32, f32)> {
    if resolve_align_self(child.style.align_self, align) != AlignItems::Baseline
        || auto_margins(child, false) != (false, false)
    {
        return None;
    }
    let (margin, border) = (child.dimensions.margin_box(), child.dimensions.border_box());
    // (Without a line of text, the bottom border edge is the baseline.)
    let y = super::inline::baseline(child, false).unwrap_or(border.y + border.height);
    Some((y - margin.y, margin.y + margin.height - y))
}

/// Lay out a flex container and all its children.
///
/// The flex container's `content.x`, `content.y`, and `content.width`
/// must already be set by the caller (`content.x/y` is the content-box
/// origin, inside the container's padding). This function resolves
/// flex item sizes, distributes free space, and positions children
/// according to the container's flex properties.
///
/// Row items need no layout to be sized: base sizes and minimums come
/// from styles and cached intrinsic widths (`layout::intrinsic`). Items
/// are laid out through [`layout_item`], which bounds the repeats that
/// content-sized heights need. Positioning then translates the laid-out
/// subtree.
#[inline(never)]
pub fn layout_flex(container: &mut LayoutBox, _containing_width: f32, measurer: &dyn TextMeasurer) {
    let direction = container.style.flex_direction;
    let justify = container.style.justify_content;
    let align = container.style.align_items;
    let align_content = container.style.align_content;
    let wrap = container.style.flex_wrap;
    let gap = container.style.gap;

    let content_width = container.dimensions.content.width;
    let content_x = container.dimensions.content.x;
    let content_y = container.dimensions.content.y;

    let is_row = matches!(direction, FlexDirection::Row | FlexDirection::RowReverse);
    let is_reverse = matches!(
        direction,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    );
    let definite_height = container.definite_content_height();
    // An auto-height container still has limits: `min-height: 100vh`
    // gives a column free space to share, and a row's line its height.
    let (min_height, max_height) = item_limits(container, false, None);
    // The main size free space is measured against: the content width
    // for rows; for columns only an explicit height (otherwise it is as
    // tall as its items, within its limits).
    let definite_main = if is_row {
        Some(content_width)
    } else {
        definite_height
    };

    // Whether the lines of a column are sized by their content.
    let wrapping = (!is_row && wrap != FlexWrap::NoWrap && definite_main.is_some())
        .then(RetryGuard::enter)
        .flatten();

    // -- Phase 1: Resolve each child's base size and limits --------------
    let mut items: Vec<FlexItem> = Vec::with_capacity(container.children.len());
    for (i, child) in container.children.iter_mut().enumerate() {
        if is_out_of_flow(child) {
            place_out_of_flow(child, content_x, content_y);
            continue;
        }
        resolve_edge_sizes(child, content_width);
        clear_auto_margins(child);
        items.push(if is_row {
            row_item(i, child, content_width, measurer)
        } else {
            let main = definite_height.or(min_height).or(max_height);
            column_item(
                i,
                child,
                align,
                content_width,
                definite_height,
                main,
                wrapping.is_some(),
                measurer,
            )
        });
    }

    // Sort by CSS `order` property (stable sort preserves DOM order for ties).
    items.sort_by_key(|item| item.order);

    // -- Phase 2: Split items into flex lines ----------------------------
    let lines = match definite_main {
        Some(main_size) => split_into_lines(&items, main_size, gap, wrap),
        None if items.is_empty() => Vec::new(),
        None => vec![items.iter().collect()],
    };

    // -- Phase 3: Resolve flexible lengths per line ----------------------
    // The resolved content-box main size of each item, plus the main
    // size each line is justified within.
    let resolved_lines: Vec<(f32, Vec<(&FlexItem, f32)>)> = lines
        .iter()
        .map(|line| {
            let line_main = definite_main
                .unwrap_or_else(|| clamp_size(line_outer_main(line, gap), min_height, max_height));
            (line_main, resolve_flex_line(line, line_main, gap))
        })
        .collect();

    // -- Phase 4a: Lay items out at their resolved main size -------------
    // A single-line row with a definite height gives its line that whole
    // height, so stretched items are laid out once, at it.
    let single_line = wrap == FlexWrap::NoWrap || !is_row && wrapping.is_none();
    let known_cross = match (is_row, single_line) {
        (true, true) => definite_height,
        (false, true) => Some(content_width),
        (false, false) => None,
        (true, false) => None,
    };
    for (_, line) in &resolved_lines {
        for &(item, main) in line {
            let child = &mut container.children[item.index];
            if is_row {
                let height =
                    known_cross.and_then(|c| cross_height(child, align, c, definite_height));
                layout_item(child, content_width, main, height, measurer);
            } else {
                let auto = auto_height(child, content_width, item.cross, measurer);
                let height = ((main - auto.used).abs() > 0.01).then_some(main);
                layout_item(child, content_width, item.cross, height, measurer);
            }
        }
    }

    // -- Phase 4b: Cross sizes from the final layouts --------------------
    let cross_of = |child: &LayoutBox| {
        let mb = child.dimensions.margin_box();
        if is_row { mb.height } else { mb.width }
    };
    // The largest reach above the baseline on each line.
    let mut line_baselines = vec![0.0f32; resolved_lines.len()];
    let mut line_cross_sizes: Vec<f32> = resolved_lines
        .iter()
        .zip(&mut line_baselines)
        .map(|((_, line), line_above)| {
            let mut line_below = 0.0f32;
            for (item, _) in line.iter().filter(|_| is_row) {
                if let Some((above, below)) = baseline_reach(&container.children[item.index], align)
                {
                    *line_above = line_above.max(above);
                    line_below = line_below.max(below);
                }
            }
            let largest = line
                .iter()
                .map(|(item, _)| cross_of(&container.children[item.index]))
                .fold(*line_above + line_below, f32::max);
            match known_cross {
                Some(cross) => cross,
                _ if single_line && is_row => clamp_size(largest, min_height, max_height),
                _ => largest,
            }
        })
        .collect();
    let n_lines = resolved_lines.len();
    let total_line_gaps = gap * n_lines.saturating_sub(1) as f32;
    let used_line_cross = line_cross_sizes.iter().sum::<f32>() + total_line_gaps;
    let container_cross = if is_row {
        definite_height.unwrap_or_else(|| clamp_size(used_line_cross, min_height, max_height))
    } else {
        content_width
    };
    let mut free_cross = (container_cross - used_line_cross).max(0.0);
    if !single_line && align_content == AlignContent::Stretch && n_lines > 0 {
        let share = free_cross / n_lines as f32;
        for cross in &mut line_cross_sizes {
            *cross += share;
        }
        free_cross = 0.0;
    }

    // -- Phase 4c: Stretch items to their line ---------------------------
    // (Those of a single-line column got their width before their height
    // was measured.)
    if !single_line && !is_row {
        for ((_, line), &line_cross) in resolved_lines.iter().zip(&line_cross_sizes) {
            for &(item, main) in line {
                let child = &mut container.children[item.index];
                if stretches_width(child, align) {
                    let width = stretched_width(child, line_cross, content_width);
                    if (width - child.dimensions.content.width).abs() > 0.01 {
                        layout_item(child, content_width, width, Some(main), measurer);
                    }
                }
            }
        }
    }
    if is_row {
        for ((_, line), &line_cross) in resolved_lines.iter().zip(&line_cross_sizes) {
            for &(item, main) in line {
                let child = &mut container.children[item.index];
                if let Some(h) = cross_height(child, align, line_cross, definite_height)
                    && (h - child.dimensions.content.height).abs() > 0.01
                {
                    layout_item(child, content_width, main, Some(h), measurer);
                }
            }
        }
    }

    let (mut cross_offset, cross_inter) = compute_align_content(align_content, free_cross, n_lines);

    // -- Phase 5: Position items (translate the laid-out subtrees) -------
    let mut used_main = 0.0f32;
    for (((line_main, resolved_line), &line_cross), &line_above) in resolved_lines
        .iter()
        .zip(&line_cross_sizes)
        .zip(&line_baselines)
    {
        let n = resolved_line.len();
        let total_gaps = if n > 1 { gap * (n as f32 - 1.0) } else { 0.0 };
        let total_main: f32 = resolved_line
            .iter()
            .map(|(item, main)| main + item.edges)
            .sum::<f32>()
            + total_gaps;
        used_main = used_main.max(total_main);
        let free_space = (line_main - total_main).max(0.0);

        let (mut main_offset, inter_gap) =
            compute_justification(justify, free_space, n, is_reverse);
        let order: Vec<usize> = if is_reverse {
            (0..n).rev().collect()
        } else {
            (0..n).collect()
        };

        // Auto margins on the main axis absorb free space before
        // justify-content (CSS Flexbox 8.1).
        let total_auto: usize = resolved_line
            .iter()
            .map(|(item, _)| {
                let (s, e) = auto_margins(&container.children[item.index], is_row);
                usize::from(s) + usize::from(e)
            })
            .sum();
        let auto_absorbs = total_auto > 0 && free_space > 0.0;
        let per_auto = if auto_absorbs {
            main_offset = 0.0;
            free_space / total_auto as f32
        } else {
            0.0
        };
        let inter_gap = if auto_absorbs { 0.0 } else { inter_gap };

        for (seq, &idx) in order.iter().enumerate() {
            let (item, main) = resolved_line[idx];
            let child = &mut container.children[item.index];
            let (auto_start, auto_end) = auto_margins(child, is_row);
            main_offset += if auto_start { per_auto } else { 0.0 };

            let free = line_cross - cross_of(child);
            let in_line = match baseline_reach(child, align) {
                Some((above, _)) if is_row => line_above - above,
                _ => auto_margin_offset(auto_margins(child, !is_row), free).unwrap_or_else(|| {
                    compute_cross_alignment(resolve_align_self(child.style.align_self, align), free)
                }),
            };
            let cross_pos = cross_offset + in_line;

            if is_row {
                place_item(child, content_x + main_offset, content_y + cross_pos);
            } else {
                place_item(child, content_x + cross_pos, content_y + main_offset);
            }

            main_offset += main + item.edges + if auto_end { per_auto } else { 0.0 };
            if seq + 1 < n {
                main_offset += gap + inter_gap;
            }
        }

        cross_offset += line_cross + gap + cross_inter;
    }

    // -- Phase 6: Container height ---------------------------------------
    // Only an auto height is content-sized: rows stack their lines'
    // cross sizes, columns are as tall as their items, both within the
    // container's limits. (The caller resolves explicit heights.)
    if container.has_auto_height() {
        let content = if is_row { container_cross } else { used_main };
        container.dimensions.content.height = clamp_size(content, min_height, max_height);
    }
}

// -------------------------------------------------------------------
// Internal helpers
// -------------------------------------------------------------------

/// A flex item's main-axis sizes, content-box.
struct FlexItem {
    index: usize,
    order: i32,
    grow: f32,
    shrink: f32,
    /// Flex base size.
    base: f32,
    /// Lower limit: `min-` size, or the automatic minimum.
    min: f32,
    /// Upper limit (`max-` size).
    max: Option<f32>,
    /// Main-axis margins, border and padding.
    edges: f32,
    /// Content width of a column item.
    cross: f32,
}

impl FlexItem {
    fn clamp(&self, size: f32) -> f32 {
        clamp_size(size, Some(self.min), self.max)
    }

    /// Hypothetical outer (margin-box) main size.
    fn outer(&self) -> f32 {
        self.clamp(self.base) + self.edges
    }
}

/// Auto margins are free space for the container to hand out, never part
/// of the item's size.
pub(super) fn clear_auto_margins(child: &mut LayoutBox) {
    let s = &child.style;
    let m = &mut child.dimensions.margin;
    for (auto, side) in [
        (s.margin_top_auto, &mut m.top),
        (s.margin_right_auto, &mut m.right),
        (s.margin_bottom_auto, &mut m.bottom),
        (s.margin_left_auto, &mut m.left),
    ] {
        if auto {
            *side = 0.0;
        }
    }
}

/// Sizes of a row item, from its style and intrinsic widths.
fn row_item(
    index: usize,
    child: &mut LayoutBox,
    main_size: f32,
    measurer: &dyn TextMeasurer,
) -> FlexItem {
    let specified = definite_size(child, child.style.width, true, Some(main_size));
    let base = definite_size(child, child.style.flex_basis, true, Some(main_size)).or(specified);
    let (min, max) = item_limits(child, true, Some(main_size));
    let base = base.unwrap_or_else(|| {
        let content = intrinsic::content_widths(child, measurer);
        match child.style.width {
            Dimension::MinContent => content.min,
            _ => content.max,
        }
    });
    let min = min.unwrap_or_else(|| {
        if child.style.overflow != Overflow::Visible {
            return 0.0;
        }
        let content = min_content_suggestion(child, measurer);
        clamp_size(specified.map_or(content, |s| s.min(content)), None, max)
    });
    FlexItem {
        index,
        order: child.style.order,
        grow: child.style.flex_grow,
        shrink: child.style.flex_shrink,
        base,
        min,
        max,
        edges: outer_edges(child, true),
        cross: 0.0,
    }
}

/// The content-based minimum width of an item. An image with a
/// percentage limit (`max-width: 100%`) is meant to shrink.
fn min_content_suggestion(child: &mut LayoutBox, measurer: &dyn TextMeasurer) -> f32 {
    if matches!(child.box_type, BoxType::Replaced(_))
        && matches!(child.style.max_width, Dimension::Percent(_))
    {
        return 0.0;
    }
    intrinsic::content_widths(child, measurer).min
}

/// Sizes of a column item, whose content height takes a layout at its
/// final width. `definite_height` is the container's height; `main` any
/// height its items may be flexed to. In a `wrapping` container it is as
/// wide as its content for now (§9.2).
#[allow(clippy::too_many_arguments)]
fn column_item(
    index: usize,
    child: &mut LayoutBox,
    align: AlignItems,
    content_width: f32,
    definite_height: Option<f32>,
    main: Option<f32>,
    wrapping: bool,
    measurer: &dyn TextMeasurer,
) -> FlexItem {
    let cross = if !wrapping && stretches_width(child, align) {
        stretched_width(child, content_width, content_width)
    } else {
        unstretched_width(child, content_width, measurer)
    };

    // Percentages resolve against the container's height. Without one a
    // column's items are content-sized whatever their basis: it is as
    // tall as their content, which `flex-basis: 0` must not collapse.
    let specified = definite_size(child, child.style.height, false, definite_height);
    let basis = definite_height
        .and_then(|h| definite_size(child, child.style.flex_basis, false, Some(h)).or(specified));
    let (min, max) = item_limits(child, false, definite_height);
    let base = match basis {
        Some(basis) => basis,
        None => auto_height(child, content_width, cross, measurer).used,
    };
    let min = min.unwrap_or_else(|| {
        // The automatic minimum only matters when there is a height to
        // shrink into.
        if main.is_none() || child.style.overflow != Overflow::Visible {
            return 0.0;
        }
        let auto = auto_height(child, content_width, cross, measurer);
        clamp_size(
            specified.map_or(auto.content, |s| s.min(auto.content)),
            None,
            max,
        )
    });
    FlexItem {
        index,
        order: child.style.order,
        grow: child.style.flex_grow,
        shrink: child.style.flex_shrink,
        base,
        min,
        max,
        edges: outer_edges(child, false),
        cross,
    }
}

/// Whether a column item is as wide as its line.
fn stretches_width(child: &LayoutBox, align: AlignItems) -> bool {
    resolve_align_self(child.style.align_self, align) == AlignItems::Stretch
        && child.style.width == Dimension::Auto
        && auto_margins(child, true) == (false, false)
}

/// Content width of a column item stretched to a line `line_cross` wide.
fn stretched_width(child: &LayoutBox, line_cross: f32, content_width: f32) -> f32 {
    let (min, max) = item_limits(child, true, Some(content_width));
    clamp_size((line_cross - outer_edges(child, true)).max(0.0), min, max)
}

/// Content height a row item is stretched to in a line `line_cross`
/// tall: `None` unless it aligns `stretch`, its height is auto and it
/// has no auto margins to take the space instead.
///
/// A percentage height is resolved against `basis`, the height of the
/// item's containing block when that is definite.
pub(super) fn cross_height(
    child: &LayoutBox,
    align: AlignItems,
    line_cross: f32,
    basis: Option<f32>,
) -> Option<f32> {
    let (min, max) = item_limits(child, false, basis);
    if let Dimension::Percent(_) = child.style.height
        && let Some(h) = definite_size(child, child.style.height, false, basis)
    {
        return Some(clamp_size(h, min, max));
    }
    if resolve_align_self(child.style.align_self, align) != AlignItems::Stretch
        || !matches!(child.style.height, Dimension::Auto | Dimension::Percent(_))
        || auto_margins(child, false) != (false, false)
    {
        return None;
    }
    let fill = (line_cross - outer_edges(child, false)).max(0.0);
    Some(clamp_size(fill, min, max))
}

/// Sum of a line's hypothetical outer main sizes plus its gaps.
fn line_outer_main(line: &[&FlexItem], gap: f32) -> f32 {
    let gaps = gap * line.len().saturating_sub(1) as f32;
    line.iter().map(|item| item.outer()).sum::<f32>() + gaps
}

/// Split flex items into lines based on wrap mode and available main size.
fn split_into_lines(
    items: &[FlexItem],
    main_size: f32,
    gap: f32,
    wrap: FlexWrap,
) -> Vec<Vec<&FlexItem>> {
    if items.is_empty() {
        return vec![];
    }

    if matches!(wrap, FlexWrap::NoWrap) {
        // Single line.
        return vec![items.iter().collect()];
    }

    let mut lines: Vec<Vec<&FlexItem>> = Vec::new();
    let mut current_line: Vec<&FlexItem> = Vec::new();
    let mut line_main: f32 = 0.0;

    for item in items {
        let item_main = item.outer();
        let needed = if current_line.is_empty() {
            item_main
        } else {
            item_main + gap
        };

        // (Slack for sizes that add up only before rounding: `33.33%` x 3.)
        if !current_line.is_empty() && line_main + needed > main_size + 0.05 {
            lines.push(std::mem::take(&mut current_line));
            line_main = 0.0;
        }

        if !current_line.is_empty() {
            line_main += gap;
        }
        line_main += item_main;
        current_line.push(item);
    }

    if !current_line.is_empty() {
        lines.push(current_line);
    }

    if matches!(wrap, FlexWrap::WrapReverse) {
        lines.reverse();
    }

    lines
}

/// Resolve flexible lengths for a single flex line (CSS Flexbox §9.7).
///
/// Returns each item with its content-box main size.
fn resolve_flex_line<'a>(
    line: &[&'a FlexItem],
    main_size: f32,
    gap: f32,
) -> Vec<(&'a FlexItem, f32)> {
    let gaps = gap * line.len().saturating_sub(1) as f32;
    let growing = line_outer_main(line, gap) < main_size;
    let factor = |item: &FlexItem| {
        let f = if growing { item.grow } else { item.shrink };
        f.max(0.0)
    };
    // An item is frozen at its hypothetical size when it cannot flex
    // that way.
    let mut sizes: Vec<(&FlexItem, f32, bool)> = line
        .iter()
        .map(|&item| {
            let hypothetical = item.clamp(item.base);
            let inflexible = factor(item) == 0.0
                || if growing {
                    item.base > hypothetical
                } else {
                    item.base < hypothetical
                };
            (item, hypothetical, inflexible)
        })
        .collect();

    // Free space with unfrozen items at their base size.
    let free_space = |sizes: &[(&FlexItem, f32, bool)]| {
        let used: f32 = sizes
            .iter()
            .map(|(item, size, frozen)| item.edges + if *frozen { *size } else { item.base })
            .sum();
        main_size - gaps - used
    };
    let initial_free = free_space(&sizes);

    // Each round freezes at least one item.
    while sizes.iter().any(|s| !s.2) {
        let mut free = free_space(&sizes);
        let unfrozen = || sizes.iter().filter(|s| !s.2).map(|s| s.0);
        // Factors summing to less than 1 take only that share.
        let factors: f32 = unfrozen().map(factor).sum();
        if factors < 1.0 && (initial_free * factors).abs() < free.abs() {
            free = initial_free * factors;
        }
        // Shrinking is weighted by the base size.
        let weight = |item: &FlexItem| {
            if growing {
                factor(item)
            } else {
                factor(item) * item.base
            }
        };
        let total: f32 = unfrozen().map(weight).sum();
        let mut violation = 0.0f32;
        let targets: Vec<(f32, f32)> = sizes
            .iter()
            .map(|(item, size, frozen)| {
                if *frozen {
                    return (*size, 0.0);
                }
                let share = if total > 0.0 && total.is_finite() {
                    free * (weight(item) / total)
                } else {
                    0.0
                };
                let target = item.base + share;
                let clamped = item.clamp(target.max(0.0));
                violation += clamped - target;
                (clamped, clamped - target)
            })
            .collect();
        for (entry, (size, diff)) in sizes.iter_mut().zip(targets) {
            if entry.2 {
                continue;
            }
            entry.1 = size;
            // All of them when the clamping evens out (or is not a
            // number), else those clamped the way the total went.
            entry.2 = if violation > 0.0 {
                diff > 0.0
            } else if violation < 0.0 {
                diff < 0.0
            } else {
                true
            };
        }
    }
    sizes
        .into_iter()
        .map(|(item, size, _)| (item, size))
        .collect()
}

/// Compute the starting main-axis offset and extra inter-item spacing
/// from the `justify-content` value.
pub(super) fn compute_justification(
    justify: JustifyContent,
    free_space: f32,
    count: usize,
    is_reverse: bool,
) -> (f32, f32) {
    if count == 0 {
        return (0.0, 0.0);
    }
    let (start, spacing) = match justify {
        JustifyContent::FlexStart => {
            if is_reverse {
                (free_space, 0.0)
            } else {
                (0.0, 0.0)
            }
        },
        JustifyContent::FlexEnd => {
            if is_reverse {
                (0.0, 0.0)
            } else {
                (free_space, 0.0)
            }
        },
        JustifyContent::Center => (free_space / 2.0, 0.0),
        JustifyContent::SpaceBetween => {
            if count <= 1 {
                (0.0, 0.0)
            } else {
                (0.0, free_space / (count as f32 - 1.0))
            }
        },
        JustifyContent::SpaceAround => {
            let per = free_space / count as f32;
            (per / 2.0, per)
        },
        JustifyContent::SpaceEvenly => {
            let per = free_space / (count as f32 + 1.0);
            (per, per)
        },
    };
    (start, spacing)
}

/// Compute an item's cross-axis offset in its line, given the space it
/// leaves `free` there.
pub(super) fn compute_cross_alignment(align: AlignItems, free: f32) -> f32 {
    match align {
        AlignItems::FlexStart | AlignItems::Baseline | AlignItems::Stretch => 0.0,
        AlignItems::FlexEnd => free,
        AlignItems::Center => free / 2.0,
    }
}

/// Compute cross-axis line distribution from `align-content`.
///
/// Returns `(initial_offset, inter_line_spacing)` similar to `compute_justification`.
pub(super) fn compute_align_content(
    align_content: AlignContent,
    free_space: f32,
    count: usize,
) -> (f32, f32) {
    if count == 0 || free_space <= 0.0 {
        return (0.0, 0.0);
    }
    match align_content {
        AlignContent::FlexStart | AlignContent::Stretch => (0.0, 0.0),
        AlignContent::FlexEnd => (free_space, 0.0),
        AlignContent::Center => (free_space / 2.0, 0.0),
        AlignContent::SpaceBetween => {
            if count <= 1 {
                (0.0, 0.0)
            } else {
                (0.0, free_space / (count as f32 - 1.0))
            }
        },
        AlignContent::SpaceAround => {
            let per = free_space / count as f32;
            (per / 2.0, per)
        },
        AlignContent::SpaceEvenly => {
            let per = free_space / (count as f32 + 1.0);
            (per, per)
        },
    }
}

/// Resolve `align-self` for an item: if `Auto`, fall back to the
/// container's `align-items` value.
pub(super) fn resolve_align_self(align_self: AlignSelf, container_align: AlignItems) -> AlignItems {
    match align_self {
        AlignSelf::Auto => container_align,
        AlignSelf::FlexStart => AlignItems::FlexStart,
        AlignSelf::FlexEnd => AlignItems::FlexEnd,
        AlignSelf::Center => AlignItems::Center,
        AlignSelf::Stretch => AlignItems::Stretch,
        AlignSelf::Baseline => AlignItems::Baseline,
    }
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::{ComputedStyle, Display, FlexDirection};
    use crate::layout::block::TextMeasurer;

    struct FixedMeasurer;

    impl TextMeasurer for FixedMeasurer {
        fn measure_text(&self, text: &str, font_size: u16) -> u32 {
            oasis_types::backend::bitmap_measure_text(text, font_size)
        }
    }

    fn flex_style() -> ComputedStyle {
        ComputedStyle {
            display: Display::Flex,
            ..Default::default()
        }
    }

    fn item_style(width: f32, height: f32) -> ComputedStyle {
        ComputedStyle {
            display: Display::Block,
            width: Dimension::Px(width),
            height: Dimension::Px(height),
            ..Default::default()
        }
    }

    fn make_flex_container(style: ComputedStyle, children: Vec<LayoutBox>) -> LayoutBox {
        let mut lb = LayoutBox::new(BoxType::Flex, style, None);
        lb.children = children;
        lb.dimensions.content.x = 0.0;
        lb.dimensions.content.y = 0.0;
        lb.dimensions.content.width = 480.0;
        lb
    }

    fn make_item(width: f32, height: f32) -> LayoutBox {
        LayoutBox::new(BoxType::Block, item_style(width, height), None)
    }

    // -- Row layout -------------------------------------------------------

    #[test]
    fn flex_row_items_placed_horizontally() {
        let m = FixedMeasurer;
        let mut container = make_flex_container(
            flex_style(),
            vec![make_item(100.0, 30.0), make_item(100.0, 30.0)],
        );
        layout_flex(&mut container, 480.0, &m);

        let x0 = container.children[0].dimensions.content.x;
        let x1 = container.children[1].dimensions.content.x;
        assert!(x0 < x1, "items should be side by side: x0={x0}, x1={x1}");
        assert!(
            (x1 - 100.0).abs() < 1.0,
            "second item should start at ~100: got {x1}",
        );
    }

    #[test]
    fn flex_row_items_same_y() {
        let m = FixedMeasurer;
        let mut container = make_flex_container(
            flex_style(),
            vec![make_item(100.0, 30.0), make_item(100.0, 50.0)],
        );
        layout_flex(&mut container, 480.0, &m);

        let y0 = container.children[0].dimensions.content.y;
        let y1 = container.children[1].dimensions.content.y;
        // Both should start at y=0 (flex-start alignment).
        assert!((y0).abs() < 1.0, "first item y should be ~0: got {y0}",);
        assert!((y1).abs() < 1.0, "second item y should be ~0: got {y1}",);
    }

    // -- Column layout ----------------------------------------------------

    #[test]
    fn flex_column_items_stacked_vertically() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.flex_direction = FlexDirection::Column;
        let mut container =
            make_flex_container(style, vec![make_item(100.0, 30.0), make_item(100.0, 40.0)]);
        layout_flex(&mut container, 480.0, &m);

        let y0 = container.children[0].dimensions.content.y;
        let y1 = container.children[1].dimensions.content.y;
        assert!(
            y1 > y0,
            "second item should be below first: y0={y0}, y1={y1}",
        );
    }

    // -- Justify content --------------------------------------------------

    #[test]
    fn flex_justify_center() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.justify_content = JustifyContent::Center;
        let mut container =
            make_flex_container(style, vec![make_item(100.0, 30.0), make_item(100.0, 30.0)]);
        layout_flex(&mut container, 480.0, &m);

        // Total items = 200px, free space = 280px, offset = 140px.
        let x0 = container.children[0].dimensions.content.x;
        assert!(
            (x0 - 140.0).abs() < 2.0,
            "centered first item should be at ~140: got {x0}",
        );
    }

    #[test]
    fn flex_justify_space_between() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.justify_content = JustifyContent::SpaceBetween;
        let mut container = make_flex_container(
            style,
            vec![
                make_item(100.0, 30.0),
                make_item(100.0, 30.0),
                make_item(100.0, 30.0),
            ],
        );
        layout_flex(&mut container, 480.0, &m);

        let x0 = container.children[0].dimensions.content.x;
        let x2 = container.children[2].dimensions.content.x;
        // First item at x=0, last item ends at x=480.
        assert!(x0.abs() < 2.0, "first item should be at ~0: got {x0}",);
        assert!(
            (x2 + 100.0 - 480.0).abs() < 2.0,
            "last item should end at ~480: got {}",
            x2 + 100.0,
        );
    }

    // -- Flex grow --------------------------------------------------------

    #[test]
    fn flex_grow_distributes_space() {
        let m = FixedMeasurer;
        let style = flex_style();
        let mut item1 = make_item(100.0, 30.0);
        item1.style.flex_grow = 1.0;
        let mut item2 = make_item(100.0, 30.0);
        item2.style.flex_grow = 1.0;
        let mut container = make_flex_container(style, vec![item1, item2]);
        layout_flex(&mut container, 480.0, &m);

        // Each item should grow by 140px (280 free / 2).
        let w0 = container.children[0].dimensions.content.width;
        let w1 = container.children[1].dimensions.content.width;
        assert!(
            (w0 - 240.0).abs() < 2.0,
            "item 1 should be ~240px wide: got {w0}",
        );
        assert!(
            (w1 - 240.0).abs() < 2.0,
            "item 2 should be ~240px wide: got {w1}",
        );
    }

    #[test]
    fn flex_grow_weighted() {
        let m = FixedMeasurer;
        let style = flex_style();
        let mut item1 = make_item(100.0, 30.0);
        item1.style.flex_grow = 1.0;
        let mut item2 = make_item(100.0, 30.0);
        item2.style.flex_grow = 3.0;
        let mut container = make_flex_container(style, vec![item1, item2]);
        layout_flex(&mut container, 480.0, &m);

        // Free space = 280. item1 gets 70, item2 gets 210.
        let w0 = container.children[0].dimensions.content.width;
        let w1 = container.children[1].dimensions.content.width;
        assert!(
            (w0 - 170.0).abs() < 2.0,
            "item 1 should be ~170px: got {w0}",
        );
        assert!(
            (w1 - 310.0).abs() < 2.0,
            "item 2 should be ~310px: got {w1}",
        );
    }

    // -- Gap --------------------------------------------------------------

    #[test]
    fn flex_gap_adds_spacing() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.gap = 10.0;
        let mut container =
            make_flex_container(style, vec![make_item(100.0, 30.0), make_item(100.0, 30.0)]);
        layout_flex(&mut container, 480.0, &m);

        let x0 = container.children[0].dimensions.content.x;
        let x1 = container.children[1].dimensions.content.x;
        let spacing = x1 - (x0 + 100.0);
        assert!(
            (spacing - 10.0).abs() < 2.0,
            "gap between items should be ~10px: got {spacing}",
        );
    }

    // -- Align items ------------------------------------------------------

    #[test]
    fn flex_align_center() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.align_items = AlignItems::Center;
        let mut container =
            make_flex_container(style, vec![make_item(100.0, 20.0), make_item(100.0, 40.0)]);
        layout_flex(&mut container, 480.0, &m);

        // Line cross = 40. First item (20px) should be centered at y=10.
        let y0 = container.children[0].dimensions.content.y;
        assert!(
            (y0 - 10.0).abs() < 2.0,
            "shorter item should be centered: y={y0}",
        );
    }

    #[test]
    fn flex_align_flex_end() {
        let m = FixedMeasurer;
        let mut style = flex_style();
        style.align_items = AlignItems::FlexEnd;
        let mut container =
            make_flex_container(style, vec![make_item(100.0, 20.0), make_item(100.0, 40.0)]);
        layout_flex(&mut container, 480.0, &m);

        // Line cross = 40. First item (20px) should be at y=20.
        let y0 = container.children[0].dimensions.content.y;
        assert!(
            (y0 - 20.0).abs() < 2.0,
            "shorter item should be at flex-end: y={y0}",
        );
    }

    // -- Empty container --------------------------------------------------

    #[test]
    fn flex_empty_container() {
        let m = FixedMeasurer;
        let mut container = make_flex_container(flex_style(), vec![]);
        layout_flex(&mut container, 480.0, &m);
        assert!(
            container.dimensions.content.height.abs() < 1.0,
            "empty flex container height should be ~0",
        );
    }

    // -- Helper unit tests ------------------------------------------------

    #[test]
    fn compute_justification_flex_start() {
        let (start, spacing) = compute_justification(JustifyContent::FlexStart, 100.0, 3, false);
        assert!((start).abs() < f32::EPSILON);
        assert!((spacing).abs() < f32::EPSILON);
    }

    #[test]
    fn compute_justification_space_evenly() {
        let (start, spacing) = compute_justification(JustifyContent::SpaceEvenly, 100.0, 3, false);
        // 100 / (3+1) = 25
        assert!((start - 25.0).abs() < 0.01);
        assert!((spacing - 25.0).abs() < 0.01);
    }

    #[test]
    fn compute_cross_alignment_center() {
        let pos = compute_cross_alignment(AlignItems::Center, 20.0);
        assert!((pos - 10.0).abs() < f32::EPSILON);
    }
}
