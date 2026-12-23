//! Rendering for the File Manager app.
//!
//! Both presentation modes (`ViewMode::Dual` and `ViewMode::Explorer`)
//! draw directly to the backend (`draw_windowed_*`). Hit-testing helpers
//! (`tree_hit_test`, `grid_hit_test`, `compute_explorer_geom`) live
//! alongside the renderer that defines the geometry, since callers in
//! [`crate::commands`] must agree byte-for-byte on the layout.

use oasis_i18n::{hint, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{BatchRect, BatchText, Color, SdiBackend};
use oasis_ui::menu_bar::MenuStyle;

use crate::colors::FileManagerColors;
use crate::model::{EntryKind, FilePanel, TreeEntry};
use crate::state::FileManagerApp;

/// Pixel height reserved for the file-manager menu bar (matches the
/// dimensions used by Notepad's `MenuBar` rendering).
pub(crate) const FM_MENU_H: u32 = 18;
/// Pixel height of the address bar in Explorer view.
pub(crate) const FM_ADDR_H: u32 = 18;
/// Pixel height of the status strip in Explorer view.
pub(crate) const FM_STATUS_H: u32 = 14;

/// Height of a list-view panel's heading strip and of its rows.
const PANE_HEAD_H: u32 = 15;
const LIST_ROW_H: u32 = 16;
/// Font size of the list rows.
const LIST_FONT: u16 = 12;
/// Side of a mark checkbox, and of the area a click on it covers.
const MARK_SIDE: u32 = 9;
const MARK_HIT: i32 = 15;

/// Layout of the list view: two panels below the menu, above the status
/// strip.
pub(crate) struct DualGeom {
    pub panes: [Box2d; 2],
    /// Rows a panel shows.
    pub rows: usize,
    pub status_y: i32,
}

/// What a point of a list-view panel belongs to (row = visible row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneHit {
    Heading,
    Order,
    Mark(usize),
    Row(usize),
}

/// Width of the order label at the end of a heading `w` wide.
fn order_label_w(w: u32) -> u32 {
    w / 2
}

pub(crate) fn dual_geom(cx: i32, cy: i32, cw: u32, ch: u32) -> DualGeom {
    let y = cy + FM_MENU_H as i32 + 2;
    let status_y = cy + ch.saturating_sub(FM_STATUS_H) as i32;
    let h = (status_y - 2 - y).max(0) as u32;
    let half = (cw / 2).saturating_sub(1);
    let left = Box2d {
        x: cx,
        y,
        w: half,
        h,
    };
    let right = Box2d {
        x: cx + half as i32 + 2,
        w: cw.saturating_sub(half + 2),
        ..left
    };
    DualGeom {
        panes: [left, right],
        rows: (h.saturating_sub(PANE_HEAD_H + 2) / LIST_ROW_H) as usize,
        status_y,
    }
}

impl DualGeom {
    pub(crate) fn hit(&self, x: i32, y: i32) -> Option<(usize, PaneHit)> {
        let pane = self.panes.iter().position(|p| {
            (p.x..p.x + p.w as i32).contains(&x) && (p.y..p.y + p.h as i32).contains(&y)
        })?;
        let p = self.panes[pane];
        let row_y = y - p.y - PANE_HEAD_H as i32 - 1;
        let hit = if row_y < 0 {
            if x >= p.x + (p.w - order_label_w(p.w)) as i32 {
                PaneHit::Order
            } else {
                PaneHit::Heading
            }
        } else {
            let row = row_y as usize / LIST_ROW_H as usize;
            if row >= self.rows {
                return None;
            }
            if x < p.x + MARK_HIT {
                PaneHit::Mark(row)
            } else {
                PaneHit::Row(row)
            }
        };
        Some((pane, hit))
    }
}

/// Draw a mark checkbox (a filled square when `on`).
fn push_mark(batch: &mut Vec<BatchRect>, x: i32, y: i32, on: bool, colors: &FileManagerColors) {
    let rect = |d: u32, color| BatchRect {
        x: x + d as i32,
        y: y + d as i32,
        w: MARK_SIDE - 2 * d,
        h: MARK_SIDE - 2 * d,
        color,
    };
    batch.push(rect(0, colors.pane_dim_text));
    batch.push(rect(1, colors.pane_bg));
    if on {
        batch.push(rect(2, colors.pane_text));
    }
}

