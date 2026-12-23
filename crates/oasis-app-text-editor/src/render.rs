use std::collections::HashMap;

use crate::colors::EditorColors;
use crate::{EditorMode, FileType, TextEditorApp};
use oasis_app_core::render::ellipsize;
use oasis_app_core::unsaved_prompt::{UnsavedColors, draw_unsaved_prompt};
use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::{SdiBackend, bitmap_measure_text};

/// Gap between the top of the text area and the first text row.
pub(crate) const NP_PAD_TOP: i32 = 6;
/// Menu bar and status strip heights of the windowed Notepad layout.
pub(crate) const NP_MENU_H: u32 = 18;
const NP_STATUS_H: u32 = 18;

/// Left inset of the text from the text area's edge.
pub(crate) const NP_PAD_LEFT: i32 = 8;
/// Font size of the text area.
pub(crate) const NP_FONT_SIZE: u16 = 12;
/// Room the caret keeps from the text area's right edge.
const H_SCROLL_MARGIN: u32 = 16;

/// Space between the line numbers and the text.
const GUTTER_GAP: u32 = 8;

/// Text whose backend width identifies the text-area font: when it
/// changes (a skin swap to or from a TTF), [`Advances`] starts over.
const FONT_PROBE: &str = "Wi0";
/// Most characters [`Advances`] remembers before starting over.
const MAX_ADVANCES: usize = 4096;

/// Per-character advances of the text-area font as the backend measured
/// them while drawing. Clicks get no backend, so caret hit-testing sums
/// these instead of the bitmap font's widths: under a TTF skin a click
/// lands on the glyph drawn there. A character not drawn yet falls back
/// to its bitmap-font advance.
#[derive(Debug, Default)]
pub(crate) struct Advances {
    /// Backend width of [`FONT_PROBE`] when the table was filled.
    probe: u32,
    table: HashMap<char, u32>,
}

impl Advances {
    /// Measure every character of `text` the table does not know yet,
    /// first starting over if the backend's font changed.
    pub(crate) fn learn(&mut self, text: &str, backend: &dyn SdiBackend) {
        let probe = backend.measure_text(FONT_PROBE, NP_FONT_SIZE);
        if probe != self.probe || self.table.len() > MAX_ADVANCES {
            self.table.clear();
            self.probe = probe;
        }
        let mut buf = [0u8; 4];
        for c in text.chars() {
            self.table
                .entry(c)
                .or_insert_with(|| backend.measure_text(c.encode_utf8(&mut buf), NP_FONT_SIZE));
        }
    }

    /// Advance of `c` in the text-area font.
    pub(crate) fn advance(&self, c: char) -> u32 {
        self.table
            .get(&c)
            .copied()
            .unwrap_or_else(|| bitmap_measure_text(c.encode_utf8(&mut [0u8; 4]), NP_FONT_SIZE))
    }

    /// Width of `text` in the text-area font.
    pub(crate) fn width(&self, text: &str) -> u32 {
        text.chars().map(|c| self.advance(c)).sum()
    }
}

/// Horizontal scroll (px) of a text area `cw` wide whose caret sits
/// `caret_px` from the text origin: 0 while the caret fits, otherwise just
/// enough to keep it [`H_SCROLL_MARGIN`] from the right edge. Stateless, so
/// drawing and click hit-testing always agree.
pub(crate) fn h_scroll(caret_px: u32, cw: u32) -> u32 {
    let room = cw.saturating_sub(NP_PAD_LEFT as u32 + H_SCROLL_MARGIN);
    caret_px.saturating_sub(room)
}

/// `(text rows, row height)` of the windowed editor viewport in a content
/// area `ch` tall: what `draw_notepad` draws and `App::layout` records.
pub(crate) fn notepad_viewport(ch: u32, at: &ActiveTheme) -> (usize, i32) {
    let area_h = ch.saturating_sub(NP_MENU_H + NP_STATUS_H) as i32;
    let line_h = at.terminal_line_height.max(14) as i32;
    (((area_h - NP_PAD_TOP) / line_h).max(0) as usize, line_h)
}

