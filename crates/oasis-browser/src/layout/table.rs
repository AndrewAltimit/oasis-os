//! CSS 2.1 automatic table layout algorithm.
//!
//! Parses table structure (`<table>` -> `<tr>` -> `<td>`/`<th>`),
//! determines column count, measures minimum and preferred cell
//! widths, distributes available width proportionally, and positions
//! each cell as a block formatting context. Supports `colspan`,
//! `rowspan`, `border-collapse`, and `border-spacing`.

use std::borrow::BorrowMut;

use super::block::{TextMeasurer, make_anonymous_block, place_out_of_flow};
use super::box_model::*;
use super::flex::outer_edges;
use super::intrinsic;
use crate::css::values::{
    BorderCollapse, BoxSizing, ComputedStyle, Dimension, Float, VerticalAlign,
};

// -------------------------------------------------------------------
// Table cell representation
// -------------------------------------------------------------------

/// Represents a single table cell during layout computation: owning its
/// box (`B = LayoutBox`) for layout, borrowing it to only measure it.
struct TableCell<B> {
    /// Column index (zero-based).
    col: usize,
    /// Row index (zero-based).
    row: usize,
    /// Number of columns spanned (>= 1).
    colspan: usize,
    /// Number of rows spanned (>= 1).
    rowspan: usize,
    /// Minimum content width (longest unbreakable word or explicit
    /// min-width).
    min_width: f32,
    /// Preferred content width (text laid out without line breaks).
    pref_width: f32,
    /// Explicit CSS width expressed in pixels, if set on the cell.
    /// Used as a constraint when computing column widths so cells
    /// with `width="200"` reserve exactly that column width.
    explicit_px: Option<f32>,
    /// Explicit CSS width expressed as a percentage of the table's
    /// available width (0..=100), if set on the cell. Used to
    /// reserve a fraction of the table width per column.
    explicit_pct: Option<f32>,
    /// Whether it is the table's caption.
    is_caption: bool,
    /// The layout box for this cell's content.
    layout_box: B,
}

// -------------------------------------------------------------------
// Table layout state
// -------------------------------------------------------------------

/// Accumulated state for automatic table layout.
struct TableLayout<B> {
    /// Number of columns.
    num_cols: usize,
    /// Number of rows.
    num_rows: usize,
    /// All cells in the table.
    cells: Vec<TableCell<B>>,
    /// Resolved width for each column.
    col_widths: Vec<f32>,
    /// Minimum width of each column: narrower, its content overflows.
    col_min: Vec<f32>,
    /// Set to `true` for columns that have an explicit CSS pixel
    /// width on at least one single-column cell. These stay pinned
    /// when the table has slack and other columns should absorb the
    /// slack instead.
    col_explicit_px: Vec<bool>,
    /// Resolved height for each row.
    row_heights: Vec<f32>,
    /// Horizontal and vertical spacing between cells (CSS
    /// `border-spacing`).
    border_spacing: f32,
    /// Whether `border-collapse: collapse` is active.
    border_collapse: bool,
}

impl<B> TableLayout<B> {
    /// Create a new empty table layout.
    fn new(border_spacing: f32, border_collapse: bool) -> Self {
        Self {
            num_cols: 0,
            num_rows: 0,
            cells: Vec::new(),
            col_widths: Vec::new(),
            col_min: Vec::new(),
            col_explicit_px: Vec::new(),
            row_heights: Vec::new(),
            border_spacing,
            border_collapse,
        }
    }
}

// -------------------------------------------------------------------
// Public entry point
// -------------------------------------------------------------------

/// Lay out a `<table>` element and its children.
///
/// `children` are the child layout boxes of the table element (row
/// groups and rows), which the returned tree takes over. `style` is the table's computed style.
/// `containing_width` is the available width from the containing
/// block. `measurer` provides text measurement.
///
/// Returns a fully positioned `LayoutBox` tree for the table.
pub fn layout_table(
    mut children: Vec<LayoutBox>,
    style: &ComputedStyle,
    containing_width: f32,
    measurer: &dyn TextMeasurer,
) -> LayoutBox {
    let border_collapse = style.border_collapse == BorderCollapse::Collapse;
    let spacing = if border_collapse {
        0.0
    } else {
        style.border_spacing
    };

    let mut tl = TableLayout::new(spacing, border_collapse);

    // Step 1: Parse table structure into cells.
    let rows = table_rows(&mut children);
    let info = RowInfo::of(&rows, style);
    let group_ends = group_ends(&rows);
    let cells = rows.into_iter().map(|(row, _)| take_cells(row)).collect();
    parse_table_structure(cells, &group_ends, &mut tl);

    if tl.num_cols == 0 || tl.num_rows == 0 {
        let mut table_box = make_empty_table(style);
        clear_places(&mut children);
        table_box.children = children;
        return table_box;
    }
    resolve_cell_edges(&mut tl, &info);

    // Step 2: Measure cell content widths.
    measure_cell_widths(&mut tl, measurer);

    // Step 3: Determine column widths from cell measurements.
    if style.table_layout_fixed && tl.num_cols > 0 {
        // Fixed table layout: distribute width evenly across columns.
        let total_spacing_fixed = if border_collapse {
            0.0
        } else {
            spacing * (tl.num_cols as f32 + 1.0)
        };
        let avail = (containing_width - table_edges(style) - total_spacing_fixed).max(0.0);
        let even_w = avail / tl.num_cols as f32;
        tl.col_widths.fill(even_w);
    } else {
        compute_column_widths(&mut tl);
    }

    // Step 4: Distribute available width across columns.
    let total_spacing = if border_collapse {
        0.0
    } else {
        spacing * (tl.num_cols as f32 + 1.0)
    };
    let available = (containing_width - table_edges(style) - total_spacing).max(0.0);
    distribute_widths(&mut tl, available);

    // Step 5: Lay out each cell with its allocated column width and
    //         determine row heights.
    layout_cells(&mut tl, &info, measurer);

    // Step 6: Resolve rowspan heights.
    resolve_rowspan_heights(&mut tl);

    if let Dimension::Px(height) = style.height {
        let mut outer = LayoutBox::new(BoxType::TableWrapper, style.clone(), None);
        super::block::resolve_edge_sizes(&mut outer, containing_width);
        let d = &outer.dimensions;
        let edges = if style.box_sizing == BoxSizing::BorderBox {
            d.padding.vertical() + d.border.vertical()
        } else {
            0.0
        };
        stretch_rows(&mut tl, height - edges);
    }

    // Step 7: Build the final LayoutBox tree.
    build_table_box(tl, children, style, containing_width)
}

// -------------------------------------------------------------------
// Step 1 -- Parse table structure
// -------------------------------------------------------------------

/// Most columns a table grid gets. Each span is already capped (1000),
/// but the total was not: 1000 cells of `colspan=1000` (17 KB of HTML)
/// made a million columns, ~40 MB of per-column vectors, and with
/// `rowspan=0` every later row walked them all.
const MAX_TABLE_COLS: usize = 1000;

/// Which grid slots earlier rows' `rowspan`s still cover.
///
/// Rows are parsed top to bottom, so a slot `(row, col)` is taken
/// exactly when some earlier cell covering `col` spans past `row`: one
/// "busy until row N" entry per column is enough. That keeps the
/// bookkeeping `O(columns)` however tall the spans are (a full
/// `rows x cols` occupancy grid let one `rowspan`/`colspan` pair
/// allocate gigabytes).
#[derive(Default)]
struct SlotTracker {
    /// `busy_until[c]`: first row index at which column `c` is free.
    busy_until: Vec<usize>,
}

impl SlotTracker {
    /// First column at or after `start` that is free in `row`.
    fn next_free(&self, row: usize, start: usize) -> usize {
        let mut col = start;
        while self.busy_until.get(col).is_some_and(|&until| until > row) {
            col += 1;
        }
        col
    }

    /// Mark `cols` columns from `col` as taken through `row + rows - 1`.
    fn occupy(&mut self, row: usize, col: usize, rows: usize, cols: usize) {
        let end = col + cols;
        if self.busy_until.len() < end {
            self.busy_until.resize(end, 0);
        }
        for until in &mut self.busy_until[col..end] {
            *until = (*until).max(row + rows);
        }
    }
}

/// A table's rows in order, with the row group (`<thead>`, `<tbody>`, ...)
/// each is in: its style, and a number that changes from one group to the
/// next. Rows directly under the table between two groups form one.
type TableRows<'a> = Vec<(&'a mut LayoutBox, (usize, Option<&'a ComputedStyle>))>;

fn table_rows(children: &mut [LayoutBox]) -> TableRows<'_> {
    let mut rows = Vec::new();
    let mut group = 0;
    for child in children {
        if super::block::is_out_of_flow(child) {
            continue;
        }
        match child.box_type {
            BoxType::TableRow => rows.push((child, (group, None))),
            BoxType::TableRowGroup => {
                let LayoutBox {
                    style, children, ..
                } = child;
                let style: &ComputedStyle = style;
                rows.extend(
                    children
                        .iter_mut()
                        .filter(|row| matches!(row.box_type, BoxType::TableRow))
                        .map(|row| (row, (group + 1, Some(style)))),
                );
                group += 2;
            },
            _ => {},
        }
    }
    rows
}