/// Whether grid tiles show checkboxes: on all of them once something is
/// marked, before that on the selected one.
fn tile_has_mark(panel: &FilePanel, abs: usize) -> bool {
    panel
        .entry(abs)
        .is_some_and(|e| e.kind != EntryKind::ParentDir)
        && (!panel.marked.is_empty() || abs == panel.scroll + panel.cursor)
}

/// Whether a click on grid tile `abs` lands on its checkbox.
pub(crate) fn tile_mark_hit(
    g: &private::ExplorerGeom,
    lx: i32,
    ly: i32,
    panel: &FilePanel,
    abs: usize,
) -> bool {
    let i = abs.saturating_sub(panel.scroll);
    let tx = g.grid_x + 4 + (i % g.cols.max(1)) as i32 * g.tile_w as i32;
    let ty = g.body_y + 4 + (i / g.cols.max(1)) as i32 * g.tile_h as i32;
    tile_has_mark(panel, abs) && lx - tx < MARK_HIT && ly - ty < MARK_HIT
}

/// `size` bytes, short enough for a list column.
fn short_size(size: u64) -> String {
    match size {
        0..1024 => format!("{size} B"),
        1024..1_048_576 => format!("{} KB", size / 1024),
        _ => format!("{:.1} MB", size as f64 / 1_048_576.0),
    }
}

// Re-exported for use in `lib.rs` tests that need to mirror the renderer's
// hit-test geometry exactly.
pub(crate) use private::{
    Box2d, compute_explorer_geom, draw_outline, grid_hit_test, push_icon, tree_first_row,
    tree_hit_test, tree_line_h,
};

mod private {
    use super::*;

    /// Geometry for the Explorer view, computed from a content rect.
    pub(crate) struct ExplorerGeom {
        pub menu_x: i32,
        pub menu_y: i32,
        pub menu_w: u32,
        pub menu_h: u32,
        pub addr_y: i32,
        pub addr_h: u32,
        pub body_y: i32,
        pub body_h: u32,
        pub tree_x: i32,
        pub tree_w: u32,
        pub grid_x: i32,
        pub grid_w: u32,
        pub status_y: i32,
        pub tile_w: u32,
        pub tile_h: u32,
        pub icon_w: u32,
        pub icon_h: u32,
        pub cols: usize,
        pub rows: usize,
    }

    pub(crate) fn compute_explorer_geom(cx: i32, cy: i32, cw: u32, ch: u32) -> ExplorerGeom {
        let menu_h = FM_MENU_H;
        let addr_h = FM_ADDR_H;
        let status_h = FM_STATUS_H;
        let pad = 4i32;

        let menu_x = cx;
        let menu_y = cy;
        let menu_w = cw;
        let addr_y = menu_y + menu_h as i32;
        let body_y = addr_y + addr_h as i32 + pad;
        let status_y = cy + ch as i32 - status_h as i32;
        let body_h = (status_y - body_y).max(20) as u32;

        // Tree pane: ~28% width, clamped to keep both panes usable.
        let tree_w_target = ((cw as f32) * 0.28) as u32;
        let tree_w = tree_w_target.clamp(80, 200).min(cw.saturating_sub(120));
        let tree_x = cx + pad;

        let grid_x = cx + tree_w as i32 + pad;
        let grid_w = (cw as i32 - tree_w as i32 - pad * 2).max(60) as u32;

        let tile_w = 64u32.min(grid_w / 2).max(48);
        let tile_h = 56u32;
        let icon_w = 28u32;
        let icon_h = 24u32;

        let cols = ((grid_w.saturating_sub(8) / tile_w) as usize).max(1);
        let rows = ((body_h.saturating_sub(8) / tile_h) as usize).max(1);

        ExplorerGeom {
            menu_x,
            menu_y,
            menu_w,
            menu_h,
            addr_y,
            addr_h,
            body_y,
            body_h,
            tree_x,
            tree_w,
            grid_x,
            grid_w,
            status_y,
            tile_w,
            tile_h,
            icon_w,
            icon_h,
            cols,
            rows,
        }
    }