impl TextEditorApp {
    /// Format the buffer lines with line numbers for display.
    pub fn format_display_lines(&self) -> Vec<String> {
        (0..self.buffer.line_count())
            .map(|i| self.format_display_line(i))
            .collect()
    }

    /// Format one buffer line as `">   12 | text"` (marker on the cursor
    /// line).
    fn format_display_line(&self, i: usize) -> String {
        let text = self.buffer.get_line(i).unwrap_or("");
        let num = i + 1;
        let marker = if i == self.cursor_line { ">" } else { " " };
        format!("{marker}{num:>4} | {text}")
    }

    /// Text rows visible in the editor viewport: the last rendered
    /// viewport, or the fullscreen layout estimate before the first draw
    /// (minus the status line).
    pub(crate) fn page_lines(&self) -> usize {
        match self.viewport_lines {
            0 => self.content.cached_max_visible.max(2) - 1,
            n => n,
        }
    }

    /// Ensure the cursor line is within the visible scroll window.
    pub(crate) fn ensure_cursor_visible(&mut self) {
        let page = self.page_lines().max(1);
        if self.cursor_line < self.content.scroll {
            self.content.scroll = self.cursor_line;
        } else if self.cursor_line >= self.content.scroll + page {
            self.content.scroll = self.cursor_line + 1 - page;
        }
    }

    /// Width of the line-number column (0 when hidden) for digits
    /// `digit_w` wide.
    pub(crate) fn gutter_width(&self, digit_w: u32) -> u32 {
        if !self.line_numbers {
            return 0;
        }
        let digits = self.buffer.line_count().to_string().len().max(2) as u32;
        digits * digit_w + GUTTER_GAP
    }