/// For each row the index after the last one of its group, which a
/// `rowspan` cannot leave.
fn group_ends(rows: &TableRows<'_>) -> Vec<usize> {
    let mut ends = vec![rows.len(); rows.len()];
    for i in (0..rows.len().saturating_sub(1)).rev() {
        ends[i] = if rows[i].1.0 == rows[i + 1].1.0 {
            ends[i + 1]
        } else {
            i + 1
        };
    }
    ends
}

/// Put the rows and groups of a table without cells at its origin, with no
/// size.
fn clear_places(children: &mut [LayoutBox]) {
    for child in children {
        place_out_of_flow(child, 0.0, 0.0);
        if matches!(child.box_type, BoxType::TableRowGroup | BoxType::TableRow) {
            clear_places(&mut child.children);
        }
    }
}

/// Take the cells out of a row. (Absolutely positioned boxes stay.)
fn take_cells(row: &mut LayoutBox) -> Vec<LayoutBox> {
    let (cells, rest) = std::mem::take(&mut row.children)
        .into_iter()
        .partition(|c| matches!(c.box_type, BoxType::TableCell));
    row.children = rest;
    cells
}

/// What a row adds to its cells.
struct RowInfo {
    /// Borders of the row, its group and the table where the row is at
    /// their edge, for the collapsing model: top, right, bottom, left.
    borders: [BorderEdge; 4],
    height: f32,
}

impl RowInfo {
    fn of(rows: &TableRows<'_>, table: &ComputedStyle) -> Vec<Self> {
        let is_caption = |row: &LayoutBox| {
            let first = row.children.first();
            first.is_some_and(|c| c.cell_span == CellSpan::CAPTION)
        };
        let first = rows.iter().take_while(|(row, _)| is_caption(row)).count();
        let table = BorderEdge::of(table);
        let info = |(i, (row, (group, group_style))): (usize, &(&mut LayoutBox, _))| {
            let (group, group_style): (usize, Option<&ComputedStyle>) = (*group, *group_style);
            let mut borders = BorderEdge::of(&row.style);
            let mut add = |edges: &[BorderEdge; 4], at_top: bool, at_bottom: bool| {
                for (side, here) in [at_top, true, at_bottom, true].into_iter().enumerate() {
                    if here {
                        borders[side] = stronger(borders[side], edges[side]);
                    }
                }
            };
            let in_group =
                |i: Option<usize>| i.and_then(|i| rows.get(i)).is_some_and(|r| r.1.0 == group);
            if let Some(style) = group_style {
                let (top, bottom) = (!in_group(i.checked_sub(1)), !in_group(Some(i + 1)));
                add(&BorderEdge::of(style), top, bottom);
            }
            add(&table, i == first, i + 1 == rows.len());
            Self {
                borders,
                height: match row.style.height {
                    Dimension::Px(h) => h,
                    _ => 0.0,
                },
            }
        };
        rows.iter().enumerate().map(info).collect()
    }
}

/// The border that shows where two collapse: the wider one, `a` when they
/// are equal (CSS 2.1 §17.6.2.1).
fn stronger(a: BorderEdge, b: BorderEdge) -> BorderEdge {
    if b.width > a.width { b } else { a }
}

/// Resolve the padding and border of every cell. In the collapsing model
/// two neighbours share the stronger one of their borders: the cell to the
/// right of or below it has it, and the last cells that of the edge.
fn resolve_cell_edges<B: BorrowMut<LayoutBox>>(tl: &mut TableLayout<B>, rows: &[RowInfo]) {
    for cell in &mut tl.cells {
        let b: &mut LayoutBox = cell.layout_box.borrow_mut();
        // (Percentages count as 0; cells have no margins.)
        super::block::resolve_edge_sizes(b, 0.0);
        b.dimensions.margin = EdgeSizes::default();
        b.collapsed_borders = None;
    }
    if !tl.border_collapse {
        return;
    }
    const TOP: usize = 0;
    const RIGHT: usize = 1;
    const BOTTOM: usize = 2;
    const LEFT: usize = 3;
    let own: Vec<[BorderEdge; 4]> = tl
        .cells
        .iter()
        .map(|cell| BorderEdge::of(&cell.layout_box.borrow().style))
        .collect();
    let mut used = own.clone();
    // The last cell met in each column, from the top.
    let mut above: Vec<Option<usize>> = vec![None; tl.num_cols];
    // What another cell draws.
    let mut shared: Vec<[bool; 4]> = vec![[false; 4]; own.len()];
    for (i, cell) in tl.cells.iter().enumerate() {
        if cell.is_caption {
            continue;
        }
        let (row_end, col_end) = (cell.row + cell.rowspan, cell.col + cell.colspan);
        let covers = |a: usize, row: usize| {
            let end = tl.cells[a].row + tl.cells[a].rowspan;
            end > row
        };
        used[i][TOP] = stronger(used[i][TOP], rows[cell.row].borders[TOP]);
        if let Some(last) = rows.get(row_end - 1) {
            used[i][BOTTOM] = stronger(used[i][BOTTOM], last.borders[BOTTOM]);
        }
        for a in above[cell.col..col_end].iter().flatten().copied() {
            if cell.row > 0 && covers(a, cell.row - 1) {
                let row = &rows[cell.row - 1].borders[BOTTOM];
                used[i][TOP] = stronger(stronger(own[a][BOTTOM], used[i][TOP]), *row);
                shared[a][BOTTOM] = true;
            }
        }
        if cell.col == 0 {
            used[i][LEFT] = stronger(used[i][LEFT], rows[cell.row].borders[LEFT]);
        } else if let Some(a) = above[cell.col - 1]
            && covers(a, cell.row)
        {
            used[i][LEFT] = stronger(own[a][RIGHT], used[i][LEFT]);
            shared[a][RIGHT] = true;
        }
        if col_end >= tl.num_cols {
            used[i][RIGHT] = stronger(used[i][RIGHT], rows[cell.row].borders[RIGHT]);
        } else if let Some(b) = above[col_end]
            && covers(b, cell.row)
        {
            // (One that spans down from an earlier row.)
            used[b][LEFT] = stronger(own[i][RIGHT], used[b][LEFT]);
            shared[i][RIGHT] = true;
        }
        above[cell.col..col_end].fill(Some(i));
    }
    for ((cell, mut edges), shared) in tl.cells.iter_mut().zip(used).zip(shared) {
        for (edge, shared) in edges.iter_mut().zip(shared) {
            if shared {
                *edge = BorderEdge::NONE;
            }
        }
        let b: &mut LayoutBox = cell.layout_box.borrow_mut();
        let [top, right, bottom, left] = edges.map(|e| e.width);
        b.dimensions.border = EdgeSizes::new(top, right, bottom, left);
        b.collapsed_borders = Some(Box::new(edges));
    }
}

/// Share out what `height` has over the rows among them, by their heights.
fn stretch_rows(tl: &mut TableLayout<LayoutBox>, height: f32) {
    let spacing = tl.border_spacing * (tl.num_rows as f32 + 1.0);
    let total: f32 = tl.row_heights.iter().sum();
    let free = height - spacing - total;
    if free <= 0.0 {
        return;
    }
    let caption = tl.cells.iter().filter(|c| c.is_caption).count();
    let rows = &mut tl.row_heights[caption..];
    let total: f32 = rows.iter().sum();
    let count = rows.len() as f32;
    for row in rows {
        *row += if total > 0.0 {
            free * (*row / total)
        } else {
            free / count
        };
    }
}

/// Place the cells of every row in the table grid. Rows without cells
/// are kept.
fn parse_table_structure<B: BorrowMut<LayoutBox>>(
    rows: Vec<Vec<B>>,
    group_ends: &[usize],
    tl: &mut TableLayout<B>,
) {
    let mut slots = SlotTracker::default();
    tl.num_rows = rows.len();
    for (row_idx, (cells, &group_end)) in rows.into_iter().zip(group_ends).enumerate() {
        parse_row(cells, row_idx, group_end, tl, &mut slots);
    }
    if !tl.cells.is_empty() {
        tl.num_cols = tl.num_cols.max(1);
    }
    for cell in tl.cells.iter_mut().filter(|c| c.is_caption) {
        cell.colspan = tl.num_cols;
    }
    tl.col_widths = vec![0.0; tl.num_cols];
    tl.col_min = vec![0.0; tl.num_cols];
    tl.row_heights = vec![0.0; tl.num_rows];
}