    /// Hit-test the folder-tree pane in Explorer view. Returns the absolute
    /// path of the clicked row, if any. `font_hint` must match the value used
    /// by the renderer so the row metric is identical.
    pub(crate) fn tree_hit_test(
        g: &ExplorerGeom,
        lx: i32,
        ly: i32,
        tree_entries: &[TreeEntry],
        font_hint: u16,
    ) -> Option<String> {
        if lx < g.tree_x || lx >= g.tree_x + g.tree_w as i32 {
            return None;
        }
        if ly < g.body_y + 4 || ly >= g.body_y + g.body_h as i32 - 4 {
            return None;
        }
        let row = ((ly - (g.body_y + 4)) / tree_line_h(font_hint)) as usize;
        let first = tree_first_row(g, tree_entries, font_hint);
        tree_entries.get(first + row).map(|e| e.path.clone())
    }

    /// Height of a folder-tree row.
    pub(crate) fn tree_line_h(font_hint: u16) -> i32 {
        (font_hint as i32 + 2).max(11)
    }

    /// First tree row to show: the current folder stays in view, about in
    /// the middle, when the tree is taller than its pane.
    pub(crate) fn tree_first_row(g: &ExplorerGeom, tree: &[TreeEntry], font_hint: u16) -> usize {
        let rows = ((g.body_h as i32 - 8) / tree_line_h(font_hint)).max(1) as usize;
        let current = tree.iter().position(|e| e.is_current).unwrap_or(0);
        current
            .saturating_sub(rows / 2)
            .min(tree.len().saturating_sub(rows))
    }

    /// Hit-test the icon grid. Returns the absolute index into `lines` (i.e.
    /// `panel.scroll + tile_index`) when the click lands on a populated tile.
    pub(crate) fn grid_hit_test(
        g: &ExplorerGeom,
        lx: i32,
        ly: i32,
        lines: &[String],
        scroll: usize,
    ) -> Option<usize> {
        if lx < g.grid_x + 2 || lx >= g.grid_x + g.grid_w as i32 - 2 {
            return None;
        }
        if ly < g.body_y + 2 || ly >= g.body_y + g.body_h as i32 - 2 {
            return None;
        }
        let col = ((lx - (g.grid_x + 4)) / g.tile_w.max(1) as i32).max(0) as usize;
        let row = ((ly - (g.body_y + 4)) / g.tile_h.max(1) as i32).max(0) as usize;
        if col >= g.cols || row >= g.rows {
            return None;
        }
        let idx = row * g.cols.max(1) + col;
        let abs = scroll + idx;
        if abs >= lines.len() {
            return None;
        }
        Some(abs)
    }

    /// Rectangle in content coordinates, used by the Explorer-view helpers.
    #[derive(Clone, Copy)]
    pub(crate) struct Box2d {
        pub x: i32,
        pub y: i32,
        pub w: u32,
        pub h: u32,
    }

    pub(crate) fn draw_outline(
        backend: &mut dyn SdiBackend,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        color: Color,
    ) -> oasis_types::error::Result<()> {
        backend.fill_rect(x, y, w, 1, color)?;
        backend.fill_rect(x, y + h as i32 - 1, w, 1, color)?;
        backend.fill_rect(x, y, 1, h, color)?;
        backend.fill_rect(x + w as i32 - 1, y, 1, h, color)?;
        Ok(())
    }

    /// Push a 1-pixel-wide rectangle outline into a batch. Mirror of
    /// [`draw_outline`] for callers that build a `Vec<BatchRect>` and
    /// submit it via [`SdiBatch::submit_rect_batch`].
    pub(crate) fn push_outline(
        batch: &mut Vec<BatchRect>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        color: Color,
    ) {
        batch.push(BatchRect {
            x,
            y,
            w,
            h: 1,
            color,
        });
        batch.push(BatchRect {
            x,
            y: y + h as i32 - 1,
            w,
            h: 1,
            color,
        });
        batch.push(BatchRect {
            x,
            y,
            w: 1,
            h,
            color,
        });
        batch.push(BatchRect {
            x: x + w as i32 - 1,
            y,
            w: 1,
            h,
            color,
        });
    }