    /// Short mode label for the status bar.
    fn mode_label(&self) -> &'static str {
        match self.mode {
            EditorMode::Normal => tr!("editor.normal"),
            EditorMode::Insert => tr!("editor.insert"),
            EditorMode::Find => tr!("ui.find"),
            EditorMode::Replace | EditorMode::ConfirmReplace => tr!("ui.replace"),
            EditorMode::GoToLine => tr!("editor.goto"),
            EditorMode::SaveAs => tr!("ui.save_as"),
            EditorMode::Saving | EditorMode::ConfirmDiscard => tr!("ui.save"),
        }
    }

    /// The Save-as path as its prompt shows it: a suggested name (about to
    /// be replaced) is bracketed like a selection.
    fn name_field(&self) -> String {
        if !self.name_primed {
            return format!("{}_", self.prompt_input);
        }
        let folder = self.prompt_input.rfind('/').map_or(0, |i| i + 1);
        let (folder, name) = self.prompt_input.split_at(folder);
        format!("{folder}[{name}]")
    }

    /// Name of the document, for the status bar and the prompts.
    fn document_name(&self) -> &str {
        match &self.file_path {
            Some(path) => path.rsplit('/').next().unwrap_or(path),
            None => tr!("ui.untitled"),
        }
    }

    /// The find query as the prompt shows it: a primed (carried-over,
    /// about to be replaced) query is bracketed like a selection.
    fn query_field(&self) -> String {
        if self.query_primed {
            format!("[{}]", self.find_query)
        } else {
            self.find_query.clone()
        }
    }

    /// Left status-bar text: the active prompt, a status message, or the
    /// file summary.
    pub(crate) fn status_left(&self, file_summary: bool) -> String {
        let mode = self.mode_label();
        match self.mode {
            EditorMode::Find => {
                let caret = if self.query_primed { "" } else { "_" };
                let query = format!("{}{caret}", self.query_field());
                return format!("{mode}  |  {}", tr!("editor.find_prompt", text = query));
            },
            EditorMode::Replace => {
                let (f, r) = match (self.replace_focus, self.query_primed) {
                    (true, _) => ("", "_"),
                    (false, true) => ("", ""),
                    (false, false) => ("_", ""),
                };
                return tr!(
                    "editor.replace_prompt",
                    find = format!("{}{f}", self.query_field()),
                    replace = format!("{}{r}", self.replace_text),
                );
            },
            EditorMode::GoToLine => {
                return tr!(
                    "editor.goto_prompt",
                    text = format!("{}_", self.prompt_input)
                );
            },
            EditorMode::SaveAs => {
                // An empty / folder-only path was refused: say why.
                let prompt = tr!("editor.save_as_prompt", text = self.name_field());
                return match &self.status_message {
                    Some(msg) => format!("{prompt}  |  {msg}"),
                    None => prompt,
                };
            },
            EditorMode::ConfirmReplace => {
                let path = self.replace_save.as_ref().map_or("", |s| &s.path);
                let name = path.rsplit('/').next().unwrap_or(path);
                return tr!("editor.replace_file", name = name);
            },
            _ => {},
        }
        if let Some(ref msg) = self.status_message {
            return format!("{mode}  |  {msg}");
        }
        let lines = tr!("editor.lines", n = self.buffer.line_count());
        if file_summary {
            let file_label = self.document_name();
            let mod_marker = if self.modified { "*" } else { "" };
            format!("{mode}  |  {file_label}{mod_marker}  |  {lines}")
        } else {
            format!("{mode}  |  {lines}")
        }
    }

    /// Right status-bar text: 1-based line and character column.
    pub(crate) fn status_position(&self) -> String {
        let (line, col) = (self.cursor_line + 1, self.cursor_char_col() + 1);
        let position = tr!("editor.position", line = line, col = col);
        match self.selection() {
            Some((s, e)) => {
                let n = self.buffer.text_range(s, e).chars().count();
                format!("{position}  {}", tr!("editor.selected", n = n))
            },
            None => position,
        }
    }

    /// Byte range of `line_idx` covered by the selection, if any. The end
    /// is `None` when the selection continues past the end of the line.
    pub(crate) fn selection_on_line(&self, line_idx: usize) -> Option<(usize, Option<usize>)> {
        let (s, e) = self.selection()?;
        if line_idx < s.0 || line_idx > e.0 {
            return None;
        }
        let from = if line_idx == s.0 { s.1 } else { 0 };
        let to = if line_idx == e.0 { Some(e.1) } else { None };
        Some((from, to))
    }

    /// Rebuild the listing-style display lines (`App::lines`) and update
    /// ContentState.
    ///
    /// Only the visible window is formatted (plus the status line): this
    /// runs on every key press, and formatting the whole buffer made each
    /// keystroke O(file size).
    pub(crate) fn rebuild_display_lines(&mut self) {
        let count = self.buffer.line_count();
        let first = self.content.scroll.min(count);
        let end = first.saturating_add(self.page_lines()).min(count);
        let mut lines = std::mem::take(&mut self.content.lines);
        lines.clear();
        lines.extend((first..end).map(|i| self.format_display_line(i)));

        // Status bar line at the end.
        let mode_str = self.mode_label().to_uppercase();
        let mod_str = if self.modified { " [Modified]" } else { "" };
        let pos_str = format!(
            "Ln {}, Col {}",
            self.cursor_line + 1,
            self.cursor_char_col() + 1
        );
        let status = if let Some(ref msg) = self.status_message {
            format!("-- {mode_str} -- {pos_str}{mod_str}  {msg}")
        } else {
            format!("-- {mode_str} -- {pos_str}{mod_str}")
        };
        lines.push(status);

        self.content.lines = lines;

        // Update content cursor/scroll to track editor cursor.
        let vis = self.content.cached_max_visible.max(1);
        self.content.cursor = self
            .cursor_line
            .saturating_sub(self.content.scroll)
            .min(vis.saturating_sub(1));
    }

    /// Build the title string.
    pub(crate) fn build_title(&self) -> String {
        match &self.file_path {
            Some(fp) => {
                let name = fp.rsplit('/').next().unwrap_or(fp);
                format!("Text Editor - {name}")
            },
            None => "Text Editor".to_string(),
        }
    }

    /// Draw the full Windows-Notepad-style editor window: menu bar,
    /// text area (syntax-highlighted when applicable), and status bar.
    /// This is the primary windowed renderer for the Text Editor app.
    ///
    /// No inner title bar — the WM titlebar already shows the app title.
    /// The open file's name (and modified marker) live in the status bar.
    pub(crate) fn draw_notepad(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = EditorColors::from_theme(at);
        let full_w = cw;
        let body_bg = colors.bg;
        let body_fg = colors.text;
        let selection_bg = colors.selection_bg;
        let current_line_bg = colors.current_line_bg;

        // Menu bar at the very top: real widget with live drop-downs.
        let menu_h: u32 = 18;
        let menu_y = cy;
        let menu_style = colors.menu;
        self.menu
            .draw_bar(backend, cx, menu_y, cw, menu_h, &menu_style)?;

        // Text area.
        let area_y = menu_y + menu_h as i32;
        let status_h: u32 = 18;
        let area_h = (cy + ch as i32 - area_y - status_h as i32).max(0) as u32;
        backend.fill_rect(cx, area_y, cw, area_h, body_bg)?;

        let font_size = NP_FONT_SIZE;
        let pad_top = NP_PAD_TOP;
        // Scroll horizontally so a caret past the right edge stays visible;
        // the text area is clipped so scrolled text can't spill out.
        let caret_line = self.buffer.get_line(self.cursor_line).unwrap_or("");
        // Remember the drawn glyphs' advances for click hit-testing.
        {
            let mut advances = self.advances.borrow_mut();
            advances.learn(caret_line, &*backend);
            advances.learn("0", &*backend);
            let (rows, _) = notepad_viewport(ch, at);
            let end = (self.content.scroll + rows).min(self.buffer.line_count());
            for line in self.content.scroll..end {
                advances.learn(self.buffer.get_line(line).unwrap_or(""), &*backend);
            }
        }
        let caret_px = backend.measure_text(
            &caret_line[..caret_line.floor_char_boundary(self.cursor_col)],
            font_size,
        );
        let gutter = self.gutter_width(backend.measure_text("0", font_size));
        let pad_left = NP_PAD_LEFT - h_scroll(caret_px, cw.saturating_sub(gutter)) as i32;
        // Same viewport `App::layout` recorded for scrolling and clicks.
        let (max_lines, line_h) = notepad_viewport(ch, at);
        let first = self.content.scroll;
        if gutter > 0 {
            backend.push_clip_rect(cx, area_y, cw, area_h)?;
            let end = (first + max_lines).min(self.buffer.line_count());
            let right = cx + NP_PAD_LEFT + (gutter - GUTTER_GAP) as i32;
            for (row, line) in (first..end).enumerate() {
                let number = (line + 1).to_string();
                let x = right - backend.measure_text(&number, font_size) as i32;
                let y = area_y + pad_top + row as i32 * line_h;
                backend.draw_text(&number, x, y, font_size, colors.line_number)?;
            }
            backend.pop_clip_rect()?;
        }
        // The text (and its bands) start right of the line numbers.
        let (cx, cw) = (cx + gutter as i32, cw.saturating_sub(gutter));
        backend.push_clip_rect(cx, area_y, cw, area_h)?;
        let visible = self
            .buffer
            .line_count()
            .saturating_sub(first)
            .min(max_lines);

        // Syntax spans for the visible window come from the buffer's cache:
        // block-comment state above the viewport is remembered per line and
        // the window's spans are re-used until an edit or scroll.
        let theme = &colors.syntax;
        let highlighted = self.file_type != FileType::Plain;
        let window = if highlighted { visible } else { 0 };
        let drawn = self
            .buffer
            .with_visible_spans(self.file_type, first, window, |spans| {
                for i in 0..visible {
                    let line_idx = first + i;
                    let y = area_y + pad_top + i as i32 * line_h;

                    // Current-line highlight on the active line.
                    if line_idx == self.cursor_line {
                        backend.fill_rect(cx, y - 1, cw, line_h as u32, current_line_bg)?;
                    }

                    let Some(line_text) = self.buffer.get_line(line_idx) else {
                        continue;
                    };

                    // Selection band behind the text.
                    if let Some((from, to)) = self.selection_on_line(line_idx) {
                        let from = line_text.floor_char_boundary(from);
                        let x0 = backend.measure_text(&line_text[..from], font_size) as i32;
                        let x1 = match to {
                            Some(to) => {
                                let to = line_text.floor_char_boundary(to);
                                backend.measure_text(&line_text[..to], font_size) as i32
                            },
                            // Selected newline: extend a little past the text.
                            None => backend.measure_text(line_text, font_size) as i32 + 6,
                        };
                        if x1 > x0 {
                            backend.fill_rect(
                                cx + pad_left + x0,
                                y - 1,
                                (x1 - x0) as u32,
                                line_h as u32,
                                selection_bg,
                            )?;
                        }
                    }

                    match spans.get(i) {
                        Some(line_spans) => {
                            let mut text_x = cx + pad_left;
                            for span in line_spans {
                                let segment = &line_text[span.start..span.end];
                                if segment.is_empty() {
                                    continue;
                                }
                                let color = theme.color_for(span.kind);
                                backend.draw_text(segment, text_x, y, font_size, color)?;
                                text_x += backend.measure_text(segment, font_size) as i32;
                            }
                        },
                        None => {
                            backend.draw_text(line_text, cx + pad_left, y, font_size, body_fg)?;
                        },
                    }

                    // Cursor caret on the active line — a solid 2px bar,
                    // accent-colored in Insert mode and dimmer in Normal
                    // mode. Kept opaque rather than blinking to avoid
                    // burning frame time on a redraw just for the caret.
                    if line_idx == self.cursor_line {
                        // Byte columns: the prefix is a zero-copy slice.
                        let prefix = &line_text[..line_text.floor_char_boundary(self.cursor_col)];
                        let caret_x =
                            cx + pad_left + backend.measure_text(prefix, font_size) as i32;
                        let caret_color = if self.mode == EditorMode::Insert {
                            colors.caret
                        } else {
                            colors.caret_normal
                        };
                        backend.fill_rect(caret_x, y - 1, 2, line_h as u32, caret_color)?;
                    }
                }
                Ok::<(), oasis_types::error::OasisError>(())
            });
        backend.pop_clip_rect()?;
        drawn?;

        // Status bar, over the full width again.
        let (cx, cw) = (cx - gutter as i32, full_w);
        let status_y = cy + ch as i32 - status_h as i32;
        let status_fg = colors.status_text;
        backend.fill_rect(cx, status_y, cw, status_h, colors.status_bg)?;
        backend.fill_rect(cx, status_y, cw, 1, colors.border)?;

        // The file name lives here now that there's no inner title bar.
        let position = self.status_position();
        let status_left = self.status_left(true);
        let room = cw.saturating_sub(12);
        let shown = if matches!(self.mode, EditorMode::SaveAs | EditorMode::GoToLine) {
            // What is being typed is at the end.
            keep_tail(backend, &status_left, 11, room)
        } else {
            ellipsize(backend, &status_left, 11, room)
        };
        backend.draw_text(&shown, cx + 6, status_y + 4, 11, status_fg)?;

        let left_w = backend.measure_text(&status_left, 11);
        let pos_w = backend.measure_text(&position, 11);
        let pos_x = cx + cw as i32 - pos_w as i32 - 8;
        if status_position_fits(cx + 6, left_w, pos_x) {
            backend.draw_text(&position, pos_x, status_y + 4, 11, status_fg)?;
        }

        if self.mode == EditorMode::ConfirmDiscard {
            let menu = &menu_style;
            let prompt = UnsavedColors {
                bg: menu.dropdown_bg,
                text: menu.item_text,
                dim_text: menu.item_text,
                frame: menu.separator,
                default_bg: menu.item_hot_bg,
                default_text: menu.item_hot_text,
            };
            let area = prompt_area(cx, cy, cw, ch);
            draw_unsaved_prompt(backend, area, self.document_name(), at.font_hint, &prompt)?;
        }

        // Drop-down must render ABOVE the text area and status bar.
        // Draw it last so it naturally layers on top without needing
        // any z-ordering from the backend.
        if self.menu.is_open() {
            self.menu
                .draw_dropdown(backend, (cx, menu_y, cw, menu_h), &menu_style)?;
        }

        Ok(())
    }
}

