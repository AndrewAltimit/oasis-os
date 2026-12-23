//! CSS Grid layout algorithm.
//!
//! Implements CSS Grid Layout for the OASIS browser engine:
//!
//! - track lists with `px` / `%` / `fr` / `auto` / `min-content` /
//!   `max-content` / `fit-content()` / `minmax()` tracks,
//! - `repeat(auto-fill | auto-fit, ...)` resolved against the container
//!   size (CSS Grid §7.2.3.2), with empty `auto-fit` tracks collapsed,
//! - line-based placement (`1 / 3`, `span 2`, negative lines, `[name]`d
//!   lines and named areas) and the auto-placement algorithm in row or
//!   column flow, sparse or `dense`,
//! - track sizing from the items' min- and max-content sizes (§11, with
//!   the deficit of spanning items shared equally),
//! - `justify-*` / `align-*` alignment of the items in their areas and of
//!   the tracks in the container.
//!
//! Subgrid and baseline alignment (which aligns like `start`) are not
//! supported.

use std::collections::HashMap;
use std::ops::Range;

use super::block::{
    TextMeasurer, clamp_size, is_out_of_flow, layout_out_of_flow, resolve_edge_sizes,
};
use super::box_model::*;
use super::flex::{
    auto_margin_offset, auto_margins, clear_auto_margins, compute_align_content,
    compute_cross_alignment, compute_justification, cross_height, item_limits, layout_item,
    outer_edges, place_item, resolve_align_self, unstretched_width,
};
use super::intrinsic;
use crate::css::values::{
    AlignContent, AlignItems, ComputedStyle, Dimension, GridLine, GridTemplate, GridTrackSize,
    JustifyContent, JustifySelf, Overflow, TrackBreadth,
};

/// Hard cap on the number of tracks in either axis, so hostile CSS
/// (`grid-column: 1 / 100000000`) cannot allocate unbounded grids.
const MAX_TRACKS: usize = 1000;

/// A resolved item placement: `(col, row, col_span, row_span)`, 0-based.
type Placement = (usize, usize, usize, usize);

/// Named-area rectangles from `grid-template-areas`:
/// name -> `(col, row, col_span, row_span)`.
type AreaMap<'a> = HashMap<&'a str, Placement>;

/// The tracks of a grid and where its items go, before any sizing.
struct GridPlan {
    /// Indices of the container's in-flow children.
    items: Vec<usize>,
    /// Their placements, in the same order.
    placements: Vec<Placement>,
    cols: Vec<GridTrackSize>,
    rows: Vec<GridTrackSize>,
}

/// Build the explicit grid, place the items and add the implicit tracks.
/// `width` and `height` are the container's definite content sizes, for
/// `repeat(auto-fill | auto-fit)`.
fn plan_grid(container: &LayoutBox, width: Option<f32>, height: Option<f32>) -> GridPlan {
    let style = &container.style;
    let col_template = expand_template(&style.grid_template_columns, width, style.column_gap);
    let row_template = expand_template(&style.grid_template_rows, height, style.row_gap);
    let areas = build_area_map(&style.grid_template_areas);
    let area_cols = style.grid_template_areas.iter().map(Vec::len).max();
    let explicit_cols = col_template.tracks.len().max(area_cols.unwrap_or(0));
    let explicit_rows = row_template
        .tracks
        .len()
        .max(style.grid_template_areas.len());
    let col_lines = AxisLines {
        named: &col_template.lines,
        areas: &areas,
        columns: true,
        explicit: explicit_cols,
    };
    let row_lines = AxisLines {
        named: &row_template.lines,
        areas: &areas,
        columns: false,
        explicit: explicit_rows,
    };

    let items: Vec<usize> = (0..container.children.len())
        .filter(|&i| !is_out_of_flow(&container.children[i]))
        .collect();
    let specs: Vec<ItemSpec> = items
        .iter()
        .map(|&i| item_spec(&container.children[i].style, &col_lines, &row_lines))
        .collect();
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| container.children[items[i]].style.order);

    let dense = style.grid_auto_flow_dense;
    let mut placements = if style.grid_auto_flow_column {
        // Column flow: rows are the fixed axis, columns grow.
        let swapped: Vec<ItemSpec> = specs.iter().map(ItemSpec::swapped).collect();
        auto_place(&swapped, explicit_rows, dense, &order)
            .into_iter()
            .map(|(r, c, rs, cs)| (c, r, cs, rs))
            .collect()
    } else {
        auto_place(&specs, explicit_cols, dense, &order)
    };

    let last_col = placements.iter().map(|p| p.0 + p.2).max().unwrap_or(0);
    let last_row = placements.iter().map(|p| p.1 + p.3).max().unwrap_or(0);
    let mut cols = full_track_list(
        &col_template.tracks,
        &style.grid_auto_columns,
        last_col.max(explicit_cols),
    );
    let mut rows = full_track_list(
        &row_template.tracks,
        &style.grid_auto_rows,
        last_row.max(explicit_rows),
    );
    // auto-fit: collapse empty repeated tracks (their gutters go too).
    if let Some(range) = col_template.fit {
        collapse_empty_tracks(&mut cols, &mut placements, range, true);
    }
    if let Some(range) = row_template.fit {
        collapse_empty_tracks(&mut rows, &mut placements, range, false);
    }
    GridPlan {
        items,
        placements,
        cols,
        rows,
    }
}

/// Column contributions of every item (empty when no column's size
/// depends on content). The items' edges must be resolved.
fn column_contributions(
    container: &mut LayoutBox,
    plan: &GridPlan,
    basis: Option<f32>,
    measurer: &dyn TextMeasurer,
) -> Vec<Contribution> {
    if !plan.cols.iter().any(|t| depends_on_content(*t)) {
        return Vec::new();
    }
    plan.items
        .iter()
        .zip(&plan.placements)
        .map(|(&i, p)| {
            let child = &mut container.children[i];
            let w = intrinsic::contribution(child, measurer);
            // The automatic minimum size (§6.6) stands in for the content
            // of items with an auto width.
            let floor = if child.style.width != Dimension::Auto {
                w.min
            } else {
                let (min, _) = item_limits(child, true, basis);
                match min {
                    Some(min) => min + outer_edges(child, true),
                    None if child.style.overflow != Overflow::Visible => outer_edges(child, true),
                    // It is zero for items that span a flexible track.
                    None if p.2 > 1 && spans_flexible(&plan.cols, p.0, p.2) => {
                        outer_edges(child, true)
                    },
                    None => w.min,
                }
            };
            Contribution {
                start: p.0,
                span: p.2,
                floor,
                min: w.min,
                max: w.max,
            }
        })
        .collect()
}

/// Min- and max-content width of a grid's content: its columns sized
/// with no space to grow into, and with all they ask for.
pub(super) fn intrinsic_widths(
    container: &mut LayoutBox,
    measurer: &dyn TextMeasurer,
) -> IntrinsicWidths {
    let plan = plan_grid(container, None, None);
    for &i in &plan.items {
        let child = &mut container.children[i];
        // (Percentage edges count as 0, as in `intrinsic::contribution`.)
        resolve_edge_sizes(child, 0.0);
        clear_auto_margins(child);
    }
    let items = column_contributions(container, &plan, None, measurer);
    let gap = container.style.column_gap;
    let total = |space| {
        let sizes = resolve_track_sizes(&plan.cols, &items, gap, space, None, true);
        span_size(&sizes, 0, sizes.len(), gap)
    };
    IntrinsicWidths {
        min: total(Space::MinContent),
        max: total(Space::MaxContent),
    }
}