    /// Push the rectangles for an Explorer-view file/folder icon into a
    /// batch. The Explorer-view tile loop submits all per-tile geometry
    /// via `SdiBatch::submit_rect_batch` so the WASM backend can collapse
    /// ~336 individual `fill_rect` round-trips into a single one.
    pub(crate) fn push_icon(
        batch: &mut Vec<BatchRect>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        kind: EntryKind,
        colors: &FileManagerColors,
    ) {
        match kind {
            EntryKind::Dir | EntryKind::ParentDir => {
                batch.push(BatchRect {
                    x,
                    y,
                    w,
                    h,
                    color: colors.folder_icon,
                });
                batch.push(BatchRect {
                    x,
                    y,
                    w: w / 2,
                    h: 4,
                    color: colors.folder_icon_tab,
                });
            },
            EntryKind::File => {
                batch.push(BatchRect {
                    x,
                    y,
                    w,
                    h,
                    color: colors.file_icon,
                });
                let fold = 6u32;
                batch.push(BatchRect {
                    x: x + w as i32 - fold as i32,
                    y,
                    w: fold,
                    h: fold,
                    color: colors.file_icon_fold,
                });
            },
        }
        push_outline(batch, x, y, w, h, colors.icon_outline);
    }
}

impl FileManagerApp {
    /// Status strip: the last operation's outcome, else what the active
    /// panel lists, plus the key hints.
    fn draw_status(
        &self,
        (x, y, w): (i32, i32, u32),
        colors: &FileManagerColors,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let (text, color) = match &self.status {
            Some(msg) if self.status_is_error => (msg.clone(), colors.status_error),
            Some(msg) => (msg.clone(), colors.status_text),
            None => {
                let panel = self.active();
                // Real entries only: not `..`, nor an `(empty directory)`
                // or error row.
                let count = panel
                    .entries
                    .iter()
                    .flatten()
                    .filter(|e| e.kind != EntryKind::ParentDir)
                    .count();
                let mut text = tr!("files.items", n = count);
                if !panel.marked.is_empty() {
                    text.push_str("  ");
                    text.push_str(&tr!("files.marked", n = panel.marked.len()));
                }
                if !panel.filter.is_empty() {
                    text.push_str("  ");
                    text.push_str(&tr!("files.filtered", text = panel.filter));
                }
                (text, colors.status_text)
            },
        };
        backend.fill_rect(x, y, w, FM_STATUS_H, colors.status_bg)?;
        oasis_app_core::render::draw_status_strip(
            backend,
            (x, y, w, FM_STATUS_H),
            &text,
            hint!("files.hint"),
            at.font_hint,
            (color, colors.status_text),
        )
    }

    /// Draw the list view: two panels side by side.
    pub(crate) fn draw_windowed_dual(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = FileManagerColors::from_theme(at);
        let g = dual_geom(cx, cy, cw, ch);
        let menu_style = MenuStyle::from_theme(&at.ui_theme);
        self.menu
            .draw_bar(backend, cx, cy, cw, FM_MENU_H, &menu_style)?;
        for (i, panel) in self.panels.iter().enumerate() {
            let active = i == self.active_panel;
            self.draw_pane(g.panes[i], g.rows, panel, active, &colors, backend, at)?;
        }
        self.draw_status((cx, g.status_y, cw), &colors, backend, at)?;

        // Drop-down floats above the rest of the windowed content.
        if self.menu.is_open() {
            self.menu
                .draw_dropdown(backend, (cx, cy, cw, FM_MENU_H), &menu_style)?;
        }
        Ok(())
    }