/// What the unsaved-changes prompt is centred over in a content area at
/// `(cx, cy)`: the text area.
pub(crate) fn prompt_area(cx: i32, cy: i32, cw: u32, ch: u32) -> (i32, i32, u32, u32) {
    let h = ch.saturating_sub(NP_MENU_H + NP_STATUS_H);
    (cx, cy + NP_MENU_H as i32, cw, h)
}

/// `text` cut at its start to fit `max_w` pixels, the end being what
/// matters.
fn keep_tail<'a>(
    backend: &dyn SdiBackend,
    text: &'a str,
    font: u16,
    max_w: u32,
) -> std::borrow::Cow<'a, str> {
    if backend.measure_text(text, font) <= max_w {
        return text.into();
    }
    text.char_indices()
        .skip(1)
        .map(|(i, _)| format!("...{}", &text[i..]))
        .find(|t| backend.measure_text(t, font) <= max_w)
        .unwrap_or_default()
        .into()
}

/// Gap kept between the left status text and the right-aligned
/// "Ln / Col" readout.
const STATUS_GAP: i32 = 8;

/// Whether the "Ln / Col" readout at `pos_x` clears the left status text
/// (`left_w` px wide from `left_x`). A long prompt (a Save-as path) wins: the readout
/// is dropped instead of being drawn on top of it.
fn status_position_fits(left_x: i32, left_w: u32, pos_x: i32) -> bool {
    left_x
        .saturating_add(left_w as i32)
        .saturating_add(STATUS_GAP)
        <= pos_x
}