/// Lay out a grid container and all its children.
///
/// The grid container's `content.x`, `content.y`, and `content.width`
/// must already be set by the caller. This function resolves track
/// sizes, places children into grid cells, and positions them.
#[inline(never)]
pub fn layout_grid(container: &mut LayoutBox, _containing_width: f32, measurer: &dyn TextMeasurer) {
    let content_width = container.dimensions.content.width;
    let content_x = container.dimensions.content.x;
    let content_y = container.dimensions.content.y;
    let col_gap = container.style.column_gap;
    let row_gap = container.style.row_gap;
    let align_items = container.style.align_items;
    let justify_items = container.style.justify_items;
    let definite_height = container.definite_content_height();
    let (min_height, max_height) = item_limits(container, false, None);

    // -- Phase 1: Tracks and placement -----------------------------------
    let plan = plan_grid(container, Some(content_width), definite_height);
    for child in &mut container.children {
        if is_out_of_flow(child) {
            layout_out_of_flow(child, content_x, content_y, content_width, measurer);
        } else {
            resolve_edge_sizes(child, content_width);
            clear_auto_margins(child);
        }
    }

    // -- Phase 2: Column sizes -------------------------------------------
    let justify = container.style.justify_content;
    let items = column_contributions(container, &plan, Some(content_width), measurer);
    let col_widths = resolve_track_sizes(
        &plan.cols,
        &items,
        col_gap,
        Space::Definite(content_width),
        Some(content_width),
        // `flex-start` is also what an unset `justify-content` computes
        // to, whose grid meaning (`normal`) is to stretch.
        justify == JustifyContent::FlexStart,
    );
    let free = (content_width - span_size(&col_widths, 0, col_widths.len(), col_gap)).max(0.0);
    let (col_start, col_extra) = compute_justification(justify, free, col_widths.len(), false);
    // Distributed space widens the gutters, also those inside a span.
    let col_step = col_gap + col_extra;
    let col_offsets = cumulative_offsets(&col_widths, col_step);

    // -- Phase 3: Lay out items at their final widths --------------------
    let mut item_rows = Vec::with_capacity(plan.items.len());
    for (&i, &(col, row, col_span, row_span)) in plan.items.iter().zip(&plan.placements) {
        let child = &mut container.children[i];
        let cell_w = span_size(&col_widths, col, col_span, col_step);
        resolve_edge_sizes(child, cell_w);
        clear_auto_margins(child);
        let stretch = resolve_justify_self(child, justify_items) == JustifySelf::Stretch
            && child.style.width == Dimension::Auto
            && auto_margins(child, true) == (false, false);
        let width = if stretch {
            let (min, max) = item_limits(child, true, Some(cell_w));
            clamp_size((cell_w - outer_edges(child, true)).max(0.0), min, max)
        } else {
            unstretched_width(child, cell_w, measurer)
        };
        layout_item(child, cell_w, width, None, measurer);
        let height = child.dimensions.margin_box().height;
        let floor =
            if child.style.height == Dimension::Auto && child.style.overflow != Overflow::Visible {
                let (min, _) = item_limits(child, false, None);
                min.unwrap_or(0.0) + outer_edges(child, false)
            } else {
                height
            };
        item_rows.push(Contribution {
            start: row,
            span: row_span,
            floor,
            min: height,
            max: height,
        });
    }

    // -- Phase 4: Row sizes ----------------------------------------------
    let align_content = container.style.align_content;
    let size_rows = |height: Option<f32>| {
        resolve_track_sizes(
            &plan.rows,
            &item_rows,
            row_gap,
            height.map_or(Space::MaxContent, Space::Definite),
            height,
            align_content == AlignContent::Stretch,
        )
    };
    let mut row_heights = size_rows(definite_height);
    let mut total_height = span_size(&row_heights, 0, row_heights.len(), row_gap);
    let height = definite_height.unwrap_or_else(|| {
        // Rows share the height that `min-height` / `max-height` leave.
        let used = clamp_size(total_height, min_height, max_height);
        if used != total_height {
            row_heights = size_rows(Some(used));
            total_height = span_size(&row_heights, 0, row_heights.len(), row_gap);
        }
        used
    });
    let (row_start, row_extra) = compute_align_content(
        align_content,
        (height - total_height).max(0.0),
        row_heights.len(),
    );
    let row_step = row_gap + row_extra;
    let row_offsets = cumulative_offsets(&row_heights, row_step);

    // -- Phase 5: Size and place items in their areas --------------------
    for (&i, &(col, row, col_span, row_span)) in plan.items.iter().zip(&plan.placements) {
        let child = &mut container.children[i];
        let cell_w = span_size(&col_widths, col, col_span, col_step);
        let cell_h = span_size(&row_heights, row, row_span, row_step);
        let align = if keeps_natural_size(child) && align_items == AlignItems::Stretch {
            AlignItems::FlexStart
        } else {
            align_items
        };
        if let Some(h) = cross_height(child, align, cell_h, Some(cell_h))
            && (h - child.dimensions.content.height).abs() > 0.01
        {
            let width = child.dimensions.content.width;
            // (A percentage height may change a replaced item's width.)
            layout_item(child, cell_w, width, Some(h), measurer);
        }
        let margin_box = child.dimensions.margin_box();
        let (free_w, free_h) = (cell_w - margin_box.width, cell_h - margin_box.height);
        let x = auto_margin_offset(auto_margins(child, true), free_w).unwrap_or_else(|| {
            match resolve_justify_self(child, justify_items) {
                JustifySelf::Center => free_w / 2.0,
                JustifySelf::End | JustifySelf::FlexEnd => free_w,
                _ => 0.0,
            }
        });
        let y = auto_margin_offset(auto_margins(child, false), free_h).unwrap_or_else(|| {
            compute_cross_alignment(resolve_align_self(child.style.align_self, align), free_h)
        });
        let track = |offsets: &[f32], i: usize| offsets.get(i).copied().unwrap_or(0.0);
        place_item(
            child,
            content_x + col_start + track(&col_offsets, col) + x,
            content_y + row_start + track(&row_offsets, row) + y,
        );
    }

    container.dimensions.content.height = height;
}

/// Whether an item keeps its natural size where others would stretch by
/// default (§6.2): `normal` alignment of an image behaves like `start`.
fn keeps_natural_size(child: &LayoutBox) -> bool {
    matches!(
        child.box_type,
        BoxType::Replaced(
            ReplacedContent::Image { .. }
                | ReplacedContent::Svg { .. }
                | ReplacedContent::Canvas { .. }
        )
    )
}

/// An item's `justify-self`, or the container's `justify-items` when it
/// is `auto`.
fn resolve_justify_self(child: &LayoutBox, justify_items: JustifySelf) -> JustifySelf {
    match (child.style.justify_self, justify_items) {
        (JustifySelf::Auto, JustifySelf::Auto | JustifySelf::Stretch) => {
            if keeps_natural_size(child) {
                JustifySelf::Start
            } else {
                JustifySelf::Stretch
            }
        },
        (JustifySelf::Auto, container) => container,
        (own, _) => own,
    }
}

// -------------------------------------------------------------------
// Explicit grid
// -------------------------------------------------------------------

/// Size of a track for the auto-repeat count computation: its max
/// sizing function if definite, else its min if definite (§7.2.3.2).
fn definite_track_size(track: GridTrackSize, basis: Option<f32>) -> Option<f32> {
    let breadth = |b: TrackBreadth| match b {
        TrackBreadth::Px(p) => Some(p),
        TrackBreadth::Percent(p) => basis.map(|w| w * p / 100.0),
        _ => None,
    };
    match track {
        GridTrackSize::Px(p) => Some(p),
        GridTrackSize::Percent(p) => basis.map(|w| w * p / 100.0),
        GridTrackSize::Minmax(min, max) => match (breadth(min), breadth(max)) {
            (Some(mn), Some(mx)) => Some(mx.max(mn)),
            (None, Some(mx)) => Some(mx),
            (Some(mn), None) => Some(mn),
            (None, None) => None,
        },
        _ => None,
    }
}

/// Number of repetitions for `repeat(auto-fill | auto-fit, ...)`: the
/// largest count whose tracks and gaps fit in `available`, at least 1.
fn auto_repeat_count(
    available: Option<f32>,
    fixed: &[GridTrackSize],
    repeated: &[GridTrackSize],
    gap: f32,
) -> usize {
    let Some(avail) = available else {
        return 1;
    };
    let mut rep_sum = 0.0;
    for t in repeated {
        match definite_track_size(*t, Some(avail)) {
            Some(s) => rep_sum += s,
            None => return 1,
        }
    }
    let other: f32 = fixed
        .iter()
        .map(|t| definite_track_size(*t, Some(avail)).unwrap_or(0.0))
        .sum();
    let per_repetition = rep_sum + gap * repeated.len() as f32;
    if per_repetition <= 0.0 {
        return 1;
    }
    // total = other + n*rep_sum + gap*(fixed + n*len - 1) <= avail
    let free = avail + gap - other - gap * fixed.len() as f32;
    let n = (free / per_repetition + 1e-4).floor();
    let cap = (MAX_TRACKS / repeated.len().max(1)).max(1);
    if n.is_finite() && n >= 1.0 {
        (n as usize).min(cap)
    } else {
        1
    }
}

/// An axis of the explicit grid, with any auto-repeat expanded.
struct ExplicitAxis<'a> {
    tracks: Vec<GridTrackSize>,
    /// 0-based lines of each `[name]`, ascending.
    lines: HashMap<&'a str, Vec<usize>>,
    /// For `auto-fit`, the repeated tracks, collapsed when empty.
    fit: Option<Range<usize>>,
}

/// Most `[name]` occurrences kept per axis: a repeated track may carry
/// thousands of names.
const MAX_NAMED_LINES: usize = 20_000;

/// Expand a template's auto-repeat block, and its line names with it.
fn expand_template(template: &GridTemplate, available: Option<f32>, gap: f32) -> ExplicitAxis<'_> {
    let mut names: Vec<(usize, &str)> = Vec::new();
    let fixed_names = template.line_names.iter().map(|(l, n)| (*l, n.as_str()));
    let (tracks, fit) = match &template.auto_repeat {
        None => {
            names.extend(fixed_names);
            (template.tracks.clone(), None)
        },
        Some(rep) => {
            let count = auto_repeat_count(available, &template.tracks, &rep.tracks, gap);
            let at = rep.insert_at.min(template.tracks.len());
            let len = rep.tracks.len();
            let mut tracks = Vec::with_capacity(template.tracks.len() + count * len);
            tracks.extend_from_slice(&template.tracks[..at]);
            for _ in 0..count {
                tracks.extend_from_slice(&rep.tracks);
            }
            let end = tracks.len();
            tracks.extend_from_slice(&template.tracks[at..]);
            // Names written after the repeat move with the tracks it adds.
            names.extend(fixed_names.enumerate().map(|(i, (line, name))| {
                let shift = if i < rep.names_before { 0 } else { count * len };
                (line + shift, name)
            }));
            names.extend(
                (0..count)
                    .flat_map(|k| {
                        rep.line_names
                            .iter()
                            .map(move |(l, n)| (at + k * len + l, n.as_str()))
                    })
                    .take(MAX_NAMED_LINES),
            );
            (tracks, rep.fit.then_some(at..end))
        },
    };
    names.sort_unstable();
    names.dedup();
    let mut lines: HashMap<&str, Vec<usize>> = HashMap::new();
    for (line, name) in names {
        lines.entry(name).or_default().push(line);
    }
    ExplicitAxis { tracks, lines, fit }
}