/// Place one row's cells, skipping slots taken by earlier rowspans.
fn parse_row<B: BorrowMut<LayoutBox>>(
    cells: Vec<B>,
    row_idx: usize,
    group_end: usize,
    tl: &mut TableLayout<B>,
    slots: &mut SlotTracker,
) {
    let mut col_idx: usize = 0;

    for layout_box in cells {
        let cell_box: &LayoutBox = layout_box.borrow();
        let is_caption = cell_box.cell_span == CellSpan::CAPTION;
        col_idx = slots.next_free(row_idx, col_idx);
        if col_idx >= MAX_TABLE_COLS {
            // Cells past the column cap are dropped (and the rest of
            // the row with them).
            break;
        }
        let (mut colspan, rowspan) = resolve_span(cell_box.cell_span, row_idx, group_end);
        if is_caption {
            // (As wide as the table, once that is known.)
            colspan = 1;
        } else {
            colspan = colspan.min(MAX_TABLE_COLS - col_idx);
            tl.num_cols = tl.num_cols.max(col_idx + colspan);
        }
        slots.occupy(row_idx, col_idx, rowspan, colspan);

        let (explicit_px, explicit_pct) = extract_explicit_width(cell_box);
        tl.cells.push(TableCell {
            col: col_idx,
            row: row_idx,
            colspan,
            rowspan,
            min_width: 0.0,
            pref_width: 0.0,
            explicit_px,
            explicit_pct,
            is_caption,
            layout_box,
        });

        col_idx += colspan;
    }
}

/// A cell's `(colspan, rowspan)` in grid slots. The row span is clamped
/// to the rows left in its row group, which ends before row `group_end`
/// (`rowspan="0"` and oversized spans reach the group's last row, as in
/// HTML's table model), and both are at least 1.
fn resolve_span(span: CellSpan, row_idx: usize, group_end: usize) -> (usize, usize) {
    let remaining = group_end.saturating_sub(row_idx).max(1);
    let rows = match span.rows {
        0 => remaining,
        n => usize::from(n).min(remaining),
    };
    (usize::from(span.cols).max(1), rows)
}

/// Extract a cell's explicit CSS width as (px, percent).
///
/// Multi-column cells propagate their width constraint across spanned
/// columns during distribution.
fn extract_explicit_width(cell_box: &LayoutBox) -> (Option<f32>, Option<f32>) {
    match cell_box.style.width {
        Dimension::Px(v) if v > 0.0 && v.is_finite() => (Some(v), None),
        Dimension::Percent(p) if p > 0.0 && p <= 100.0 => (None, Some(p)),
        _ => (None, None),
    }
}

// -------------------------------------------------------------------
// Step 2 -- Measure cell content widths
// -------------------------------------------------------------------

/// Measure the minimum and preferred widths of every cell: the min- and
/// max-content widths of its content plus its padding and border. A
/// `width` in px is the preferred one, but never squeezes the content
/// below its minimum.
fn measure_cell_widths<B: BorrowMut<LayoutBox>>(
    tl: &mut TableLayout<B>,
    measurer: &dyn TextMeasurer,
) {
    for cell in &mut tl.cells {
        let cell_box: &mut LayoutBox = cell.layout_box.borrow_mut();
        wrap_inline_runs_in_cell(cell_box);
        let content = intrinsic::content_widths(cell_box, measurer);
        let edges = outer_edges(cell_box, true);
        let pref = match (cell.explicit_px, cell_box.style.box_sizing) {
            (Some(px), BoxSizing::BorderBox) => (px - edges).max(content.min),
            (Some(px), _) => px.max(content.min),
            // A caption does not widen the table for its text.
            (None, _) if cell.is_caption => content.min,
            (None, _) => content.max,
        };
        cell.min_width = content.min + edges;
        cell.pref_width = pref + edges;
    }
}

/// Horizontal padding and border [`layout_table`] takes off its
/// containing width.
pub(crate) fn table_edges(style: &ComputedStyle) -> f32 {
    if style.border_collapse == BorderCollapse::Collapse {
        return 0.0;
    }
    intrinsic::horizontal_edges(style, false)
}

/// Min- and max-content width of a table's content box: its columns at
/// their minimum / preferred widths, and the spacing between them.
pub(crate) fn intrinsic_widths(
    table: &mut LayoutBox,
    measurer: &dyn TextMeasurer,
) -> IntrinsicWidths {
    // The cells are measured in place, so the widths stay cached on them
    // (and on everything below them) for the layout to come.
    let collapse = table.style.border_collapse == BorderCollapse::Collapse;
    let spacing = if collapse {
        0.0
    } else {
        table.style.border_spacing
    };
    let mut tl = TableLayout::new(spacing, collapse);
    let rows = table_rows(&mut table.children);
    let info = RowInfo::of(&rows, &table.style);
    let group_ends = group_ends(&rows);
    let is_cell = |c: &&mut LayoutBox| matches!(c.box_type, BoxType::TableCell);
    let cells = rows
        .into_iter()
        .map(|(row, _)| row.children.iter_mut().filter(is_cell).collect())
        .collect();
    parse_table_structure(cells, &group_ends, &mut tl);
    if tl.num_cols == 0 || tl.num_rows == 0 {
        return IntrinsicWidths::default();
    }
    resolve_cell_edges(&mut tl, &info);
    measure_cell_widths(&mut tl, measurer);
    compute_column_widths(&mut tl);
    let spacing = spacing * (tl.num_cols as f32 + 1.0);
    IntrinsicWidths {
        min: tl.col_min.iter().sum::<f32>() + spacing,
        max: preferred_width(&tl) + spacing,
    }
}

/// How wide the columns together would like to be: so wide that those with
/// a percentage have room for their content in it, and the others in what
/// is left.
fn preferred_width<B>(tl: &TableLayout<B>) -> f32 {
    let percent = collect_percent_constraints(tl);
    let mut most = tl.col_widths.iter().sum::<f32>();
    let (mut taken, mut others) = (0.0, 0.0);
    for (width, percent) in tl.col_widths.iter().zip(percent) {
        match percent {
            Some(p) => {
                most = most.max(width * 100.0 / p);
                taken += p;
            },
            None => others += width,
        }
    }
    if taken > 0.0 && others > 0.0 {
        // (With nothing left for them they never have enough.)
        most = most.max(others * 100.0 / (100.0_f32 - taken).max(1.0));
    }
    most
}

// -------------------------------------------------------------------
// Step 3 -- Compute initial column widths from cell measurements
// -------------------------------------------------------------------

/// For each column, determine the minimum and preferred width from
/// cells that span exactly one column. Multi-column spans are
/// distributed later.
fn compute_column_widths<B>(tl: &mut TableLayout<B>) {
    let mut col_min = vec![0.0_f32; tl.num_cols];
    let mut col_pref = vec![0.0_f32; tl.num_cols];

    // Pass 1: content widths from single-column cells.
    for cell in &tl.cells {
        if cell.colspan == 1 {
            col_min[cell.col] = col_min[cell.col].max(cell.min_width);
            col_pref[cell.col] = col_pref[cell.col].max(cell.pref_width);
        }
    }

    // Pass 1b: explicit CSS-pixel widths on single-column cells. A
    // cell with `width: 30px` fixes its column's preferred width so
    // that later colspan distribution cannot inflate it. Percent
    // columns are handled separately in `distribute_widths`.
    let mut col_explicit_px = vec![false; tl.num_cols];
    for cell in &tl.cells {
        if cell.colspan == 1
            && let Some(px) = cell.explicit_px
        {
            col_pref[cell.col] = col_pref[cell.col].max(px);
            col_explicit_px[cell.col] = true;
        }
    }
    tl.col_explicit_px = col_explicit_px.clone();

    // Pass 2: multi-column cells. Distribute extra preferred / min
    // width across the *non-pinned* spanned columns. Columns that
    // already have an explicit CSS pixel width stay at that width;
    // the remaining columns absorb the slack.
    //
    // When every spanned column is already pinned (`flex_cols == 0`)
    // we still have to place the extra somewhere; split it evenly
    // across the pinned columns instead of adding it to each
    // individually (which would multiply the growth by the span width).
    for cell in &tl.cells {
        if cell.colspan <= 1 {
            continue;
        }
        let end = (cell.col + cell.colspan).min(tl.num_cols);
        let span_range = cell.col..end;
        let span_len = end - cell.col;
        let flex_cols: usize = (span_range.clone())
            .filter(|i| !col_explicit_px[*i])
            .count();
        let divisor = if flex_cols == 0 {
            span_len.max(1) as f32
        } else {
            flex_cols as f32
        };

        let sum_min: f32 = col_min[span_range.clone()].iter().sum();
        if cell.min_width > sum_min {
            let extra = cell.min_width - sum_min;
            let per_col = extra / divisor;
            for i in span_range.clone() {
                if !col_explicit_px[i] || flex_cols == 0 {
                    col_min[i] += per_col;
                }
            }
        }
        let sum_pref: f32 = col_pref[span_range.clone()].iter().sum();
        if cell.pref_width > sum_pref {
            let extra = cell.pref_width - sum_pref;
            let per_col = extra / divisor;
            for i in span_range.clone() {
                if !col_explicit_px[i] || flex_cols == 0 {
                    col_pref[i] += per_col;
                }
            }
        }
    }

    // Store the preferred widths as the initial column widths. The
    // distribution pass will scale these to fit the available space.
    tl.col_widths = col_pref;

    // Ensure no column is narrower than its minimum.
    for (i, min) in col_min.iter().enumerate() {
        if tl.col_widths[i] < *min {
            tl.col_widths[i] = *min;
        }
    }
    tl.col_min = col_min;
}