#[cfg(test)]
mod tests {
    use oasis_app_core::App;
    use oasis_skin::ActiveTheme;
    use oasis_test_backend::{DrawCommand, RecordingBackend};
    use oasis_types::backend::Color;

    use crate::TextEditorApp;

    fn dark_theme() -> ActiveTheme {
        let mut at = ActiveTheme::default();
        at.app.bg = Color::rgb(20, 22, 30);
        at.app.text = Color::rgb(210, 210, 220);
        at
    }

    fn fills(rec: &RecordingBackend) -> Vec<(i32, i32, u32, Color)> {
        rec.commands()
            .iter()
            .filter_map(|c| match c {
                DrawCommand::FillRect { x, y, w, color, .. } => Some((*x, *y, *w, *color)),
                _ => None,
            })
            .collect()
    }

    /// The windowed text area must paint the skin's app background, not a
    /// hardcoded white box.
    #[test]
    fn windowed_body_background_follows_dark_theme() {
        let at = dark_theme();
        let app = TextEditorApp::open_file("/a.rs", "fn main() {}\n// hi");
        let mut rec = RecordingBackend::new(400, 300);
        app.draw_windowed(0, 0, 400, 300, &mut rec, &at)
            .expect("draw");
        let fills = fills(&rec);
        // Text area starts right under the 18px menu bar and spans the width.
        let area = fills
            .iter()
            .find(|(x, y, w, _)| *x == 0 && *y == 18 && *w == 400)
            .expect("text area fill");
        assert_eq!(area.3, at.app.bg);
        let white = Color::rgb(255, 255, 255);
        assert!(
            fills.iter().all(|f| f.3 != white || f.1 < 18),
            "no white fills below the menu bar"
        );
    }