/// Explicit tracks followed by implicit tracks (cycling through
/// `grid-auto-*`, default `auto`) up to `count`.
fn full_track_list(
    explicit: &[GridTrackSize],
    auto_tracks: &[GridTrackSize],
    count: usize,
) -> Vec<GridTrackSize> {
    (0..count)
        .map(|i| {
            if i < explicit.len() {
                explicit[i]
            } else if !auto_tracks.is_empty() {
                auto_tracks[(i - explicit.len()) % auto_tracks.len()]
            } else {
                GridTrackSize::Auto
            }
        })
        .collect()
}

/// Remove `auto-fit` tracks in `range` that no item occupies and remap
/// placements.
fn collapse_empty_tracks(
    tracks: &mut Vec<GridTrackSize>,
    placements: &mut [Placement],
    range: Range<usize>,
    columns: bool,
) {
    let axis = |p: &Placement| if columns { (p.0, p.2) } else { (p.1, p.3) };
    let mut used = vec![false; tracks.len()];
    for p in placements.iter() {
        let (start, span) = axis(p);
        for u in used.iter_mut().skip(start).take(span) {
            *u = true;
        }
    }
    let collapsed: Vec<bool> = (0..tracks.len())
        .map(|i| range.contains(&i) && !used[i])
        .collect();
    if !collapsed.iter().any(|&c| c) {
        return;
    }
    // new_index[i] = number of surviving tracks before i.
    let mut new_index = Vec::with_capacity(tracks.len() + 1);
    let mut n = 0;
    for &c in &collapsed {
        new_index.push(n);
        if !c {
            n += 1;
        }
    }
    for p in placements.iter_mut() {
        if columns {
            p.0 = new_index[p.0];
        } else {
            p.1 = new_index[p.1];
        }
    }
    let mut i = 0;
    tracks.retain(|_| {
        let keep = !collapsed[i];
        i += 1;
        keep
    });
}

// -------------------------------------------------------------------
// Placement
// -------------------------------------------------------------------

/// Per-axis placement request: a definite start track (0-based) or
/// `None` for auto, plus a span. `f` is the fixed axis of the flow
/// (columns in row flow), `g` the growing one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ItemSpec {
    f: Option<usize>,
    fs: usize,
    g: Option<usize>,
    gs: usize,
}

impl ItemSpec {
    fn swapped(&self) -> Self {
        Self {
            f: self.g,
            fs: self.gs,
            g: self.f,
            gs: self.fs,
        }
    }
}

/// Convert a numeric line to a 0-based line index. Negative lines count
/// back from the end of the explicit grid (`-1` = last explicit line).
/// Lines before the start of the grid clamp to 0 (no negative implicit
/// tracks).
fn line_index(n: i32, explicit: usize) -> usize {
    let idx = if n > 0 {
        n as i64 - 1
    } else {
        explicit as i64 + 1 + n as i64
    };
    (idx.max(0) as usize).min(MAX_TRACKS)
}

/// The lines of one axis of the explicit grid.
struct AxisLines<'a> {
    /// `[name]`d lines of the track list.
    named: &'a HashMap<&'a str, Vec<usize>>,
    /// Named areas; their edges are the lines `<area>-start` and
    /// `<area>-end`.
    areas: &'a AreaMap<'a>,
    columns: bool,
    /// Number of explicit tracks.
    explicit: usize,
}

impl AxisLines<'_> {
    /// 0-based lines called `name`, ascending.
    fn lines(&self, name: &str) -> Vec<usize> {
        let mut lines = self.named.get(name).cloned().unwrap_or_default();
        let area_edge = |suffix: &str| {
            let &(c, r, cs, rs) = self.areas.get(name.strip_suffix(suffix)?)?;
            Some(if self.columns {
                (c, c + cs)
            } else {
                (r, r + rs)
            })
        };
        let edge = area_edge("-start")
            .map(|(start, _)| start)
            .or_else(|| area_edge("-end").map(|(_, end)| end));
        if let Some(edge) = edge {
            lines.push(edge);
            lines.sort_unstable();
            lines.dedup();
        }
        lines
    }

    /// The `n`th line called `name`, from the end when `n` is negative.
    /// Every implicit line counts as having the name (§8.3).
    fn nth_named(&self, name: &str, n: i32) -> usize {
        let lines = self.lines(name);
        let nth = n.unsigned_abs().max(1) as usize;
        match (n > 0, lines.len().checked_sub(nth)) {
            (true, Some(_)) => lines[nth - 1],
            (true, None) => (self.explicit + nth - lines.len()).min(MAX_TRACKS),
            (false, Some(i)) => lines[i],
            (false, None) => 0,
        }
    }

    /// The line a placement names by itself; `None` for `auto` and spans.
    fn definite(&self, line: &GridLine, is_end: bool) -> Option<usize> {
        match line {
            GridLine::Line(n) => Some(line_index(*n, self.explicit)),
            GridLine::Named(name) => {
                // The edge of that area first, then any line so named.
                let edge = format!("{name}{}", if is_end { "-end" } else { "-start" });
                let edge = self.lines(&edge).first().copied();
                Some(edge.unwrap_or_else(|| self.nth_named(name, 1)))
            },
            GridLine::NthNamed(name, n) => Some(self.nth_named(name, *n)),
            GridLine::Auto | GridLine::Span(_) | GridLine::SpanNamed(..) => None,
        }
    }

    /// The end line of an item that starts at `start` and spans `line`.
    fn end_from(&self, start: usize, line: &GridLine) -> usize {
        let GridLine::SpanNamed(name, n) = line else {
            return start + span_of(line);
        };
        let n = (*n).max(1) as usize;
        let after: Vec<usize> = self
            .lines(name)
            .into_iter()
            .filter(|&l| l > start)
            .collect();
        match after.get(n - 1) {
            Some(&end) => end,
            None => (self.explicit.max(start) + n - after.len()).min(start + MAX_TRACKS),
        }
    }

    /// The start line of an item that ends at `end` and spans `line`.
    /// (There are no implicit lines before the first one.)
    fn start_from(&self, end: usize, line: &GridLine) -> usize {
        let GridLine::SpanNamed(name, n) = line else {
            return end.saturating_sub(span_of(line));
        };
        self.lines(name)
            .into_iter()
            .rev()
            .filter(|&l| l < end)
            .nth((*n).max(1) as usize - 1)
            .unwrap_or(0)
    }

    /// Resolve this axis of an item's placement (§8.3.1): its start
    /// track, unless it is placed automatically, and its span.
    fn resolve(&self, start: &GridLine, end: &GridLine) -> (Option<usize>, usize) {
        let s = self.definite(start, false);
        let e = self.definite(end, true);
        match (s, e) {
            (Some(s), Some(e)) if e > s => (Some(s), e - s),
            (Some(s), Some(e)) if e < s => (Some(e), s - e),
            (Some(s), Some(_)) => (Some(s), 1),
            (Some(s), None) => (Some(s), self.end_from(s, end) - s),
            (None, Some(e)) => {
                let s = self.start_from(e, start);
                (Some(s), (e - s).max(1))
            },
            // Of two spans the end one is ignored; a span to a name has
            // no line to count from and becomes 1.
            (None, None) if *start != GridLine::Auto => (None, span_of(start)),
            (None, None) => (None, span_of(end)),
        }
    }
}

/// Tracks covered by `span <n>`; 1 for anything else.
fn span_of(line: &GridLine) -> usize {
    match line {
        GridLine::Span(n) => (*n as usize).clamp(1, MAX_TRACKS),
        _ => 1,
    }
}

/// Build an item's placement request (row flow orientation).
fn item_spec(style: &ComputedStyle, cols: &AxisLines<'_>, rows: &AxisLines<'_>) -> ItemSpec {
    let (f, fs) = cols.resolve(&style.grid_column_start, &style.grid_column_end);
    let (g, gs) = rows.resolve(&style.grid_row_start, &style.grid_row_end);
    ItemSpec { f, fs, g, gs }
}

/// Cells [`Occupancy::conflict`] may inspect across one placement run.
/// Past it every area counts as free (items may overlap), so hostile
/// spans (`span 1000` items in a `1000 x 1000` grid under `dense`) end
/// in bounded time instead of ~1e9 steps per item.
const PLACEMENT_WORK_BUDGET: u64 = 20_000_000;

/// Occupancy matrix indexed `[g][f]`, growing along `g` on demand.
struct Occupancy {
    cells: Vec<Vec<bool>>,
    nf: usize,
    /// Cells inspected so far (see [`PLACEMENT_WORK_BUDGET`]).
    work: u64,
}