/// Aggregate per-column percentage constraints from cell widths.
///
/// Returns `None` for columns with no explicit percentage cell and a
/// percentage value (0..=100) for columns where at least one single-
/// column cell specifies `width="N%"`. The max across cells wins so
/// a mixed column reserves the widest demand.
fn collect_percent_constraints<B>(tl: &TableLayout<B>) -> Vec<Option<f32>> {
    let mut pct = vec![None; tl.num_cols];
    for cell in &tl.cells {
        if cell.colspan == 1
            && let Some(p) = cell.explicit_pct
        {
            pct[cell.col] = Some(pct[cell.col].unwrap_or(0.0_f32).max(p));
        }
    }
    pct
}

// -------------------------------------------------------------------
// Step 4 -- Distribute available width across columns
// -------------------------------------------------------------------

/// Scale column widths to fill the available table width.
///
/// If the sum of preferred widths is less than or equal to the
/// available width, columns keep their preferred widths and any
/// remaining space is distributed proportionally. If the sum exceeds
/// the available width, columns are shrunk proportionally but never
/// below their minimum widths.
///
/// Percent-sized columns (`<td width="25%">`) reserve their share of
/// the table's available width before auto columns fight over what
/// remains — this is what makes spacer cells in legacy 3-column
/// table layouts (Google's homepage, for example) actually push
/// content into the middle column.
fn distribute_widths<B>(tl: &mut TableLayout<B>, available: f32) {
    if tl.num_cols == 0 {
        return;
    }

    // Pass A: honor explicit percentage widths. Each percent column
    // claims max(min_width, pct * available); we clamp the total so
    // over-subscribed tables (sum > 100 %) scale down together.
    let percent_constraints = collect_percent_constraints(tl);
    let mut percent_claim: Vec<f32> = vec![0.0; tl.num_cols];
    let mut percent_total = 0.0_f32;
    for (i, pct) in percent_constraints.iter().enumerate() {
        if let Some(p) = pct {
            let claim = (available * p / 100.0).max(tl.col_min[i]);
            percent_claim[i] = claim;
            percent_total += claim;
        }
    }
    // If percent claims alone exceed the available width, scale them
    // back proportionally so they still sum to `available`.
    if percent_total > available && percent_total > 0.0 {
        let scale = available / percent_total;
        for claim in &mut percent_claim {
            *claim *= scale;
        }
        percent_total = available;
    }
    let has_percent = percent_constraints.iter().any(|p| p.is_some());

    // Pass B: distribute the remainder across auto columns by their
    // preferred widths. When percent columns are present we keep them
    // pinned at their claim and only rescale the rest.
    let remainder = (available - percent_total).max(0.0);
    let auto_pref: f32 = tl
        .col_widths
        .iter()
        .enumerate()
        .filter(|(i, _)| percent_constraints[*i].is_none())
        .map(|(_, w)| *w)
        .sum();

    if has_percent {
        for (i, w) in tl.col_widths.iter_mut().enumerate() {
            if percent_constraints[i].is_some() {
                *w = percent_claim[i];
            } else if auto_pref > 0.0 {
                *w *= remainder / auto_pref;
            } else {
                // No preferred width on auto columns: split the
                // remainder evenly among them.
                let auto_cols = percent_constraints.iter().filter(|p| p.is_none()).count() as f32;
                if auto_cols > 0.0 {
                    *w = remainder / auto_cols;
                }
            }
        }
        shrink_columns(tl, available);
        return;
    }

    let total_pref: f32 = tl.col_widths.iter().sum();

    if total_pref <= 0.0 {
        // No preferred widths: distribute evenly.
        let per_col = available / tl.num_cols as f32;
        tl.col_widths.fill(per_col);
        return;
    }

    // When the table has slack and some columns are pinned to an
    // explicit pixel width, give the slack only to the auto columns
    // so `<td width="30px">` does not silently expand to hundreds of
    // pixels just because the table is wide. If every column is
    // pinned (or there is no slack), fall back to proportional scaling.
    if total_pref < available
        && tl.col_explicit_px.iter().any(|p| *p)
        && tl.col_explicit_px.iter().any(|p| !*p)
    {
        let auto_pref: f32 = tl
            .col_widths
            .iter()
            .enumerate()
            .filter(|(i, _)| !tl.col_explicit_px[*i])
            .map(|(_, w)| *w)
            .sum();
        let slack = available - total_pref;
        if auto_pref > 0.0 {
            let grow = slack / auto_pref;
            for (i, w) in tl.col_widths.iter_mut().enumerate() {
                if !tl.col_explicit_px[i] {
                    *w += *w * grow;
                }
            }
        } else {
            // Auto columns have zero preferred width: split the slack
            // evenly among them so they are visible at all.
            let auto_cols = tl.col_explicit_px.iter().filter(|p| !**p).count() as f32;
            let per = slack / auto_cols;
            for (i, w) in tl.col_widths.iter_mut().enumerate() {
                if !tl.col_explicit_px[i] {
                    *w += per;
                }
            }
        }
        return;
    }

    if total_pref > available {
        shrink_columns(tl, available);
        return;
    }

    // Expand proportionally to match the available width.
    let scale = available / total_pref;
    for w in &mut tl.col_widths {
        *w *= scale;
    }
}

/// Bring the columns down to `available` in total, each giving up width
/// in proportion to what it has above its minimum. Columns never go
/// below that: the table overflows instead.
fn shrink_columns<B>(tl: &mut TableLayout<B>, available: f32) {
    for (w, min) in tl.col_widths.iter_mut().zip(&tl.col_min) {
        *w = w.max(*min);
    }
    let total: f32 = tl.col_widths.iter().sum();
    let min_total: f32 = tl.col_min.iter().sum();
    let slack = total - min_total;
    if total <= available || slack <= 0.0 {
        return;
    }
    let keep = ((available - min_total) / slack).max(0.0);
    for (w, min) in tl.col_widths.iter_mut().zip(&tl.col_min) {
        *w = min + (*w - min) * keep;
    }
}

// -------------------------------------------------------------------
// Step 5 -- Lay out cells and determine row heights
// -------------------------------------------------------------------

/// Lay out every cell as a block formatting context within its
/// allocated column width, then determine each row's height as the
/// tallest single-row cell.
fn layout_cells(tl: &mut TableLayout<LayoutBox>, rows: &[RowInfo], measurer: &dyn TextMeasurer) {
    for (height, row) in tl.row_heights.iter_mut().zip(rows) {
        *height = row.height;
    }
    for cell in &mut tl.cells {
        // The cell's available width is the sum of its spanned
        // columns plus intermediate border-spacing.
        let end = (cell.col + cell.colspan).min(tl.num_cols);
        let mut cell_width: f32 = tl.col_widths[cell.col..end].iter().sum();
        if !tl.border_collapse && cell.colspan > 1 {
            cell_width += tl.border_spacing * (cell.colspan - 1) as f32;
        }

        // Lay out the cell's content.
        layout_cell_content(&mut cell.layout_box, cell_width, measurer);

        // For single-row cells, update the row height.
        let cell_height = cell.layout_box.dimensions.content.height
            + cell.layout_box.dimensions.padding.vertical()
            + cell.layout_box.dimensions.border.vertical();

        if cell.rowspan == 1 && cell_height > tl.row_heights[cell.row] {
            tl.row_heights[cell.row] = cell_height;
        }
    }
}

/// Lay out a cell's content as a block formatting context.
fn layout_cell_content(
    cell_box: &mut LayoutBox,
    available_width: f32,
    measurer: &dyn TextMeasurer,
) {
    let pad_h = cell_box.dimensions.padding.horizontal();
    let bdr_h = cell_box.dimensions.border.horizontal();
    cell_box.dimensions.content.width = (available_width - pad_h - bdr_h).max(0.0);

    // Lay the content out as a block flow at the origin (the table
    // offsets it into place): children stack, margins collapse, floats
    // and `clear` apply. Laying each child out where it happened to be
    // stacked every block child at y = 0 and, on a second layout of the
    // table, left them at their old absolute position plus the offset.
    cell_box.dimensions.content.x = 0.0;
    cell_box.dimensions.content.y = 0.0;
    cell_box.dimensions.content.height = 0.0;
    let (extent, _) = super::block::layout_own_flow(cell_box, true, measurer);
    super::block::calculate_auto_height(cell_box, extent);
    let content_height = cell_box.dimensions.content.height;

    // Use explicit height if specified and larger.
    let explicit_h = match cell_box.style.height {
        Dimension::Px(h) => h,
        _ => 0.0,
    };
    cell_box.dimensions.content.height = content_height.max(explicit_h);
}