    /// Texts drawn on the status strip row (`y`), as `(text, x)`.
    fn status_texts(rec: &RecordingBackend, y: i32) -> Vec<(String, i32)> {
        rec.commands()
            .iter()
            .filter_map(|c| match c {
                DrawCommand::DrawText { text, x, y: ty, .. } if *ty == y => {
                    Some((text.clone(), *x))
                },
                _ => None,
            })
            .collect()
    }

    /// The Save-as prompt and the right-aligned "Ln / Col" readout do not
    /// overlap: a prompt too long for both wins, and shows its end.
    #[test]
    fn save_as_prompt_does_not_overlap_the_position_readout() {
        let at = ActiveTheme::default();
        let mut app = TextEditorApp::open_file("/a.txt", "words");
        app.enter_mode(crate::EditorMode::SaveAs);
        app.name_primed = false;
        app.prompt_input = "/home/user/some/long/folder/of/notes/todo.txt".into();
        let h = 200;
        let status_y = h as i32 - 18 + 4;

        let mut rec = RecordingBackend::new(240, h);
        app.draw_windowed(0, 0, 240, h, &mut rec, &at)
            .expect("draw");
        let row = status_texts(&rec, status_y);
        assert_eq!(row.len(), 1, "the readout overlapped the prompt: {row:?}");
        assert!(row[0].0.ends_with("todo.txt_"), "{row:?}");
        let width = oasis_types::backend::SdiCore::measure_text(&rec, &row[0].0, 11);
        assert!(row[0].1 + width as i32 <= 240, "{row:?}");

        // A wide window has room for both, side by side.
        let mut rec = RecordingBackend::new(900, h);
        app.draw_windowed(0, 0, 900, h, &mut rec, &at)
            .expect("draw");
        let row = status_texts(&rec, status_y);
        let prompt = row.iter().find(|(t, _)| t.starts_with("Save as")).unwrap();
        let pos = row.iter().find(|(t, _)| t.starts_with("Ln ")).unwrap();
        let prompt_end =
            prompt.1 + oasis_types::backend::SdiCore::measure_text(&rec, &prompt.0, 11) as i32;
        assert!(prompt_end < pos.1, "{row:?}");
    }