impl Occupancy {
    /// The first occupied cell blocking the `fs x gs` area at `(f, g)`,
    /// as `(g, rightmost occupied f in that row of the area)`; `None`
    /// when the area is free. Callers skip past it: every area starting
    /// at or before that cell in the scan direction overlaps it too.
    fn conflict(&mut self, f: usize, fs: usize, g: usize, gs: usize) -> Option<(usize, usize)> {
        if self.work >= PLACEMENT_WORK_BUDGET {
            return None;
        }
        // Columns past the matrix (a definite line beyond the track cap)
        // are never marked, so they count as free.
        let f_end = (f + fs).min(self.nf);
        let f = f.min(f_end);
        for gg in g..(g + gs).min(self.cells.len()) {
            self.work += (f_end - f) as u64;
            if let Some(ff) = self.cells[gg][f..f_end].iter().rposition(|&o| o) {
                return Some((gg, f + ff));
            }
        }
        None
    }

    fn fits(&mut self, f: usize, fs: usize, g: usize, gs: usize) -> bool {
        f + fs <= self.nf && self.conflict(f, fs, g, gs).is_none()
    }

    fn mark(&mut self, f: usize, fs: usize, g: usize, gs: usize) {
        let g_end = (g + gs).min(MAX_TRACKS);
        if self.cells.len() < g_end {
            self.cells.resize(g_end, vec![false; self.nf]);
        }
        for row in &mut self.cells[g.min(g_end)..g_end] {
            let f_end = (f + fs).min(self.nf);
            for cell in &mut row[f.min(f_end)..f_end] {
                *cell = true;
            }
        }
    }
}

/// The CSS Grid auto-placement algorithm (§8.5), written for row flow:
/// `f` is the fixed axis (columns), `g` grows (rows). Returns
/// `(f, g, f_span, g_span)` per item, in item order.
fn auto_place(
    items: &[ItemSpec],
    explicit_f: usize,
    dense: bool,
    order: &[usize],
) -> Vec<Placement> {
    // The fixed axis is wide enough for every definite item and span.
    let nf = items
        .iter()
        .map(|it| it.f.map_or(it.fs, |f| f + it.fs))
        .max()
        .unwrap_or(1)
        .max(explicit_f)
        .clamp(1, MAX_TRACKS);
    let mut occ = Occupancy {
        cells: Vec::new(),
        nf,
        work: 0,
    };
    let mut out: Vec<Option<Placement>> = vec![None; items.len()];

    // 1. Items with a definite position in both axes.
    for &i in order {
        let it = items[i];
        if let (Some(f), Some(g)) = (it.f, it.g) {
            occ.mark(f, it.fs, g, it.gs);
            out[i] = Some((f, g, it.fs, it.gs));
        }
    }

    // 2. Items locked to a `g` line (definite g, auto f).
    let mut line_cursor: HashMap<usize, usize> = HashMap::new();
    for &i in order {
        let it = items[i];
        let (None, Some(g)) = (it.f, it.g) else {
            continue;
        };
        let fs = it.fs.min(nf);
        let from = if dense {
            0
        } else {
            line_cursor.get(&g).copied().unwrap_or(0)
        };
        let f = (from..=nf - fs)
            .find(|&f| occ.fits(f, fs, g, it.gs))
            .unwrap_or(0);
        occ.mark(f, fs, g, it.gs);
        line_cursor.insert(g, f + fs);
        out[i] = Some((f, g, fs, it.gs));
    }

    // 3. Everything else, in order, with the auto-placement cursor.
    let (mut cur_g, mut cur_f) = (0usize, 0usize);
    for &i in order {
        if out[i].is_some() {
            continue;
        }
        let it = items[i];
        let fs = it.fs.min(nf);
        if dense {
            cur_g = 0;
            cur_f = 0;
        }
        let placed = if let Some(f) = it.f {
            // Definite f, auto g.
            if !dense && f < cur_f {
                cur_g += 1;
            }
            let mut g = cur_g;
            while g < MAX_TRACKS {
                match occ.conflict(f, fs, g, it.gs) {
                    // Every start row up to the blocking one overlaps it.
                    Some((blocked_g, _)) => g = blocked_g + 1,
                    None => break,
                }
            }
            cur_f = f;
            (f, g.min(MAX_TRACKS))
        } else {
            // Fully automatic.
            let mut g = cur_g;
            let mut f = cur_f;
            loop {
                if f + fs > nf {
                    g += 1;
                    f = 0;
                    if g >= MAX_TRACKS {
                        break;
                    }
                    continue;
                }
                match occ.conflict(f, fs, g, it.gs) {
                    // Every start column up to the blocking cell
                    // overlaps it too.
                    Some((_, blocked_f)) => f = blocked_f + 1,
                    None => break,
                }
            }
            cur_f = f;
            (f, g)
        };
        cur_g = placed.1;
        occ.mark(placed.0, fs, placed.1, it.gs);
        out[i] = Some((placed.0, placed.1, fs, it.gs));
    }

    out.into_iter().map(|p| p.unwrap_or((0, 0, 1, 1))).collect()
}

// -------------------------------------------------------------------
// Track sizing
// -------------------------------------------------------------------

/// What an item asks of the tracks it spans: margin-box sizes in one
/// axis.
#[derive(Debug, Clone, Copy)]
struct Contribution {
    start: usize,
    span: usize,
    /// Its minimum contribution: the least an `auto` track gives it.
    floor: f32,
    min: f32,
    max: f32,
}

/// The space tracks are sized for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Space {
    Definite(f32),
    /// None: tracks stay as small as their content allows.
    MinContent,
    /// Unlimited: tracks grow to all their content asks for.
    MaxContent,
}

/// A track's `(min, max)` sizing functions.
fn track_bounds(track: GridTrackSize) -> (TrackBreadth, TrackBreadth) {
    use TrackBreadth as B;
    match track {
        GridTrackSize::Px(p) => (B::Px(p), B::Px(p)),
        GridTrackSize::Percent(p) => (B::Percent(p), B::Percent(p)),
        GridTrackSize::Fr(f) => (B::Auto, B::Fr(f)),
        GridTrackSize::Auto => (B::Auto, B::Auto),
        GridTrackSize::MinContent => (B::MinContent, B::MinContent),
        GridTrackSize::MaxContent => (B::MaxContent, B::MaxContent),
        GridTrackSize::FitContent(_) => (B::Auto, B::MaxContent),
        GridTrackSize::Minmax(min, max) => (min, max),
    }
}

/// True when a track's size depends on item content.
fn depends_on_content(track: GridTrackSize) -> bool {
    let fixed = |b| matches!(b, TrackBreadth::Px(_) | TrackBreadth::Percent(_));
    let (min, max) = track_bounds(track);
    // (A percentage of an indefinite size is `auto`.)
    !(fixed(min) && fixed(max)) || matches!(track, GridTrackSize::Percent(_))
}

fn spans_flexible(tracks: &[GridTrackSize], start: usize, span: usize) -> bool {
    tracks
        .iter()
        .skip(start)
        .take(span)
        .any(|t| matches!(track_bounds(*t).1, TrackBreadth::Fr(_)))
}

/// One track while it is being sized (§11.3).
struct Track {
    min: TrackBreadth,
    max: TrackBreadth,
    base: f32,
    /// Growth limit; infinite until the content sets it.
    limit: f32,
    /// Flex factor, 0 for inflexible tracks.
    flex: f32,
    /// Limit of `fit-content()`.
    fit: f32,
}

/// Grow `sizes[i]` for each of `targets` by equal shares of `extra`,
/// none beyond its cap until all have reached theirs.
fn distribute(sizes: &mut [f32], targets: &[usize], caps: impl Fn(usize) -> f32, mut extra: f32) {
    let mut open: Vec<usize> = targets.to_vec();
    while extra > 0.01 && !open.is_empty() {
        let share = extra / open.len() as f32;
        open.retain(|&i| {
            let grow = share.min((caps(i) - sizes[i]).max(0.0));
            sizes[i] += grow;
            extra -= grow;
            grow >= share
        });
    }
    if extra > 0.01 {
        let share = extra / targets.len().max(1) as f32;
        for &i in targets {
            sizes[i] += share;
        }
    }
}