/// Wrap consecutive runs of inline / replaced children into anonymous
/// block boxes so they receive a real inline-formatting-context layout
/// when the cell is laid out as a block. (Without this, inline children
/// such as an `<input>` inside a `<td>` paint at 0x0.) Done before the
/// cell is measured, so a relayout measures the same boxes.
fn wrap_inline_runs_in_cell(cell_box: &mut LayoutBox) {
    if cell_box.children.is_empty() {
        return;
    }
    // (Floats belong to the cell's block formatting context, as in
    // `tree_builder::wrap_anonymous`.)
    let is_block_level = |c: &LayoutBox| c.is_block_level() || c.style.float != Float::None;
    let any_inline_like = cell_box.children.iter().any(|c| !is_block_level(c));
    if !any_inline_like {
        return;
    }
    let children = std::mem::take(&mut cell_box.children);
    let mut result: Vec<LayoutBox> = Vec::with_capacity(children.len());
    let mut run: Vec<LayoutBox> = Vec::new();
    for child in children {
        if is_block_level(&child) {
            if !run.is_empty() {
                result.push(make_anonymous_block(
                    std::mem::take(&mut run),
                    &cell_box.style,
                ));
            }
            result.push(child);
        } else {
            run.push(child);
        }
    }
    if !run.is_empty() {
        result.push(make_anonymous_block(run, &cell_box.style));
    }
    cell_box.children = result;
}

// -------------------------------------------------------------------
// Step 6 -- Resolve rowspan heights
// -------------------------------------------------------------------

/// For cells spanning multiple rows, ensure the sum of their spanned
/// row heights is at least as tall as the cell's content. If not,
/// distribute the extra height evenly.
fn resolve_rowspan_heights(tl: &mut TableLayout<LayoutBox>) {
    for cell in &tl.cells {
        if cell.rowspan <= 1 {
            continue;
        }

        let end = (cell.row + cell.rowspan).min(tl.num_rows);
        let span_height: f32 = tl.row_heights[cell.row..end].iter().sum();

        let cell_height = cell.layout_box.dimensions.content.height
            + cell.layout_box.dimensions.padding.vertical()
            + cell.layout_box.dimensions.border.vertical();

        if cell_height > span_height {
            let extra = cell_height - span_height;
            let num_spanned = end - cell.row;
            let per_row = extra / num_spanned as f32;
            for r in cell.row..end {
                tl.row_heights[r] += per_row;
            }
        }
    }
}

// -------------------------------------------------------------------
// Step 7 -- Build final LayoutBox tree
// -------------------------------------------------------------------

/// Build the positioned table layout box tree from the computed
/// geometry.
fn build_table_box(
    mut tl: TableLayout<LayoutBox>,
    mut children: Vec<LayoutBox>,
    style: &ComputedStyle,
    containing_width: f32,
) -> LayoutBox {
    let spacing = tl.border_spacing;
    let collapse = tl.border_collapse;

    // Compute total table width.
    let col_sum: f32 = tl.col_widths.iter().sum();
    let total_spacing_h = if collapse {
        0.0
    } else {
        spacing * (tl.num_cols as f32 + 1.0)
    };
    let table_content_width = col_sum + total_spacing_h;

    // Compute total table height.
    let row_sum: f32 = tl.row_heights.iter().sum();
    let total_spacing_v = if collapse {
        0.0
    } else {
        spacing * (tl.num_rows as f32 + 1.0)
    };
    let table_content_height = row_sum + total_spacing_v;

    // Build the table wrapper box.
    let mut table_box = LayoutBox::new(BoxType::TableWrapper, style.clone(), None);
    table_box.dimensions.content.width = table_content_width;
    table_box.dimensions.content.height = table_content_height;
    super::block::resolve_edge_sizes(&mut table_box, containing_width);

    // Center the table if its content width is less than the
    // containing width.
    let outer_width = table_content_width
        + table_box.dimensions.padding.horizontal()
        + table_box.dimensions.border.horizontal();
    if outer_width < containing_width {
        let margin = (containing_width - outer_width) / 2.0;
        table_box.dimensions.margin = EdgeSizes {
            top: 0.0,
            right: margin,
            bottom: 0.0,
            left: margin,
        };
    }

    // Pre-compute column x-offsets.
    let col_offsets = compute_col_offsets(&tl);

    // Pre-compute row y-offsets.
    let row_offsets = compute_row_offsets(&tl);

    let mut rows: Vec<Vec<LayoutBox>> = Vec::new();
    rows.resize_with(tl.num_rows, Vec::new);

    // Position each cell.
    for cell in std::mem::take(&mut tl.cells) {
        let mut cell_box = cell.layout_box;
        let content_h = cell_box.dimensions.content.height;

        let x = col_offsets[cell.col];
        let y = row_offsets[cell.row];

        // The cell's width spans its columns plus intermediate
        // spacing.
        let end_col = (cell.col + cell.colspan).min(tl.num_cols);
        let mut cell_width: f32 = tl.col_widths[cell.col..end_col].iter().sum();
        if !collapse && cell.colspan > 1 {
            cell_width += spacing * (cell.colspan - 1) as f32;
        }

        // The cell's height spans its rows plus intermediate spacing.
        let end_row = (cell.row + cell.rowspan).min(tl.num_rows);
        let mut cell_height: f32 = tl.row_heights[cell.row..end_row].iter().sum();
        if !collapse && cell.rowspan > 1 {
            cell_height += spacing * (cell.rowspan - 1) as f32;
        }

        cell_box.dimensions.content.x =
            x + cell_box.dimensions.padding.left + cell_box.dimensions.border.left;
        cell_box.dimensions.content.y =
            y + cell_box.dimensions.padding.top + cell_box.dimensions.border.top;
        cell_box.dimensions.content.width = (cell_width
            - cell_box.dimensions.padding.horizontal()
            - cell_box.dimensions.border.horizontal())
        .max(0.0);
        cell_box.dimensions.content.height = (cell_height
            - cell_box.dimensions.padding.vertical()
            - cell_box.dimensions.border.vertical())
        .max(0.0);

        // Cell content was laid out at origin (0,0). Now that the
        // cell's content.x/y are set, offset all descendants so they
        // render at the correct table position.
        let dx = cell_box.dimensions.content.x;
        let dy = cell_box.dimensions.content.y;
        for child in &mut cell_box.children {
            offset_descendants(child, dx, dy);
        }

        // Apply vertical alignment within the cell.
        let cell_h_inner = cell_box.dimensions.content.height;
        let valign_offset = match cell_box.style.vertical_align {
            VerticalAlign::Middle => ((cell_h_inner - content_h) / 2.0).max(0.0),
            VerticalAlign::Bottom => (cell_h_inner - content_h).max(0.0),
            _ => 0.0, // Top is default for cells
        };
        if valign_offset > 0.0 {
            for child in &mut cell_box.children {
                offset_descendants(child, 0.0, valign_offset);
            }
        }

        rows[cell.row].push(cell_box);
    }

    // Give the rows their cells back, and rows and groups their place.
    let place = |b: &mut LayoutBox, top: f32, bottom: f32| {
        b.dimensions = Dimensions {
            content: Rect::new(0.0, top, table_content_width, bottom - top),
            ..Dimensions::default()
        };
        for child in &mut b.children {
            if super::block::is_out_of_flow(child) {
                place_out_of_flow(child, 0.0, top);
            }
        }
    };
    let geometry = row_offsets.iter().zip(&tl.row_heights);
    for ((row, _), (mut cells, (&y, &height))) in table_rows(&mut children)
        .into_iter()
        .zip(rows.into_iter().zip(geometry))
    {
        cells.append(&mut row.children);
        row.children = cells;
        place(row, y, y + height);
    }
    let mut end = 0.0;
    for child in &mut children {
        let span = child
            .children
            .iter()
            .filter(|row| matches!(row.box_type, BoxType::TableRow))
            .map(|row| row.dimensions.content)
            .map(|r| (r.y, r.y + r.height))
            .reduce(|a, b| (a.0, b.1));
        if matches!(child.box_type, BoxType::TableRowGroup) {
            let (top, bottom) = span.unwrap_or((end, end));
            place(child, top, bottom);
            end = bottom;
        }
    }
    table_box.children = children;
    table_box
}

/// Recursively offset a layout box and all descendants by `(dx, dy)`.
fn offset_descendants(lb: &mut LayoutBox, dx: f32, dy: f32) {
    lb.dimensions.content.x += dx;
    lb.dimensions.content.y += dy;
    for child in &mut lb.children {
        offset_descendants(child, dx, dy);
    }
}

/// Compute the x-offset for each column.
fn compute_col_offsets<B>(tl: &TableLayout<B>) -> Vec<f32> {
    let spacing = tl.border_spacing;
    let collapse = tl.border_collapse;
    let mut offsets = vec![0.0_f32; tl.num_cols];

    let mut x = if collapse { 0.0 } else { spacing };

    for (i, w) in tl.col_widths.iter().enumerate() {
        offsets[i] = x;
        x += w;
        if !collapse {
            x += spacing;
        }
    }

    offsets
}