    /// The unsaved-changes prompt is a panel with buttons to click.
    #[test]
    fn unsaved_prompt_answers_clicks() {
        use oasis_app_core::AppAction;
        use oasis_app_core::unsaved_prompt::UnsavedChoice;

        let vfs = oasis_vfs::MemoryVfs::new();
        let at = ActiveTheme::default();
        let mut app = TextEditorApp::open_file("/a.txt", "words");
        let (w, h) = (300, 160);
        app.layout(w, h, &at);
        app.insert_char('x');
        assert_eq!(app.on_close_requested(&vfs), AppAction::None);
        let mut rec = RecordingBackend::new(w, h);
        app.draw_windowed(0, 0, w, h, &mut rec, &at).expect("draw");
        for text in ["Save changes to a.txt?", "Save", "Discard", "Cancel"] {
            assert!(rec.has_text(text), "{text}");
        }
        let at = |choice: UnsavedChoice| {
            let (x, y, ..) = choice.button_rect(super::prompt_area(0, 0, w, h));
            (x + 2, y + 2)
        };
        let (x, y) = at(UnsavedChoice::Cancel);
        assert_eq!(app.handle_click(x, y, &vfs), AppAction::None);
        assert_eq!(app.mode(), crate::EditorMode::Normal);
        app.on_close_requested(&vfs);
        let (x, y) = at(UnsavedChoice::Discard);
        assert_eq!(app.handle_click(x, y, &vfs), AppAction::Exit);
    }

    #[test]
    fn windowed_text_uses_theme_text_color() {
        let at = dark_theme();
        let app = TextEditorApp::open_file("/a.txt", "plain words");
        let mut rec = RecordingBackend::new(400, 300);
        app.draw_windowed(0, 0, 400, 300, &mut rec, &at)
            .expect("draw");
        let text_color = rec.commands().iter().find_map(|c| match c {
            DrawCommand::DrawText { text, color, .. } if text == "plain words" => Some(*color),
            _ => None,
        });
        assert_eq!(text_color, Some(at.app.text));
    }
}