/// Resolve track sizes for one axis (CSS Grid §11).
///
/// `items` are the items' contributions, `gap` the gutter between tracks,
/// `basis` what percentages resolve against. `stretch` lets `auto`
/// tracks take up the space left over.
fn resolve_track_sizes(
    track_list: &[GridTrackSize],
    items: &[Contribution],
    gap: f32,
    space: Space,
    basis: Option<f32>,
    stretch: bool,
) -> Vec<f32> {
    // -- Initialize (§11.4) ----------------------------------------------
    let resolve = |b: TrackBreadth| match b {
        TrackBreadth::Percent(p) => match basis {
            Some(basis) => TrackBreadth::Px((basis * p / 100.0).max(0.0)),
            None => TrackBreadth::Auto,
        },
        b => b,
    };
    let mut tracks: Vec<Track> = track_list
        .iter()
        .map(|&t| {
            let (min, max) = track_bounds(t);
            let (min, max) = (resolve(min), resolve(max));
            let base = match min {
                TrackBreadth::Px(p) => p.max(0.0),
                _ => 0.0,
            };
            Track {
                min,
                max,
                base,
                limit: match max {
                    TrackBreadth::Px(p) => p.max(base),
                    _ => f32::INFINITY,
                },
                flex: match max {
                    TrackBreadth::Fr(f) => f.max(0.0),
                    _ => 0.0,
                },
                fit: match t {
                    GridTrackSize::FitContent(px) => px,
                    _ => f32::INFINITY,
                },
            }
        })
        .collect();

    // -- Resolve intrinsic sizes (§11.5) ---------------------------------
    // Items spanning fewer tracks first, so wider ones only add what is
    // missing.
    let mut by_span: Vec<&Contribution> = items.iter().filter(|c| c.start < tracks.len()).collect();
    by_span.sort_by_key(|c| c.span);
    for c in by_span {
        size_for_item(&mut tracks, c, gap);
    }
    for t in &mut tracks {
        if t.limit.is_infinite() {
            // Nothing in it, or only flexible.
            t.limit = t.base;
        }
        t.limit = t.limit.min(t.fit).max(t.base);
    }

    // -- Maximize (§11.6) ------------------------------------------------
    let gaps = gap * tracks.len().saturating_sub(1) as f32;
    let available = match space {
        Space::Definite(size) => Some((size - gaps).max(0.0)),
        _ => None,
    };
    let mut base: Vec<f32> = tracks.iter().map(|t| t.base).collect();
    match (space, available) {
        (_, Some(available)) => {
            let free = available - base.iter().sum::<f32>();
            let growable: Vec<usize> = (0..tracks.len())
                .filter(|&i| tracks[i].limit > base[i])
                .collect();
            let room: f32 = growable.iter().map(|&i| tracks[i].limit - base[i]).sum();
            distribute(&mut base, &growable, |i| tracks[i].limit, free.min(room));
        },
        (Space::MinContent, _) => {},
        _ => {
            for (b, t) in base.iter_mut().zip(&tracks) {
                *b = t.limit;
            }
        },
    }

    if tracks.iter().any(|t| t.flex > 0.0) {
        // -- Expand flexible tracks (§11.7) ------------------------------
        let fr = match (space, available) {
            (_, Some(available)) => fr_size(&tracks, &base, 0..tracks.len(), available),
            (Space::MinContent, _) => 0.0,
            // The largest fraction any track or item needs.
            _ => {
                let per_track = tracks
                    .iter()
                    .filter(|t| t.flex > 0.0)
                    .map(|t| t.base / t.flex.max(1.0));
                let per_item = items.iter().map(|c| {
                    let range = c.start.min(tracks.len())..(c.start + c.span).min(tracks.len());
                    let gaps = gap * range.len().saturating_sub(1) as f32;
                    fr_size(&tracks, &base, range, c.max - gaps)
                });
                per_track.chain(per_item).fold(0.0, f32::max)
            },
        };
        for (b, t) in base.iter_mut().zip(&tracks) {
            if t.flex > 0.0 {
                *b = b.max(fr * t.flex);
            }
        }
    } else if let Some(available) = available
        && stretch
    {
        // -- Stretch `auto` tracks (§11.8) -------------------------------
        let free = available - base.iter().sum::<f32>();
        let auto = |t: &Track| t.max == TrackBreadth::Auto;
        let count = tracks.iter().filter(|t| auto(t)).count();
        if free > 0.0 && count > 0 {
            for (b, _) in base.iter_mut().zip(&tracks).filter(|(_, t)| auto(t)) {
                *b += free / count as f32;
            }
        }
    }
    base
}

/// Grow the tracks an item spans until they hold it (§11.5.1-4).
fn size_for_item(tracks: &mut [Track], c: &Contribution, gap: f32) {
    let range = c.start..(c.start + c.span).min(tracks.len());
    let gaps = gap * range.len().saturating_sub(1) as f32;
    let flexible: Vec<usize> = range.clone().filter(|&i| tracks[i].flex > 0.0).collect();
    // Across flexible tracks only those take the item's size.
    let candidates: Vec<usize> = if flexible.is_empty() {
        range.clone().collect()
    } else {
        flexible
    };

    // Base sizes: every track with an intrinsic minimum holds the floor,
    // `min-content` and `max-content` ones the respective size.
    let mut base: Vec<f32> = tracks[range.clone()].iter().map(|t| t.base).collect();
    let at = range.start;
    let mut grow_base = |want: f32, takes: &dyn Fn(TrackBreadth) -> bool| {
        let targets: Vec<usize> = candidates
            .iter()
            .filter(|&&i| takes(tracks[i].min))
            .map(|i| i - at)
            .collect();
        if !targets.is_empty() {
            let extra = want - gaps - base.iter().sum::<f32>();
            distribute(&mut base, &targets, |i| tracks[at + i].limit, extra);
        }
    };
    use TrackBreadth as B;
    grow_base(c.floor, &|b| {
        matches!(b, B::Auto | B::MinContent | B::MaxContent)
    });
    grow_base(c.min, &|b| matches!(b, B::MinContent | B::MaxContent));
    grow_base(c.max, &|b| b == B::MaxContent);
    for (t, b) in tracks[range.clone()].iter_mut().zip(base) {
        t.base = b;
        t.limit = t.limit.max(b);
    }

    // Growth limits: likewise from the maximums. A limit not set yet
    // starts from the base size.
    let mut grow_limit = |want: f32, takes: &dyn Fn(TrackBreadth) -> bool| {
        let targets: Vec<usize> = (0..range.len())
            .filter(|&i| takes(tracks[at + i].max))
            .collect();
        if targets.is_empty() {
            return;
        }
        let mut limits: Vec<f32> = tracks[range.clone()]
            .iter()
            .map(|t| if t.limit.is_finite() { t.limit } else { t.base })
            .collect();
        let extra = want - gaps - limits.iter().sum::<f32>();
        distribute(&mut limits, &targets, |_| f32::INFINITY, extra);
        for i in targets {
            tracks[at + i].limit = limits[i];
        }
    };
    grow_limit(c.min, &|b| {
        matches!(b, B::Auto | B::MinContent | B::MaxContent)
    });
    grow_limit(c.max, &|b| matches!(b, B::Auto | B::MaxContent));
}

/// Size of `1fr` when the tracks in `range` fill `space` (§11.7.1):
/// flexible tracks whose base size is larger than their share keep it.
fn fr_size(tracks: &[Track], base: &[f32], range: Range<usize>, space: f32) -> f32 {
    let mut left = space;
    let mut flexible: Vec<usize> = Vec::new();
    for i in range {
        if tracks[i].flex > 0.0 {
            flexible.push(i);
        } else {
            left -= base[i];
        }
    }
    loop {
        let factors: f32 = flexible.iter().map(|&i| tracks[i].flex).sum();
        if flexible.is_empty() {
            return 0.0;
        }
        let fr = left.max(0.0) / factors.max(1.0);
        let before = flexible.len();
        flexible.retain(|&i| {
            let fits = fr * tracks[i].flex >= base[i];
            if !fits {
                left -= base[i];
            }
            fits
        });
        if flexible.len() == before {
            return fr;
        }
    }
}

// -------------------------------------------------------------------
// Internal helpers
// -------------------------------------------------------------------

/// Total size of `span` tracks starting at `start`, including the gaps
/// between them.
fn span_size(sizes: &[f32], start: usize, span: usize, gap: f32) -> f32 {
    let end = (start + span).min(sizes.len());
    if start >= end {
        return 0.0;
    }
    sizes[start..end].iter().sum::<f32>() + gap * (end - start - 1) as f32
}

/// Build a map from area name to `(col, row, col_span, row_span)` from
/// `grid-template-areas`. Dots (`.`) represent unnamed cells and are skipped.
///
/// Example:
/// ```text
/// "header header"
/// "sidebar main"
/// ```
/// Produces: `{ "header": (0, 0, 2, 1), "sidebar": (0, 1, 1, 1), "main": (1, 1, 1, 1) }`
fn build_area_map(areas: &[Vec<String>]) -> AreaMap<'_> {
    let mut map = HashMap::new();
    for (row, cells) in areas.iter().enumerate() {
        for (col, name) in cells.iter().enumerate() {
            if name.starts_with('.') || name.is_empty() {
                continue;
            }
            map.entry(name.as_str())
                .and_modify(|&mut (start_col, start_row, ref mut cs, ref mut rs)| {
                    // Extend the area to cover this cell.
                    let end_col = (col + 1).max(start_col + *cs);
                    let end_row = (row + 1).max(start_row + *rs);
                    *cs = end_col - start_col;
                    *rs = end_row - start_row;
                })
                .or_insert((col, row, 1, 1));
        }
    }
    map
}