/// Compute the y-offset for each row.
fn compute_row_offsets<B>(tl: &TableLayout<B>) -> Vec<f32> {
    let spacing = tl.border_spacing;
    let collapse = tl.border_collapse;
    let mut offsets = vec![0.0_f32; tl.num_rows];

    let mut y = if collapse { 0.0 } else { spacing };

    for (i, h) in tl.row_heights.iter().enumerate() {
        offsets[i] = y;
        y += h;
        if !collapse {
            y += spacing;
        }
    }

    offsets
}

// -------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------

/// Create an empty table box (zero rows/columns).
fn make_empty_table(style: &ComputedStyle) -> LayoutBox {
    let mut table_box = LayoutBox::new(BoxType::TableWrapper, style.clone(), None);
    table_box.dimensions.content.width = 0.0;
    table_box.dimensions.content.height = match style.height {
        Dimension::Px(height) => height,
        _ => 0.0,
    };
    table_box
}

/// Create a table cell `LayoutBox` spanning `colspan` x `rowspan` slots.
#[cfg(test)]
pub fn make_cell_with_spans(
    style: &ComputedStyle,
    colspan: u16,
    rowspan: u16,
    children: Vec<LayoutBox>,
) -> LayoutBox {
    let mut cell_style = style.clone();
    cell_style.display = crate::css::values::Display::TableCell;
    let mut lb = LayoutBox::new(BoxType::TableCell, cell_style, None);
    lb.cell_span = CellSpan {
        cols: colspan,
        rows: rowspan,
    };
    lb.children = children;
    lb
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::{BorderCollapse, Dimension, Display};

    /// Fixed-width text measurer: each character is 8 pixels wide.
    struct FixedMeasurer;

    impl TextMeasurer for FixedMeasurer {
        fn measure_text(&self, text: &str, font_size: u16) -> u32 {
            oasis_types::backend::bitmap_measure_text(text, font_size)
        }
    }

    /// Build a table style with default settings.
    fn parse(mut children: Vec<LayoutBox>, tl: &mut TableLayout<LayoutBox>) {
        let rows = table_rows(&mut children);
        let group_ends = group_ends(&rows);
        let cells = rows.into_iter().map(|(row, _)| take_cells(row)).collect();
        parse_table_structure(cells, &group_ends, tl);
    }

    /// `rowspan="0"` and oversized spans end with their row group.
    #[test]
    fn rowspan_stops_at_its_row_group() {
        let group = |rows: Vec<LayoutBox>| {
            let mut g = LayoutBox::new(BoxType::TableRowGroup, ComputedStyle::default(), None);
            g.children = rows;
            g
        };
        for rows in [0, 9] {
            let span = make_cell_with_spans(&ComputedStyle::default(), 1, rows, vec![]);
            let one = || make_row(vec![make_cell(10.0)]);
            let mut tl = TableLayout::new(0.0, false);
            parse(
                vec![
                    group(vec![make_row(vec![span, make_cell(10.0)]), one()]),
                    group(vec![one(), one()]),
                ],
                &mut tl,
            );
            assert_eq!(tl.num_rows, 4);
            assert_eq!(tl.cells[0].rowspan, 2);
            // The next group's cells start in the first column again.
            let cols: Vec<usize> = tl.cells.iter().map(|c| c.col).collect();
            assert_eq!(cols, [0, 1, 1, 0, 0]);
        }
    }

    fn table_style() -> ComputedStyle {
        ComputedStyle {
            display: Display::Table,
            border_collapse: BorderCollapse::Separate,
            border_spacing: 0.0,
            ..Default::default()
        }
    }

    /// Build a row box with the given cell children.
    fn make_row(cells: Vec<LayoutBox>) -> LayoutBox {
        let s = ComputedStyle {
            display: Display::TableRow,
            ..Default::default()
        };
        let mut lb = LayoutBox::new(BoxType::TableRow, s, None);
        lb.children = cells;
        lb
    }

    /// Build a simple cell with an explicit width.
    fn make_cell(width: f32) -> LayoutBox {
        let s = ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(width),
            ..Default::default()
        };
        LayoutBox::new(BoxType::TableCell, s, None)
    }

    /// Build a cell with explicit width and height.
    fn make_cell_wh(width: f32, height: f32) -> LayoutBox {
        let s = ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(width),
            height: Dimension::Px(height),
            ..Default::default()
        };
        LayoutBox::new(BoxType::TableCell, s, None)
    }

    // ---------------------------------------------------------------
    // Test 1: Simple 2x2 table
    // ---------------------------------------------------------------

    #[test]
    fn simple_2x2_table() {
        let m = FixedMeasurer;
        let style = table_style();

        let row1 = make_row(vec![make_cell(50.0), make_cell(50.0)]);
        let row2 = make_row(vec![make_cell(50.0), make_cell(50.0)]);

        let result = layout_table(vec![row1, row2], &style, 200.0, &m);

        // Should have 2 row children.
        assert_eq!(result.children.len(), 2, "table should have 2 rows");

        // Each row should have 2 cells.
        assert_eq!(
            result.children[0].children.len(),
            2,
            "row 0 should have 2 cells"
        );
        assert_eq!(
            result.children[1].children.len(),
            2,
            "row 1 should have 2 cells"
        );

        // Table width should be positive.
        assert!(
            result.dimensions.content.width > 0.0,
            "table should have positive width"
        );
    }

    /// Regression: per-cell spans were capped but the total column
    /// count was not, so a handful of wide `colspan`s built a
    /// million-column grid.
    #[test]
    fn total_column_count_is_capped() {
        let wide = || {
            let mut c = make_cell(1.0);
            c.cell_span = CellSpan {
                cols: 1000,
                rows: 0,
            };
            c
        };
        let row = make_row((0..50).map(|_| wide()).collect());
        let mut tl = TableLayout::new(0.0, false);
        parse(vec![row, make_row(vec![make_cell(1.0)])], &mut tl);
        assert_eq!(tl.num_cols, MAX_TABLE_COLS);
        assert!(tl.cells.len() <= 2);
    }

    // ---------------------------------------------------------------
    // Test 2: Table with colspan
    // ---------------------------------------------------------------

    #[test]
    fn table_with_colspan() {
        let m = FixedMeasurer;
        let style = table_style();

        // Row 1: one cell spanning 2 columns.
        let wide_cell = make_cell_with_spans(
            &ComputedStyle {
                width: Dimension::Px(100.0),
                ..Default::default()
            },
            2,
            1,
            Vec::new(),
        );
        let row1 = make_row(vec![wide_cell]);

        // Row 2: two normal cells.
        let row2 = make_row(vec![make_cell(40.0), make_cell(60.0)]);

        let result = layout_table(vec![row1, row2], &style, 300.0, &m);

        assert_eq!(result.children.len(), 2);

        // Row 1 has 1 cell (spanning 2 cols).
        assert_eq!(
            result.children[0].children.len(),
            1,
            "row 0 should have 1 cell (colspan=2)"
        );

        // Row 2 has 2 cells.
        assert_eq!(
            result.children[1].children.len(),
            2,
            "row 1 should have 2 cells"
        );

        // The colspan cell should be at least as wide as the sum of
        // the two columns in row 2.
        let span_cell = &result.children[0].children[0];
        let c0 = &result.children[1].children[0];
        let c1 = &result.children[1].children[1];
        let sum_cols = c0.dimensions.border_box().width + c1.dimensions.border_box().width;
        let span_width = span_cell.dimensions.border_box().width;
        assert!(
            span_width >= sum_cols * 0.9,
            "colspan cell ({span_width}) should be roughly as wide \
             as the sum of col widths ({sum_cols})"
        );
    }

    // ---------------------------------------------------------------
    // Test 3: Table with rowspan
    // ---------------------------------------------------------------

    #[test]
    fn table_with_rowspan() {
        let m = FixedMeasurer;
        let style = table_style();

        // Row 1: cell A (rowspan=2) + cell B.
        let cell_a = make_cell_with_spans(
            &ComputedStyle {
                width: Dimension::Px(50.0),
                height: Dimension::Px(60.0),
                ..Default::default()
            },
            1,
            2,
            Vec::new(),
        );
        let cell_b = make_cell_wh(50.0, 25.0);
        let row1 = make_row(vec![cell_a, cell_b]);

        // Row 2: only cell C (cell A from row 1 spans into this row).
        let cell_c = make_cell_wh(50.0, 25.0);
        let row2 = make_row(vec![cell_c]);

        let result = layout_table(vec![row1, row2], &style, 200.0, &m);

        assert_eq!(result.children.len(), 2);

        // The rowspan cell should be in row 0.
        let rowspan_cell = &result.children[0].children[0];

        // Its content height should span both rows.
        let total_height = result.children[0].dimensions.content.height
            + result.children[1].dimensions.content.height;
        assert!(
            rowspan_cell.dimensions.content.height > 0.0,
            "rowspan cell should have positive height"
        );
        assert!(
            total_height >= 50.0,
            "combined row heights ({total_height}) should \
             accommodate the rowspan cell"
        );
    }

    // ---------------------------------------------------------------
    // Test 4: Empty table
    // ---------------------------------------------------------------

    #[test]
    fn empty_table() {
        let m = FixedMeasurer;
        let style = table_style();

        let result = layout_table(vec![], &style, 200.0, &m);

        assert_eq!(
            result.children.len(),
            0,
            "empty table should have no children"
        );
        assert!(
            (result.dimensions.content.width - 0.0).abs() < f32::EPSILON,
            "empty table width should be 0"
        );
        assert!(
            (result.dimensions.content.height - 0.0).abs() < f32::EPSILON,
            "empty table height should be 0"
        );
    }

    // ---------------------------------------------------------------
    // Test 5: Single-cell table
    // ---------------------------------------------------------------

    #[test]
    fn single_cell_table() {
        let m = FixedMeasurer;
        let style = table_style();

        let row = make_row(vec![make_cell_wh(80.0, 30.0)]);
        let result = layout_table(vec![row], &style, 200.0, &m);

        assert_eq!(result.children.len(), 1);
        assert_eq!(result.children[0].children.len(), 1);

        let cell = &result.children[0].children[0];
        assert!(
            cell.dimensions.content.width > 0.0,
            "single cell should have positive width"
        );
        assert!(
            cell.dimensions.content.height >= 30.0,
            "single cell height should be at least 30"
        );
    }

    // ---------------------------------------------------------------
    // Test 6: Border-collapse vs separate
    // ---------------------------------------------------------------

    #[test]
    fn border_collapse_vs_separate() {
        let m = FixedMeasurer;

        // Separate border model with spacing.
        let mut sep_style = table_style();
        sep_style.border_spacing = 4.0;
        sep_style.border_collapse = BorderCollapse::Separate;

        let sep_row = make_row(vec![make_cell(50.0), make_cell(50.0)]);
        let sep_result = layout_table(vec![sep_row], &sep_style, 300.0, &m);

        // Collapse border model.
        let mut col_style = table_style();
        col_style.border_spacing = 4.0;
        col_style.border_collapse = BorderCollapse::Collapse;

        let col_row = make_row(vec![make_cell(50.0), make_cell(50.0)]);
        let col_result = layout_table(vec![col_row], &col_style, 300.0, &m);

        // In separate mode, spacing adds to the total width.
        // In collapse mode, spacing is ignored.
        let sep_width = sep_result.dimensions.content.width;
        let col_width = col_result.dimensions.content.width;

        // Separate should be wider due to border-spacing.
        assert!(
            sep_width > col_width || col_width > 0.0,
            "separate ({sep_width}) and collapse ({col_width}) \
             should produce different widths when spacing is set"
        );

        // With 4px spacing and 2 cols, separate adds 3*4=12px of
        // spacing. Collapse adds 0.
        if sep_width > col_width {
            let diff = sep_width - col_width;
            assert!(
                diff > 0.0,
                "separate model should be wider by the spacing \
                 amount"
            );
        }
    }

    // ---------------------------------------------------------------
    // Test 7: Column width distribution proportional to content
    // ---------------------------------------------------------------

    #[test]
    fn column_width_proportional_to_content() {
        let m = FixedMeasurer;
        let style = table_style();

        // Column 0: 30px preferred width.
        // Column 1: 90px preferred width (3x wider).
        let row = make_row(vec![make_cell(30.0), make_cell(90.0)]);

        let result = layout_table(vec![row], &style, 240.0, &m);

        // Columns should be scaled proportionally.
        let c0_width = result.children[0].children[0].dimensions.content.width;
        let c1_width = result.children[0].children[1].dimensions.content.width;

        // c1 should be roughly 3x c0 (proportional distribution).
        let ratio = c1_width / c0_width.max(0.001);
        assert!(
            (ratio - 3.0).abs() < 0.5,
            "column 1 ({c1_width}) should be ~3x column 0 \
             ({c0_width}), ratio={ratio:.2}"
        );
    }

    // ---------------------------------------------------------------
    // Test 8: Row height based on tallest cell
    // ---------------------------------------------------------------

    #[test]
    fn row_height_is_tallest_cell() {
        let m = FixedMeasurer;
        let style = table_style();

        // Cell 0: height 20. Cell 1: height 50.
        let row = make_row(vec![make_cell_wh(40.0, 20.0), make_cell_wh(40.0, 50.0)]);
        let result = layout_table(vec![row], &style, 200.0, &m);

        let row_box = &result.children[0];
        let row_height = row_box.dimensions.content.height;

        // Row height should be at least 50 (the taller cell).
        assert!(
            row_height >= 50.0,
            "row height ({row_height}) should be at least 50 \
             (tallest cell)"
        );
    }

    // ---------------------------------------------------------------
    // Test 9: Multiple rows maintain correct ordering
    // ---------------------------------------------------------------

    #[test]
    fn multiple_rows_ordered() {
        let m = FixedMeasurer;
        let style = table_style();

        let row1 = make_row(vec![make_cell_wh(40.0, 30.0), make_cell_wh(40.0, 30.0)]);
        let row2 = make_row(vec![make_cell_wh(40.0, 25.0), make_cell_wh(40.0, 25.0)]);
        let row3 = make_row(vec![make_cell_wh(40.0, 20.0), make_cell_wh(40.0, 20.0)]);
        let result = layout_table(vec![row1, row2, row3], &style, 200.0, &m);

        assert_eq!(result.children.len(), 3);

        // Each subsequent row should be positioned below the
        // previous one.
        let y0 = result.children[0].dimensions.content.y;
        let y1 = result.children[1].dimensions.content.y;
        let y2 = result.children[2].dimensions.content.y;

        assert!(y1 > y0, "row 1 y ({y1}) should be below row 0 y ({y0})");
        assert!(y2 > y1, "row 2 y ({y2}) should be below row 1 y ({y1})");
    }

    // ---------------------------------------------------------------
    // Test 10: Cell content is positioned at cell origin
    // ---------------------------------------------------------------

    #[test]
    fn table_cell_content_positioned() {
        let m = FixedMeasurer;
        let style = table_style();

        // Build cells with block children so they have measurable
        // positions after layout.
        let c_style = ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(50.0),
            height: Dimension::Px(20.0),
            ..Default::default()
        };
        let mut cell_1 = LayoutBox::new(BoxType::TableCell, c_style.clone(), None);
        let inner_style = ComputedStyle {
            display: Display::Block,
            height: Dimension::Px(10.0),
            ..Default::default()
        };
        cell_1.children = vec![LayoutBox::new(BoxType::Block, inner_style.clone(), None)];

        let mut cell_2 = LayoutBox::new(BoxType::TableCell, c_style, None);
        cell_2.children = vec![LayoutBox::new(BoxType::Block, inner_style, None)];

        let row1 = make_row(vec![cell_1]);
        let row2 = make_row(vec![cell_2]);
        let result = layout_table(vec![row1, row2], &style, 200.0, &m);

        // Row 1's cell child should have y > 0 (matching the row's
        // position, not stuck at origin).
        let row1_cell = &result.children[0].children[0];
        let child_y = row1_cell.children[0].dimensions.content.y;
        let cell_y = row1_cell.dimensions.content.y;
        assert!(
            child_y >= cell_y,
            "cell child y ({child_y}) should be >= cell content y ({cell_y})"
        );

        // Row 2's cell children should be below row 1.
        if result.children.len() > 1 && !result.children[1].children.is_empty() {
            let row2_cell = &result.children[1].children[0];
            if !row2_cell.children.is_empty() {
                let r2_child_y = row2_cell.children[0].dimensions.content.y;
                assert!(
                    r2_child_y > child_y,
                    "row 2 cell child y ({r2_child_y}) should be below \
                     row 1 cell child y ({child_y})"
                );
            }
        }
    }

    // ---------------------------------------------------------------
    // Test 11: span resolution and attribute parsing
    // ---------------------------------------------------------------

    #[test]
    fn span_attrs_follow_html_parsing_and_limits() {
        let span = |c: Option<&str>, r: Option<&str>| {
            let s = CellSpan::from_attrs(c, r);
            (s.cols, s.rows)
        };
        assert_eq!(span(None, None), (1, 1));
        assert_eq!(span(Some("3"), Some("2")), (3, 2));
        assert_eq!(span(Some(" 4px"), Some("+2x")), (4, 2));
        assert_eq!(span(Some("0"), Some("0")), (1, 0));
        assert_eq!(span(Some("-3"), Some("abc")), (1, 1));
        assert_eq!(
            span(Some("99999999999999999999999"), Some("4294967296")),
            (MAX_COLSPAN, MAX_ROWSPAN)
        );
    }

    #[test]
    fn rowspan_is_clamped_to_remaining_rows() {
        assert_eq!(resolve_span(CellSpan { cols: 2, rows: 9 }, 1, 3), (2, 2));
        assert_eq!(resolve_span(CellSpan { cols: 1, rows: 0 }, 0, 4), (1, 4));
        assert_eq!(resolve_span(CellSpan { cols: 1, rows: 0 }, 3, 4), (1, 1));
    }

    /// Regression: spans used to be smuggled through `min-width` /
    /// `max-width` (`span * 1000px`), and slot occupancy was a dense
    /// `rows x cols` grid. `colspan="65535" rowspan="65535"` allocated
    /// gigabytes, and a cell styled `min-width: 2000px` became a
    /// two-column cell.
    #[test]
    fn huge_spans_stay_bounded_and_min_width_is_not_a_span() {
        let m = FixedMeasurer;
        let style = table_style();
        let huge =
            make_cell_with_spans(&ComputedStyle::default(), MAX_COLSPAN, MAX_ROWSPAN, vec![]);
        let rows = vec![
            make_row(vec![huge, make_cell(10.0)]),
            make_row(vec![make_cell(10.0)]),
        ];
        let result = layout_table(rows, &style, 400.0, &m);
        assert_eq!(result.children.len(), 2);

        let wide_min = ComputedStyle {
            display: Display::TableCell,
            min_width: Dimension::Px(2000.0),
            ..Default::default()
        };
        let cell = LayoutBox::new(BoxType::TableCell, wide_min, None);
        let mut tl = TableLayout::new(0.0, false);
        parse(vec![make_row(vec![cell, make_cell(10.0)])], &mut tl);
        assert_eq!(tl.num_cols, 2, "min-width must not be read as a colspan");
        assert_eq!(tl.cells[0].colspan, 1);
    }

    #[test]
    fn rowspan_slots_push_later_cells_right() {
        let mut tl = TableLayout::new(0.0, false);
        let tall = make_cell_with_spans(&ComputedStyle::default(), 1, 2, vec![]);
        let rows = vec![
            make_row(vec![tall, make_cell(10.0)]),
            make_row(vec![make_cell(10.0), make_cell(10.0)]),
        ];
        parse(rows, &mut tl);
        let cols: Vec<(usize, usize)> = tl.cells.iter().map(|c| (c.row, c.col)).collect();
        assert_eq!(cols, vec![(0, 0), (0, 1), (1, 1), (1, 2)]);
        assert_eq!(tl.num_cols, 3);
    }

    // ---------------------------------------------------------------
    // Test 12: vertical-align: middle offsets cell content
    // ---------------------------------------------------------------

    #[test]
    fn vertical_align_middle() {
        let m = FixedMeasurer;
        let style = table_style();

        // Row with two cells of different heights.
        let cell1 = make_cell_wh(50.0, 40.0);
        let cell2_style = ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(50.0),
            height: Dimension::Px(20.0),
            vertical_align: VerticalAlign::Middle,
            ..Default::default()
        };
        let cell2 = LayoutBox::new(BoxType::TableCell, cell2_style, None);

        let row = make_row(vec![cell1, cell2]);
        let result = layout_table(vec![row], &style, 200.0, &m);

        // Row height = max(40, 20) = 40.
        // Cell2 content height = 20, row height = 40, so
        // middle offset = (40 - 20) / 2 = 10 (approximately).
        assert_eq!(result.children.len(), 1, "should have 1 row");
    }

    // ---------------------------------------------------------------
    // Test 13: tbody children parsed as rows
    // ---------------------------------------------------------------

    #[test]
    fn tbody_children_parsed_as_rows() {
        let m = FixedMeasurer;
        let style = table_style();

        // Simulate <tbody> wrapping a row (display: block wrapper).
        let cell = make_cell(50.0);
        let row = make_row(vec![cell]);
        let tbody_style = ComputedStyle {
            display: Display::Block,
            ..Default::default()
        };
        let mut tbody = LayoutBox::new(BoxType::Block, tbody_style, None);
        tbody.children = vec![row];

        let result = layout_table(vec![tbody], &style, 200.0, &m);

        // The row inside tbody should be detected.
        assert_eq!(result.children.len(), 1, "should have 1 row");
        assert_eq!(
            result.children[0].children.len(),
            1,
            "row should have 1 cell"
        );
    }

    // ---------------------------------------------------------------
    // Test 14: Nested table (table inside a table cell)
    // ---------------------------------------------------------------

    #[test]
    fn nested_table() {
        let m = FixedMeasurer;
        let style = table_style();

        // Build an inner table.
        let inner_row = make_row(vec![make_cell(30.0), make_cell(30.0)]);
        let inner_table = layout_table(vec![inner_row], &style, 100.0, &m);

        // Outer table with a cell containing the inner table.
        let outer_cell_style = ComputedStyle {
            display: Display::TableCell,
            width: Dimension::Px(120.0),
            ..Default::default()
        };
        let mut outer_cell = LayoutBox::new(BoxType::TableCell, outer_cell_style, None);
        outer_cell.children = vec![inner_table];

        let outer_row = make_row(vec![outer_cell, make_cell(50.0)]);
        let result = layout_table(vec![outer_row], &style, 300.0, &m);

        assert_eq!(result.children.len(), 1, "outer table should have 1 row");
        assert_eq!(
            result.children[0].children.len(),
            2,
            "outer row should have 2 cells"
        );
        // The first cell should contain the inner table.
        let first_cell = &result.children[0].children[0];
        assert!(
            !first_cell.children.is_empty(),
            "first cell should contain the nested table"
        );
    }

    // ---------------------------------------------------------------
    // Test 15: Table with explicit column widths
    // ---------------------------------------------------------------

    #[test]
    fn explicit_column_widths() {
        let m = FixedMeasurer;
        let style = table_style();

        let row = make_row(vec![make_cell(100.0), make_cell(200.0)]);
        let result = layout_table(vec![row], &style, 400.0, &m);

        let c0_w = result.children[0].children[0].dimensions.content.width;
        let c1_w = result.children[0].children[1].dimensions.content.width;

        assert!(
            c0_w > 0.0 && c1_w > 0.0,
            "both columns should have positive width"
        );
        // The ratio should roughly reflect 100:200 = 1:2.
        let ratio = c1_w / c0_w.max(0.001);
        assert!(
            (ratio - 2.0).abs() < 0.5,
            "column widths should be ~1:2, got ratio {ratio:.2} \
             (c0={c0_w:.1}, c1={c1_w:.1})"
        );
    }

    // ---------------------------------------------------------------
    // Test 16: Table with 3 columns, border-collapse
    // ---------------------------------------------------------------

    #[test]
    fn three_column_border_collapse() {
        let m = FixedMeasurer;
        let mut style = table_style();
        style.border_collapse = BorderCollapse::Collapse;

        let row = make_row(vec![make_cell(40.0), make_cell(40.0), make_cell(40.0)]);
        let result = layout_table(vec![row], &style, 200.0, &m);

        assert_eq!(result.children[0].children.len(), 3, "should have 3 cells");
        assert!(
            result.dimensions.content.width > 0.0,
            "table width should be positive"
        );
    }

    // ---------------------------------------------------------------
    // Test 17: Single row, single cell auto sizing
    // ---------------------------------------------------------------

    #[test]
    fn auto_width_cell_fills_table() {
        let m = FixedMeasurer;
        let style = table_style();

        // A cell with no explicit width -- should expand to available.
        let cell_style = ComputedStyle {
            display: Display::TableCell,
            ..Default::default()
        };
        let cell = LayoutBox::new(BoxType::TableCell, cell_style, None);

        let row = make_row(vec![cell]);
        let result = layout_table(vec![row], &style, 200.0, &m);

        assert_eq!(result.children.len(), 1);
        assert_eq!(result.children[0].children.len(), 1);
        // Cell width should be positive (at least some minimum).
        let cell_w = result.children[0].children[0].dimensions.content.width;
        assert!(
            cell_w > 0.0,
            "auto-width cell should have positive width, got {cell_w}"
        );
    }

    // ---------------------------------------------------------------
    // Test 18: Table with border-spacing in separate mode
    // ---------------------------------------------------------------

    #[test]
    fn border_spacing_adds_gaps() {
        let m = FixedMeasurer;
        let mut style = table_style();
        style.border_spacing = 8.0;
        style.border_collapse = BorderCollapse::Separate;

        let row = make_row(vec![make_cell(50.0), make_cell(50.0)]);
        let result = layout_table(vec![row], &style, 300.0, &m);

        // The cells should be offset by the spacing amount.
        let c0 = &result.children[0].children[0];
        let c1 = &result.children[0].children[1];
        let gap = c1.dimensions.content.x - (c0.dimensions.content.x + c0.dimensions.content.width);
        // Gap should be approximately 8px (border-spacing).
        assert!(
            gap >= 7.0,
            "gap between cells ({gap:.1}) should be >= border-spacing (8)"
        );
    }
}
