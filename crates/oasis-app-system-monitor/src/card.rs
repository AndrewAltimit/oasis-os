//! Table card shared by the Network and Package Manager windows: rows of
//! cells on a rounded card, scrolled when the window is too short, and a
//! footer line below.

use oasis_app_core::render::draw_status_strip;
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::bitmap_font::bitmap_line_height;

use crate::render::SysmonColors;

/// Padding around the card and inside it.
const PAD: i32 = 6;
/// Side of a row's status dot.
const DOT: u32 = 7;

/// One table row.
#[derive(Debug, Clone, Default)]
pub(crate) struct Row {
    /// On / off status dot in front of the first cell.
    pub(crate) dot: Option<bool>,
    pub(crate) cells: Vec<String>,
}

/// A table with its scroll position.
#[derive(Debug, Clone, Default)]
pub(crate) struct Table {
    /// Column titles (empty = no header row).
    pub(crate) header: Vec<String>,
    pub(crate) rows: Vec<Row>,
    pub(crate) footer: String,
    scroll: usize,
    /// Rows the window shows, from the last layout.
    visible: usize,
}

/// `(row height, footer strip height)`.
fn metrics(at: &ActiveTheme) -> (i32, i32) {
    let line = bitmap_line_height(at.font_hint) as i32;
    (line + 7, line + 6)
}

impl Table {
    /// Record how many rows a window `ch` tall shows.
    pub(crate) fn layout(&mut self, ch: u32, at: &ActiveTheme) {
        let (row_h, foot_h) = metrics(at);
        let room = ch as i32 - foot_h - 3 * PAD;
        let header = i32::from(!self.header.is_empty());
        self.visible = (room / row_h - header).max(1) as usize;
        self.scroll_by(0);
    }

    /// Scroll by `delta` rows.
    pub(crate) fn scroll_by(&mut self, delta: isize) {
        let max = self.rows.len().saturating_sub(self.visible);
        self.scroll = self.scroll.saturating_add_signed(delta).min(max);
    }

    /// The rows as text lines (`App::lines`).
    pub(crate) fn text_lines(&self) -> Vec<String> {
        let rows = self.rows.iter().map(|r| r.cells.join("  "));
        rows.chain([self.footer.clone()]).collect()
    }

    pub(crate) fn draw(
        &self,
        (cx, cy, cw, ch): (i32, i32, u32, u32),
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = SysmonColors::from_theme(at);
        let font = at.font_hint;
        let (row_h, foot_h) = metrics(at);
        backend.fill_rect(cx, cy, cw, ch, colors.bg)?;
        let (x, y) = (cx + PAD, cy + PAD);
        let w = cw.saturating_sub(2 * PAD as u32);
        let shown = self.rows.iter().skip(self.scroll).take(self.visible);
        let header = (!self.header.is_empty()).then_some(&self.header);
        let n = shown.len() as i32 + header.iter().len() as i32;
        let max_h = (ch as i32 - foot_h - 2 * PAD).max(0);
        let h = (n * row_h + PAD).min(max_h) as u32;
        let radius = at.ui_theme.border_radius_md;
        backend.fill_rounded_rect(x, y, w, h, radius, colors.card_bg)?;
        backend.stroke_rounded_rect(x, y, w, h, radius, 1, colors.card_border)?;

        let dots = self.rows.iter().any(|r| r.dot.is_some());
        let left = x + PAD + if dots { DOT as i32 + 6 } else { 0 };
        let right = x + w as i32 - PAD;
        let text_dy = (row_h - bitmap_line_height(font) as i32) / 2;
        // Every column but the last is as wide as its widest cell; the last
        // one is right-aligned.
        let col_w = |i: usize| -> i32 {
            let cells = self.rows.iter().filter_map(|r| r.cells.get(i));
            cells
                .chain(self.header.get(i))
                .map(|c| backend.measure_text(c, font) as i32)
                .max()
                .unwrap_or(0)
                + 14
        };
        let cols = self.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        let mut col_x = vec![left];
        for i in 1..cols {
            col_x.push((col_x[i - 1] + col_w(i - 1)).min(right));
        }
        let mut cells = |cells: &[String], y: i32, first: Color, rest: Color| {
            for (i, cell) in cells.iter().enumerate() {
                let mut cell_x = col_x.get(i).copied().unwrap_or(right);
                if i > 0 && i + 1 == cells.len() {
                    cell_x = cell_x.max(right - backend.measure_text(cell, font) as i32);
                }
                let end = match col_x.get(i + 1) {
                    Some(next) if i + 1 < cells.len() => *next - 4,
                    _ => right,
                };
                let color = if i == 0 { first } else { rest };
                let max_w = (end - cell_x).max(0) as u32;
                backend.draw_text_ellipsis(cell, cell_x, y, font, color, max_w)?;
            }
            Ok::<_, oasis_types::error::OasisError>(())
        };
        let mut row_y = y + PAD / 2;
        if let Some(header) = header {
            cells(header, row_y + text_dy, colors.label, colors.label)?;
            row_y += row_h;
        }
        let first_row_y = row_y;
        for row in shown.clone() {
            cells(&row.cells, row_y + text_dy, colors.text, colors.text)?;
            row_y += row_h;
        }
        for (i, row) in shown.enumerate() {
            let row_y = first_row_y + i as i32 * row_h;
            if i > 0 || header.is_some() {
                let line_w = (right - x - PAD).max(0) as u32;
                backend.fill_rect(x + PAD, row_y, line_w, 1, colors.card_border)?;
            }
            if let Some(on) = row.dot {
                let color = if on { colors.on } else { colors.off };
                let dot_y = row_y + (row_h - DOT as i32) / 2;
                backend.fill_rounded_rect(x + PAD, dot_y, DOT, DOT, DOT as u16 / 2, color)?;
            }
        }

        let more = if self.rows.len() > self.visible {
            format!("{}/{}", self.scroll + self.visible, self.rows.len())
        } else {
            String::new()
        };
        draw_status_strip(
            backend,
            (cx, cy + ch as i32 - foot_h, cw, foot_h as u32),
            &self.footer,
            &more,
            font,
            (colors.footer, colors.footer),
        )
    }
}