    /// One list-view panel: a heading (path, order) and its rows (mark,
    /// icon, name, size).
    #[allow(clippy::too_many_arguments)]
    fn draw_pane(
        &self,
        p: Box2d,
        rows: usize,
        panel: &FilePanel,
        active: bool,
        colors: &FileManagerColors,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        if p.w < 2 * MARK_HIT as u32 {
            return Ok(());
        }
        let font = at.font_hint;
        backend.fill_rect(p.x, p.y, p.w, p.h, colors.pane_bg)?;
        // Heading; the active panel's is highlighted.
        let (head_bg, head_text) = if active {
            (colors.selected_bg, colors.pane_selected_text)
        } else {
            (colors.pane_bg, colors.pane_dim_text)
        };
        backend.fill_rect(p.x, p.y, p.w, PANE_HEAD_H, head_bg)?;
        let order_w = order_label_w(p.w);
        let path_w = (p.w - order_w).saturating_sub(8);
        let path = path_tail(&*backend, &panel.browse_dir, font, path_w);
        backend.draw_text(&path, p.x + 4, p.y + 3, font, head_text)?;
        let arrow = if panel.reversed { "v" } else { "^" };
        let order = format!("{} {arrow}", panel.sort.label());
        let order =
            oasis_app_core::render::ellipsize(&*backend, &order, font, order_w.saturating_sub(4));
        let order_x = p.x + p.w as i32 - 4 - backend.measure_text(&order, font) as i32;
        backend.draw_text(&order, order_x, p.y + 3, font, head_text)?;
        backend.fill_rect(p.x, p.y + PANE_HEAD_H as i32, p.w, 1, colors.divider)?;

        let mut rects = Vec::new();
        let rows_y = p.y + PANE_HEAD_H as i32 + 1;
        let shown = || (panel.scroll..panel.lines.len()).take(rows).enumerate();
        for (i, idx) in shown() {
            let y = rows_y + i as i32 * LIST_ROW_H as i32;
            if active && i == panel.cursor {
                rects.push(BatchRect {
                    x: p.x + 1,
                    y,
                    w: p.w - 2,
                    h: LIST_ROW_H,
                    color: colors.selected_bg,
                });
            }
            let Some(entry) = panel.entry(idx) else {
                continue;
            };
            if entry.kind != EntryKind::ParentDir {
                push_mark(&mut rects, p.x + 4, y + 3, panel.is_marked(idx), colors);
            }
            push_icon(&mut rects, p.x + 17, y + 3, 11, 10, entry.kind, colors);
        }
        // Scroll thumb, only when there is more than fits.
        let total = panel.lines.len();
        if rows > 0 && total > rows {
            let track = rows as u32 * LIST_ROW_H;
            let thumb = (track * rows as u32 / total as u32).max(6);
            let top = panel.scroll.min(total - rows) as u32;
            let y = (track - thumb) * top / (total - rows) as u32;
            rects.push(BatchRect {
                x: p.x + p.w as i32 - 4,
                y: rows_y + y as i32,
                w: 3,
                h: thumb,
                color: colors.pane_dim_text,
            });
        }
        backend.submit_rect_batch(&rects)?;
        for (i, idx) in shown() {
            let y = rows_y + i as i32 * LIST_ROW_H as i32;
            let selected = active && i == panel.cursor;
            let (text, dim) = if selected {
                (colors.pane_selected_text, colors.pane_selected_text)
            } else {
                (colors.pane_text, colors.pane_dim_text)
            };
            let right = p.x + p.w as i32 - 5;
            let Some(entry) = panel.entry(idx) else {
                let w = (right - p.x - 5).max(0) as u32;
                let line = panel.lines[idx].trim();
                backend.draw_text_ellipsis(line, p.x + 5, y + 2, LIST_FONT, dim, w)?;
                continue;
            };
            let mut name_end = right;
            if entry.kind == EntryKind::File {
                let size = short_size(entry.size);
                let size_x = right - backend.measure_text(&size, font) as i32;
                // Names matter more than sizes in a narrow panel.
                if size_x - p.x > 100 {
                    backend.draw_text(&size, size_x, y + 4, font, dim)?;
                    name_end = size_x - 6;
                }
            }
            let x = p.x + 32;
            let w = (name_end - x).max(0) as u32;
            backend.draw_text_ellipsis(&entry.name, x, y + 2, LIST_FONT, text, w)?;
        }
        let frame = if active {
            colors.selected_text
        } else {
            colors.divider
        };
        draw_outline(backend, p.x, p.y, p.w, p.h, frame)
    }