/// Calculate cumulative offsets from track sizes and gap.
fn cumulative_offsets(sizes: &[f32], gap: f32) -> Vec<f32> {
    let mut offsets = Vec::with_capacity(sizes.len());
    let mut offset: f32 = 0.0;
    for &size in sizes {
        offsets.push(offset);
        offset += size + gap;
    }
    offsets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::{ComputedStyle, Dimension, Display, GridTrackSize};
    use crate::layout::block::TextMeasurer;

    struct FixedMeasurer;

    impl TextMeasurer for FixedMeasurer {
        fn measure_text(&self, text: &str, font_size: u16) -> u32 {
            oasis_types::backend::bitmap_measure_text(text, font_size)
        }
    }

    fn grid_style() -> ComputedStyle {
        ComputedStyle {
            display: Display::Grid,
            ..Default::default()
        }
    }

    /// Regression: auto-placement re-scanned a whole `span x span` area
    /// for every candidate start, one cell step at a time, so a few
    /// `span 1000` items in a 1000-track `dense` grid took ~1e9 steps
    /// each. Placement now skips past blocking cells, under a budget.
    #[test]
    fn hostile_auto_placement_is_bounded() {
        let mut items = vec![ItemSpec {
            f: Some(0),
            fs: MAX_TRACKS,
            g: Some(999),
            gs: 1,
        }];
        items.extend((0..20).map(|_| ItemSpec {
            f: None,
            fs: MAX_TRACKS,
            g: None,
            gs: MAX_TRACKS,
        }));
        items.extend((0..2000).map(|_| ItemSpec {
            f: None,
            fs: 1,
            g: None,
            gs: 1,
        }));
        let order: Vec<usize> = (0..items.len()).collect();
        let start = std::time::Instant::now();
        let placed = auto_place(&items, MAX_TRACKS, true, &order);
        assert_eq!(placed.len(), items.len());
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    /// Skipping past conflicts still finds the first free slot.
    #[test]
    fn auto_placement_skips_to_the_first_free_slot() {
        let items = [
            ItemSpec {
                f: Some(1),
                fs: 2,
                g: Some(0),
                gs: 1,
            },
            ItemSpec {
                f: None,
                fs: 2,
                g: None,
                gs: 1,
            },
            ItemSpec {
                f: None,
                fs: 1,
                g: None,
                gs: 1,
            },
        ];
        let placed = auto_place(&items, 4, true, &[0, 1, 2]);
        // 4 columns, [1, 3) taken in row 0: the 2-wide item can't start
        // at 0 (overlaps column 1), so it goes to row 1; the 1-wide one
        // fills column 0 of row 0 (dense).
        assert_eq!(placed[1], (0, 1, 2, 1));
        assert_eq!(placed[2], (0, 0, 1, 1));
    }

    /// An item that stretches to its column but needs `width`.
    fn item_style(width: f32, height: f32) -> ComputedStyle {
        ComputedStyle {
            display: Display::Block,
            min_width: Dimension::Px(width),
            height: Dimension::Px(height),
            ..Default::default()
        }
    }

    fn make_grid_container(style: ComputedStyle, children: Vec<LayoutBox>) -> LayoutBox {
        let mut lb = LayoutBox::new(BoxType::Grid, style, None);
        lb.children = children;
        lb.dimensions.content.x = 0.0;
        lb.dimensions.content.y = 0.0;
        lb.dimensions.content.width = 480.0;
        lb
    }

    fn make_item(width: f32, height: f32) -> LayoutBox {
        LayoutBox::new(BoxType::Block, item_style(width, height), None)
    }

    // -- Basic 2-column grid ---------------------------------------------

    #[test]
    fn grid_two_columns_px() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns =
            vec![GridTrackSize::Px(200.0), GridTrackSize::Px(200.0)].into();
        let mut container = make_grid_container(
            style,
            vec![
                make_item(100.0, 30.0),
                make_item(100.0, 30.0),
                make_item(100.0, 40.0),
                make_item(100.0, 40.0),
            ],
        );
        layout_grid(&mut container, 480.0, &m);

        // First row: items at col 0 and col 1.
        let x0 = container.children[0].dimensions.content.x;
        let x1 = container.children[1].dimensions.content.x;
        assert!(
            x0 < x1,
            "col 0 item should be left of col 1: x0={x0}, x1={x1}",
        );

        // Second row: items below first row.
        let y0 = container.children[0].dimensions.content.y;
        let y2 = container.children[2].dimensions.content.y;
        assert!(y2 > y0, "row 1 should be below row 0: y0={y0}, y2={y2}",);
    }

    // -- Fr units --------------------------------------------------------

    #[test]
    fn grid_fr_units_distribute_space() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)].into();
        let mut container =
            make_grid_container(style, vec![make_item(50.0, 30.0), make_item(50.0, 30.0)]);
        layout_grid(&mut container, 480.0, &m);

        // Each column should be 240px (480 / 2).
        let w0 = container.children[0].dimensions.content.width;
        let w1 = container.children[1].dimensions.content.width;
        assert!((w0 - 240.0).abs() < 2.0, "col 0 should be ~240px: got {w0}",);
        assert!((w1 - 240.0).abs() < 2.0, "col 1 should be ~240px: got {w1}",);
    }

    #[test]
    fn grid_mixed_px_and_fr() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Px(100.0), GridTrackSize::Fr(1.0)].into();
        let mut container =
            make_grid_container(style, vec![make_item(50.0, 30.0), make_item(50.0, 30.0)]);
        layout_grid(&mut container, 480.0, &m);

        // Col 0 = 100px fixed, Col 1 = 380px (remaining).
        let w0 = container.children[0].dimensions.content.width;
        let w1 = container.children[1].dimensions.content.width;
        assert!((w0 - 100.0).abs() < 2.0, "col 0 should be ~100px: got {w0}",);
        assert!((w1 - 380.0).abs() < 2.0, "col 1 should be ~380px: got {w1}",);
    }

    // -- Gap -------------------------------------------------------------

    #[test]
    fn grid_gap_adds_spacing() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)].into();
        style.column_gap = 10.0;
        style.row_gap = 10.0;
        let mut container =
            make_grid_container(style, vec![make_item(50.0, 30.0), make_item(50.0, 30.0)]);
        layout_grid(&mut container, 480.0, &m);

        // Available = 480 - 10 (gap) = 470. Each col = 235.
        let w0 = container.children[0].dimensions.content.width;
        assert!(
            (w0 - 235.0).abs() < 2.0,
            "col width with gap should be ~235px: got {w0}",
        );

        // Second item should be offset by col_width + gap.
        let x0 = container.children[0].dimensions.content.x;
        let x1 = container.children[1].dimensions.content.x;
        let spacing = x1 - x0;
        assert!(
            (spacing - 245.0).abs() < 2.0,
            "spacing between items should be ~245px: got {spacing}",
        );
    }

    // -- Row gap ---------------------------------------------------------

    #[test]
    fn grid_row_gap() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0)].into();
        style.column_gap = 10.0;
        style.row_gap = 10.0;
        let mut container =
            make_grid_container(style, vec![make_item(100.0, 30.0), make_item(100.0, 30.0)]);
        layout_grid(&mut container, 480.0, &m);

        let y0 = container.children[0].dimensions.content.y;
        let y1 = container.children[1].dimensions.content.y;
        let row_spacing = y1 - y0;
        // Should be item_height + gap = 30 + 10 = 40.
        assert!(
            (row_spacing - 40.0).abs() < 2.0,
            "row spacing should be ~40px: got {row_spacing}",
        );
    }

    // -- Empty container -------------------------------------------------

    #[test]
    fn grid_empty_container() {
        let m = FixedMeasurer;
        let mut container = make_grid_container(grid_style(), vec![]);
        layout_grid(&mut container, 480.0, &m);
        assert!(
            container.dimensions.content.height.abs() < 1.0,
            "empty grid height should be ~0",
        );
    }

    // -- Auto-placement with more items than columns --------------------

    #[test]
    fn grid_auto_placement_wraps_rows() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![
            GridTrackSize::Fr(1.0),
            GridTrackSize::Fr(1.0),
            GridTrackSize::Fr(1.0),
        ]
        .into();
        let mut container = make_grid_container(
            style,
            vec![
                make_item(50.0, 30.0),
                make_item(50.0, 30.0),
                make_item(50.0, 30.0),
                make_item(50.0, 30.0), // wraps to row 1
            ],
        );
        layout_grid(&mut container, 480.0, &m);

        // Item 3 (index 3) should be in row 1, col 0.
        let y0 = container.children[0].dimensions.content.y;
        let y3 = container.children[3].dimensions.content.y;
        assert!(y3 > y0, "item 3 should wrap to next row: y0={y0}, y3={y3}",);

        let x3 = container.children[3].dimensions.content.x;
        let x0 = container.children[0].dimensions.content.x;
        assert!(
            (x3 - x0).abs() < 2.0,
            "item 3 should be in col 0: x0={x0}, x3={x3}",
        );
    }

    // -- Container height calculation ------------------------------------

    #[test]
    fn grid_container_height_matches_rows() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)].into();
        style.column_gap = 5.0;
        style.row_gap = 5.0;
        let mut container = make_grid_container(
            style,
            vec![
                make_item(50.0, 30.0),
                make_item(50.0, 30.0),
                make_item(50.0, 40.0),
                make_item(50.0, 40.0),
            ],
        );
        layout_grid(&mut container, 480.0, &m);

        // 2 rows: 30 + 5 (gap) + 40 = 75, plus padding (0).
        let h = container.dimensions.content.height;
        assert!(
            (h - 75.0).abs() < 2.0,
            "container height should be ~75px: got {h}",
        );
    }

    // -- Helper tests ----------------------------------------------------

    #[test]
    fn cumulative_offsets_basic() {
        let sizes = [100.0, 200.0, 150.0];
        let offsets = cumulative_offsets(&sizes, 10.0);
        assert_eq!(offsets.len(), 3);
        assert!((offsets[0]).abs() < f32::EPSILON);
        assert!((offsets[1] - 110.0).abs() < f32::EPSILON);
        assert!((offsets[2] - 320.0).abs() < f32::EPSILON);
    }

    /// Track sizes in `space` with one item of each `content` size.
    fn sizes_of(tracks: &[GridTrackSize], content: &[f32], space: f32) -> Vec<f32> {
        let items: Vec<Contribution> = content
            .iter()
            .enumerate()
            .map(|(start, &c)| Contribution {
                start,
                span: 1,
                floor: c,
                min: c,
                max: c,
            })
            .collect();
        resolve_track_sizes(
            tracks,
            &items,
            0.0,
            Space::Definite(space),
            Some(space),
            true,
        )
    }

    #[test]
    fn resolve_track_sizes_all_fr() {
        let templates = vec![
            GridTrackSize::Fr(1.0),
            GridTrackSize::Fr(2.0),
            GridTrackSize::Fr(1.0),
        ];
        let sizes = sizes_of(&templates, &[50.0, 50.0, 50.0], 400.0);
        assert!((sizes[0] - 100.0).abs() < 0.1);
        assert!((sizes[1] - 200.0).abs() < 0.1);
        assert!((sizes[2] - 100.0).abs() < 0.1);
    }

    #[test]
    fn resolve_track_sizes_mixed() {
        let templates = vec![GridTrackSize::Px(100.0), GridTrackSize::Fr(1.0)];
        let sizes = sizes_of(&templates, &[50.0, 50.0], 400.0);
        assert!((sizes[0] - 100.0).abs() < 0.1);
        assert!((sizes[1] - 300.0).abs() < 0.1);
    }

    // -- Parse grid template tests (via ComputedStyle) -------------------

    #[test]
    fn parse_grid_template_fr_units() {
        use crate::css::parser::CssValue;
        let mut s = ComputedStyle::default();
        s.apply_declaration(
            "grid-template-columns",
            &CssValue::Keyword("1fr 2fr 1fr".into()),
            8.0,
        );
        assert_eq!(s.grid_template_columns.len(), 3);
        assert_eq!(s.grid_template_columns[0], GridTrackSize::Fr(1.0));
        assert_eq!(s.grid_template_columns[1], GridTrackSize::Fr(2.0));
        assert_eq!(s.grid_template_columns[2], GridTrackSize::Fr(1.0));
    }

    #[test]
    fn parse_grid_template_repeat() {
        use crate::css::parser::CssValue;
        let mut s = ComputedStyle::default();
        s.apply_declaration(
            "grid-template-columns",
            &CssValue::Keyword("repeat(3, 1fr)".into()),
            8.0,
        );
        assert_eq!(s.grid_template_columns.len(), 3);
        for track in s.grid_template_columns.iter() {
            assert_eq!(*track, GridTrackSize::Fr(1.0));
        }
    }

    #[test]
    fn parse_grid_template_mixed() {
        use crate::css::parser::CssValue;
        let mut s = ComputedStyle::default();
        s.apply_declaration(
            "grid-template-columns",
            &CssValue::Keyword("100px 1fr auto".into()),
            8.0,
        );
        assert_eq!(s.grid_template_columns.len(), 3);
        assert_eq!(s.grid_template_columns[0], GridTrackSize::Px(100.0),);
        assert_eq!(s.grid_template_columns[1], GridTrackSize::Fr(1.0));
        assert_eq!(s.grid_template_columns[2], GridTrackSize::Auto);
    }

    // -- Auto-repeat -----------------------------------------------------

    fn minmax_px_fr(px: f32) -> GridTrackSize {
        GridTrackSize::Minmax(TrackBreadth::Px(px), TrackBreadth::Fr(1.0))
    }

    fn auto_repeat_template(min_px: f32, fit: bool) -> GridTemplate {
        GridTemplate {
            tracks: Vec::new(),
            line_names: Vec::new(),
            auto_repeat: Some(crate::css::values::GridAutoRepeat {
                insert_at: 0,
                tracks: vec![minmax_px_fr(min_px)],
                line_names: Vec::new(),
                names_before: 0,
                fit,
            }),
        }
    }

    fn xs(container: &LayoutBox) -> Vec<f32> {
        container
            .children
            .iter()
            .map(|c| c.dimensions.content.x)
            .collect()
    }

    fn ys(container: &LayoutBox) -> Vec<f32> {
        container
            .children
            .iter()
            .map(|c| c.dimensions.content.y)
            .collect()
    }

    fn widths(container: &LayoutBox) -> Vec<f32> {
        container
            .children
            .iter()
            .map(|c| c.dimensions.content.width)
            .collect()
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn auto_repeat_count_matches_spec_formula() {
        let rep = [minmax_px_fr(200.0)];
        // 3 * 200 + 2 * 16 = 632 <= 800; 4 tracks would need 848.
        assert_eq!(auto_repeat_count(Some(800.0), &[], &rep, 16.0), 3);
        assert_eq!(auto_repeat_count(Some(1000.0), &[], &rep, 16.0), 4);
        // Never fewer than one repetition, even when nothing fits.
        assert_eq!(auto_repeat_count(Some(50.0), &[], &rep, 16.0), 1);
        // Indefinite container: one repetition.
        assert_eq!(auto_repeat_count(None, &[], &rep, 16.0), 1);
        // Fixed tracks and their gutters are subtracted first:
        // 100 + 10 + n*(200 + 10) <= 800 + ... -> n = 3.
        assert_eq!(
            auto_repeat_count(Some(800.0), &[GridTrackSize::Px(100.0)], &rep, 10.0),
            3
        );
        // Exact fit counts: 4 * 100 + 3 * 0 = 400.
        assert_eq!(
            auto_repeat_count(Some(400.0), &[], &[GridTrackSize::Px(100.0)], 0.0),
            4
        );
    }

    #[test]
    fn auto_fill_keeps_empty_tracks() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = auto_repeat_template(100.0, false);
        style.column_gap = 10.0;
        let mut c = make_grid_container(style, vec![make_item(10.0, 20.0), make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        // 4 columns fit (4*100 + 3*10 = 430); each is (480 - 30) / 4.
        let w = widths(&c);
        assert!(approx(w[0], 112.5), "auto-fill column width: {w:?}");
        assert!(approx(xs(&c)[1], 122.5), "second column x: {:?}", xs(&c));
    }

    #[test]
    fn auto_fit_collapses_empty_tracks() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = auto_repeat_template(100.0, true);
        style.column_gap = 10.0;
        let mut c = make_grid_container(style, vec![make_item(10.0, 20.0), make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        // Two used tracks share the whole width: (480 - 10) / 2.
        let w = widths(&c);
        assert!(approx(w[0], 235.0) && approx(w[1], 235.0), "{w:?}");
        assert!(approx(xs(&c)[1], 245.0));
    }

    // -- Placement -------------------------------------------------------

    fn three_col_style() -> ComputedStyle {
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Px(100.0); 3].into();
        style.column_gap = 10.0;
        style
    }

    #[test]
    fn span_placement_widens_item() {
        let m = FixedMeasurer;
        let mut first = make_item(10.0, 20.0);
        first.style.grid_column_start = GridLine::Span(2);
        let mut c = make_grid_container(three_col_style(), vec![first, make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(widths(&c)[0], 210.0), "{:?}", widths(&c));
        // The next item auto-places into column 3 of the same row.
        assert!(approx(xs(&c)[1], 220.0));
        assert!(approx(ys(&c)[1], ys(&c)[0]));
    }

    #[test]
    fn negative_line_spans_full_row() {
        let m = FixedMeasurer;
        let mut header = make_item(10.0, 20.0);
        header.style.grid_column_start = GridLine::Line(1);
        header.style.grid_column_end = GridLine::Line(-1);
        let mut c = make_grid_container(three_col_style(), vec![header, make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(widths(&c)[0], 320.0), "{:?}", widths(&c));
        // The second item wraps below the full-width header.
        assert!(ys(&c)[1] > ys(&c)[0]);
        assert!(approx(xs(&c)[1], 0.0));
    }

    #[test]
    fn explicit_line_placement() {
        let m = FixedMeasurer;
        let mut item = make_item(10.0, 20.0);
        item.style.grid_column_start = GridLine::Line(3);
        item.style.grid_row_start = GridLine::Line(2);
        let mut c = make_grid_container(three_col_style(), vec![make_item(10.0, 30.0), item]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(xs(&c)[1], 220.0));
        assert!(
            approx(ys(&c)[1], 30.0),
            "row 2 starts below row 1: {:?}",
            ys(&c)
        );
    }

    #[test]
    fn slash_syntax_via_apply_declaration() {
        use crate::css::parser::CssValue;
        let mut s = ComputedStyle::default();
        s.apply_declaration("grid-column", &CssValue::Keyword("2 / span 2".into()), 16.0);
        assert_eq!(s.grid_column_start, GridLine::Line(2));
        assert_eq!(s.grid_column_end, GridLine::Span(2));
        s.apply_declaration("grid-row", &CssValue::Keyword("1 / -1".into()), 16.0);
        assert_eq!(s.grid_row_start, GridLine::Line(1));
        assert_eq!(s.grid_row_end, GridLine::Line(-1));
        s.apply_declaration(
            "grid-area",
            &CssValue::Keyword("2 / 1 / 4 / 3".into()),
            16.0,
        );
        assert_eq!(s.grid_row_end, GridLine::Line(4));
        assert_eq!(s.grid_column_end, GridLine::Line(3));
        s.apply_declaration(
            "grid-auto-flow",
            &CssValue::Keyword("row dense".into()),
            16.0,
        );
        assert!(s.grid_auto_flow_dense && !s.grid_auto_flow_column);
    }

    fn span_items() -> Vec<LayoutBox> {
        let mut a = make_item(10.0, 20.0);
        a.style.grid_column_start = GridLine::Span(2);
        let mut b = make_item(10.0, 20.0);
        b.style.grid_column_start = GridLine::Span(2);
        vec![a, b, make_item(10.0, 20.0)]
    }

    #[test]
    fn sparse_flow_leaves_holes() {
        let m = FixedMeasurer;
        let mut c = make_grid_container(three_col_style(), span_items());
        layout_grid(&mut c, 480.0, &m);
        // Item 1 doesn't fit next to item 0, so it wraps; item 2 follows
        // it (sparse never goes back to the hole at row 1, column 3).
        assert!(approx(ys(&c)[2], ys(&c)[1]));
        assert!(approx(xs(&c)[2], 220.0));
    }

    #[test]
    fn dense_flow_backfills_holes() {
        let m = FixedMeasurer;
        let mut style = three_col_style();
        style.grid_auto_flow_dense = true;
        let mut c = make_grid_container(style, span_items());
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(ys(&c)[2], ys(&c)[0]), "dense backfills row 1");
        assert!(approx(xs(&c)[2], 220.0));
    }

    fn set_area(item: &mut LayoutBox, name: &str) {
        let line = GridLine::Named(name.into());
        item.style.grid_column_start = line.clone();
        item.style.grid_column_end = line.clone();
        item.style.grid_row_start = line.clone();
        item.style.grid_row_end = line;
    }

    #[test]
    fn named_areas_still_place_items() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Px(100.0), GridTrackSize::Fr(1.0)].into();
        style.grid_template_areas = vec![
            vec!["head".into(), "head".into()],
            vec!["side".into(), "main".into()],
        ];
        let mut main = make_item(10.0, 20.0);
        set_area(&mut main, "main");
        let mut head = make_item(10.0, 20.0);
        set_area(&mut head, "head");
        let mut side = make_item(10.0, 20.0);
        side.style.grid_column_start = GridLine::Named("side".into());
        side.style.grid_column_end = GridLine::Named("side".into());
        side.style.grid_row_start = GridLine::Named("side-start".into());
        let mut c = make_grid_container(style, vec![main, head, side]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(xs(&c)[0], 100.0) && approx(ys(&c)[0], 20.0));
        assert!(approx(widths(&c)[1], 480.0) && approx(ys(&c)[1], 0.0));
        assert!(approx(xs(&c)[2], 0.0) && approx(ys(&c)[2], 20.0));
    }

    // -- Track sizing ----------------------------------------------------

    #[test]
    fn percent_tracks_resolve_against_container() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns =
            vec![GridTrackSize::Percent(25.0), GridTrackSize::Percent(75.0)].into();
        let mut c = make_grid_container(style, vec![make_item(10.0, 20.0), make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(widths(&c)[0], 120.0) && approx(widths(&c)[1], 360.0));
    }

    #[test]
    fn minmax_flexible_track_respects_minimum() {
        // 1fr of 300px would be 100px, below the 150px floor: the minmax
        // track freezes at 150 and the plain fr tracks share the rest.
        let tracks = vec![
            minmax_px_fr(150.0),
            GridTrackSize::Fr(1.0),
            GridTrackSize::Fr(1.0),
        ];
        let sizes = sizes_of(&tracks, &[0.0; 3], 300.0);
        assert!(
            approx(sizes[0], 150.0) && approx(sizes[1], 75.0),
            "{sizes:?}"
        );
    }

    #[test]
    fn fr_rows_fill_definite_height() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.height = Dimension::Px(300.0);
        style.grid_template_rows = vec![GridTrackSize::Fr(1.0), GridTrackSize::Fr(2.0)].into();
        let mut c = make_grid_container(style, vec![make_item(10.0, 20.0), make_item(10.0, 20.0)]);
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(ys(&c)[1], 100.0), "{:?}", ys(&c));
        assert!(approx(c.dimensions.content.height, 300.0));
    }

    #[test]
    fn items_positioned_inside_container_padding_box() {
        // content.x/y is the content box; padding must not be added again.
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0)].into();
        let mut c = make_grid_container(style, vec![make_item(10.0, 20.0)]);
        c.dimensions.padding.left = 12.0;
        c.dimensions.padding.top = 7.0;
        c.dimensions.content.x = 12.0;
        c.dimensions.content.y = 7.0;
        layout_grid(&mut c, 480.0, &m);
        assert!(approx(xs(&c)[0], 12.0) && approx(ys(&c)[0], 7.0));
        assert!(approx(c.dimensions.content.height, 20.0));
    }

    #[test]
    fn descendants_follow_their_grid_item() {
        let m = FixedMeasurer;
        let mut style = grid_style();
        style.grid_template_columns = vec![GridTrackSize::Fr(1.0), GridTrackSize::Fr(1.0)].into();
        let mut second = make_item(10.0, 20.0);
        second.style.height = Dimension::Auto;
        second.children = vec![make_item(30.0, 15.0)];
        let mut c = make_grid_container(
            style,
            vec![make_item(10.0, 40.0), make_item(10.0, 40.0), second],
        );
        layout_grid(&mut c, 480.0, &m);
        let item = &c.children[2];
        let inner = &item.children[0];
        assert!(approx(
            inner.dimensions.content.x,
            item.dimensions.content.x
        ));
        assert!(approx(
            inner.dimensions.content.y,
            item.dimensions.content.y
        ));
        assert!(approx(item.dimensions.content.y, 40.0));
    }

    // -- End-to-end: stylesheet -> cascade -> layout ---------------------

    /// Lay out `html` with `css` at `width` and return the border boxes
    /// `(x, y, w)` of the first grid container's children.
    fn card_boxes(html: &str, css: &str, width: f32) -> Vec<(f32, f32, f32)> {
        use crate::css::cascade::{CascadeContext, style_tree};
        use crate::css::parser::Stylesheet;
        use crate::html::tokenizer::Tokenizer;
        use crate::html::tree_builder::TreeBuilder;
        use crate::layout::block::build_layout_tree;

        fn find_grid(b: &LayoutBox) -> Option<&LayoutBox> {
            if matches!(b.box_type, BoxType::Grid) {
                return Some(b);
            }
            b.children.iter().find_map(find_grid)
        }

        let doc = TreeBuilder::build(Tokenizer::new(html).tokenize());
        let ua = crate::css::default::default_stylesheet();
        let author = Stylesheet::parse(css);
        let sheets = vec![ua, &author];
        let styles = style_tree(&doc, &sheets, &[], &CascadeContext::default());
        let root = build_layout_tree(
            &doc,
            &styles,
            &crate::SimpleTextMeasurer,
            width,
            600.0,
            None,
            &std::collections::HashMap::new(),
        );
        let grid = find_grid(&root).expect("grid container");
        grid.children
            .iter()
            .map(|c| {
                let bb = c.dimensions.border_box();
                (bb.x, bb.y, bb.width)
            })
            .collect()
    }

    #[test]
    fn responsive_card_grid_reflows_with_width() {
        let html = "<html><body><div class=\"cards\">\
            <div class=\"card\">a</div><div class=\"card\">b</div>\
            <div class=\"card\">c</div><div class=\"card\">d</div>\
            <div class=\"card\">e</div></div></body></html>";
        let css = "body { margin: 0 } \
            .cards { display: grid; gap: 20px; \
                     grid-template-columns: repeat(auto-fill, minmax(200px, 1fr)); } \
            .card { height: 50px; } \
            .card:first-child { grid-column: 1 / -1; }";

        // 800px: 3 columns ((800 + 20) / 220 = 3.7) of (800 - 40) / 3.
        let wide = card_boxes(html, css, 800.0);
        assert_eq!(wide.len(), 5);
        assert!(approx(wide[0].2, 800.0), "hero spans the row: {wide:?}");
        let col = (800.0 - 40.0) / 3.0;
        assert!(approx(wide[1].2, col), "{wide:?}");
        assert!(approx(wide[2].0, col + 20.0), "{wide:?}");
        assert!(
            approx(wide[1].1, wide[3].1),
            "b, c, d share a row: {wide:?}"
        );
        assert!(approx(wide[4].1, wide[1].1 + 70.0), "e wraps: {wide:?}");

        // 440px: 2 columns ((440 + 20) / 220 = 2.09) of 210px.
        let narrow = card_boxes(html, css, 440.0);
        assert!(approx(narrow[0].2, 440.0), "{narrow:?}");
        assert!(approx(narrow[1].2, 210.0), "{narrow:?}");
        assert!(approx(narrow[2].0, 230.0), "{narrow:?}");
        assert!(
            approx(narrow[3].0, narrow[1].0),
            "d wraps under b: {narrow:?}"
        );
        assert!(approx(narrow[3].1, narrow[1].1 + 70.0), "{narrow:?}");
    }
}