    /// Direct-draw Explorer view in windowed mode.
    pub(crate) fn draw_windowed_explorer(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = FileManagerColors::from_theme(at);
        let panel = self.active();
        // No inner title bar -- the WM titlebar already shows "File Manager"
        // and the address bar below shows the current path.
        // Grid metrics for navigation / hit-tests were recorded by
        // `App::layout` from the same geometry.
        let g = compute_explorer_geom(cx, cy, cw, ch);

        let dark = colors.divider;

        // Menu bar via the shared MenuBar widget.
        let menu_style = MenuStyle::from_theme(&at.ui_theme);
        self.menu
            .draw_bar(backend, g.menu_x, g.menu_y, g.menu_w, g.menu_h, &menu_style)?;

        // Address bar.
        backend.fill_rect(g.menu_x, g.addr_y, g.menu_w, g.addr_h, colors.bg)?;
        backend.draw_text(
            tr!("files.address"),
            g.menu_x + 4,
            g.addr_y + 2,
            at.font_hint,
            colors.dim_text,
        )?;
        // The field starts after the label as the font draws it (a fixed
        // 56 px let wider fonts run the label into the path).
        let addr_label_w = backend.measure_text(tr!("files.address"), at.font_hint) as i32;
        let addr_field_x = g.menu_x + (addr_label_w + 8).max(56);
        let addr_field_w = (g.menu_x + g.menu_w as i32 - 4 - addr_field_x).max(0) as u32;
        backend.fill_rect(
            addr_field_x,
            g.addr_y + 1,
            addr_field_w,
            g.addr_h - 2,
            colors.pane_bg,
        )?;
        draw_outline(
            backend,
            addr_field_x,
            g.addr_y + 1,
            addr_field_w,
            g.addr_h - 2,
            dark,
        )?;
        // A path too long for the field keeps its tail (the folder you
        // are in), led by "...".
        let path = path_tail(
            &*backend,
            &panel.browse_dir,
            at.font_hint,
            addr_field_w.saturating_sub(8),
        );
        backend.draw_text(
            &path,
            addr_field_x + 4,
            g.addr_y + 3,
            at.font_hint,
            colors.pane_text,
        )?;

        // Tree pane.
        backend.fill_rect(g.tree_x, g.body_y, g.tree_w, g.body_h, colors.pane_bg)?;
        draw_outline(backend, g.tree_x, g.body_y, g.tree_w, g.body_h, dark)?;
        let tree_entries = &panel.tree_entries;
        let tree_line_h = tree_line_h(at.font_hint);
        let first = tree_first_row(&g, tree_entries, at.font_hint);
        for (i, entry) in tree_entries.iter().skip(first).enumerate() {
            let y = g.body_y + 4 + i as i32 * tree_line_h;
            if y + tree_line_h > g.body_y + g.body_h as i32 - 4 {
                break;
            }
            if entry.is_current {
                backend.fill_rect(
                    g.tree_x + 2,
                    y,
                    g.tree_w.saturating_sub(4),
                    tree_line_h as u32,
                    colors.selected_bg,
                )?;
            }
            let indent = entry.depth as i32 * 8;
            let color = if entry.is_current {
                colors.pane_selected_text
            } else {
                colors.pane_text
            };
            backend.draw_text_ellipsis(
                &entry.label,
                g.tree_x + 4 + indent,
                y + 1,
                at.font_hint,
                color,
                (g.tree_w as i32 - 8 - indent).max(0) as u32,
            )?;
        }

        // Grid pane. The tile loop produces ~7 rects + 1 text per tile
        // (icon body, fold, 4-side outline, optional selection, label).
        // For the 48-tile maximum that's ~336 rects + 48 texts per frame.
        // Collecting them into batches collapses the per-item wasm-bindgen
        // cost into one round-trip per batch on the WASM backend; native
        // backends fall through to the per-item default.
        backend.fill_rect(g.grid_x, g.body_y, g.grid_w, g.body_h, colors.pane_bg)?;
        draw_outline(backend, g.grid_x, g.body_y, g.grid_w, g.body_h, dark)?;
        let count_visible = g.cols * g.rows;
        let mut tile_rects: Vec<BatchRect> = Vec::with_capacity(count_visible * 7);
        // Labels are owned `String`s held here so the `BatchText<'_>`
        // entries can borrow them with a stable lifetime.
        let mut tile_labels: Vec<(i32, i32, Color, String, u16)> =
            Vec::with_capacity(count_visible);
        for i in 0..count_visible {
            let abs_idx = panel.scroll + i;
            let Some(line) = panel.lines.get(abs_idx) else {
                break;
            };
            let row = i / g.cols.max(1);
            let col = i % g.cols.max(1);
            let tx = g.grid_x + 4 + col as i32 * g.tile_w as i32;
            let ty = g.body_y + 4 + row as i32 * g.tile_h as i32;
            if tx + g.tile_w as i32 > g.grid_x + g.grid_w as i32 - 2
                || ty + g.tile_h as i32 > g.body_y + g.body_h as i32 - 2
            {
                break;
            }
            let is_selected = abs_idx == panel.scroll + panel.cursor;
            if is_selected {
                tile_rects.push(BatchRect {
                    x: tx,
                    y: ty,
                    w: g.tile_w,
                    h: g.tile_h,
                    color: colors.selected_bg,
                });
            }
            // Informational rows (`(empty directory)`) draw as a file.
            let (name, kind) = match panel.entry(abs_idx) {
                Some(e) => (e.name.clone(), e.kind),
                None => (line.trim().to_string(), EntryKind::File),
            };
            let icon_x = tx + (g.tile_w as i32 - g.icon_w as i32) / 2;
            let icon_y = ty + 4;
            push_icon(
                &mut tile_rects,
                icon_x,
                icon_y,
                g.icon_w,
                g.icon_h,
                kind,
                &colors,
            );
            if tile_has_mark(panel, abs_idx) {
                let on = panel.is_marked(abs_idx);
                push_mark(&mut tile_rects, tx + 2, ty + 2, on, &colors);
            }
            // Tile labels fit the tile in pixels (as the font draws them),
            // centred under the icon: a name too wide first drops to a
            // smaller size (down to 8 px), then is ellipsized. A
            // character-count cut spilled wide glyphs into the next tile.
            let label_max_w = g.tile_w.saturating_sub(2);
            let size = (8..=at.font_hint.max(8))
                .rev()
                .find(|&s| backend.measure_text(&name, s) <= label_max_w)
                .unwrap_or(8.min(at.font_hint));
            let label =
                oasis_app_core::render::ellipsize(&*backend, &name, size, label_max_w).into_owned();
            let label_w = backend.measure_text(&label, size);
            let label_x = tx + (g.tile_w as i32 - label_w as i32).max(2) / 2;
            let label_color = if is_selected {
                colors.pane_selected_text
            } else {
                colors.pane_text
            };
            let label_y = icon_y + g.icon_h as i32 + 2;
            tile_labels.push((label_x, label_y, label_color, label, size));
        }
        if !tile_rects.is_empty() {
            backend.submit_rect_batch(&tile_rects)?;
        }
        // One batch per font size (shrunk labels draw smaller).
        let mut sizes: Vec<u16> = tile_labels.iter().map(|l| l.4).collect();
        sizes.sort_unstable();
        sizes.dedup();
        for size in sizes {
            let text_batch: Vec<BatchText<'_>> = tile_labels
                .iter()
                .filter(|l| l.4 == size)
                .map(|(x, y, color, label, _)| BatchText {
                    text: label.as_str(),
                    x: *x,
                    y: *y,
                    color: *color,
                })
                .collect();
            backend.submit_text_batch(&text_batch, size, false, false)?;
        }

        self.draw_status((g.menu_x, g.status_y, g.menu_w), &colors, backend, at)?;

        // Drop-down floats above the rest of the windowed content.
        if self.menu.is_open() {
            self.menu.draw_dropdown(
                backend,
                (g.menu_x, g.menu_y, g.menu_w, g.menu_h),
                &menu_style,
            )?;
        }

        Ok(())
    }
}

/// `path` cut from the front to fit `max_w` pixels: `"..."` plus as much
/// of its end as fits (empty when not even that does).
fn path_tail<'a>(
    backend: &dyn SdiBackend,
    path: &'a str,
    font_size: u16,
    max_w: u32,
) -> std::borrow::Cow<'a, str> {
    if backend.measure_text(path, font_size) <= max_w {
        return path.into();
    }
    let room = max_w.saturating_sub(backend.measure_text("...", font_size));
    let start = path
        .char_indices()
        .map(|(i, _)| i)
        .find(|&i| backend.measure_text(&path[i..], font_size) <= room);
    match start {
        Some(i) if i < path.len() => format!("...{}", &path[i..]).into(),
        _ => "".into(),
    }
}
