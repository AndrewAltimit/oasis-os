//! TV Guide EPG grid rendering (direct backend draw calls).
//!
//! `draw_windowed` is the only render path: the App trait draws every app
//! into its window's content rect, so there is no SDI-object variant.

use oasis_app_core::render::draw_status_strip;
use oasis_i18n::{hint, tr};
use oasis_skin::active_theme::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::color::lerp_color;
use oasis_types::error::Result;

use crate::grid_layout::{
    ARROW_W, Area, GRID_SECS, GuideLayout, SLOT_DURATION, TvGuideColors, VISIBLE_TIME_SLOTS,
    VOLUME_LABEL_W, volume_bar_rect,
};
use crate::grid_state::TvGuideState;
use crate::schedule;

/// Narrowest programme cell (px) that still gets text.
const MIN_TEXT_CELL_W: u32 = 22;

/// Smallest font the grid shrinks to.
const MIN_GRID_FONT: u16 = 8;

/// Draws text cut to a width, in one font size.
struct Pen<'a> {
    backend: &'a mut dyn SdiBackend,
    size: u16,
    /// Height of a line of text.
    line_h: i32,
}

impl Pen<'_> {
    fn text(&mut self, text: &str, x: i32, y: i32, max_w: i32, color: Color) -> Result<()> {
        let max_w = max_w.max(0) as u32;
        self.backend
            .draw_text_ellipsis(text, x, y, self.size, color, max_w)?;
        Ok(())
    }

    /// `text` in the middle of `area`.
    fn centered(&mut self, text: &str, area: Area, color: Color) -> Result<()> {
        let w = self.backend.measure_text(text, self.size).min(area.w);
        let x = area.x + (area.w - w) as i32 / 2;
        let y = area.y + (area.h as i32 - self.line_h) / 2;
        self.text(text, x, y, w as i32, color)
    }
}

impl TvGuideState {
    /// Draw the TV guide EPG grid into the content rect `(cx, cy, cw, ch)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> Result<()> {
        // Derive theme colors fresh each draw so a skin switch while the
        // guide is open takes effect on the next frame.
        let colors = TvGuideColors::from_theme(at);
        let line_h = backend.measure_text_height(at.font_hint) as i32;
        let mut pen = Pen {
            backend,
            size: at.font_hint,
            line_h,
        };
        // Expanded video mode: fill the entire content area with video.
        if self.video_expanded {
            return self.draw_expanded(cx, cy, cw, ch, &mut pen, &colors);
        }

        let l = GuideLayout::new(cw, ch, self.channels.len());
        pen.backend.fill_rect(cx, cy, cw, ch, colors.bg)?;
        self.draw_header(cx, cy, cw, &l, &mut pen, at, &colors)?;
        // The grid's font shrinks until a time fits a half hour's width
        // and a row holds two lines.
        let slot_w = (l.x_at(SLOT_DURATION) - l.label_w as i32 - ARROW_W as i32 - 3).max(0) as u32;
        // The widest there is, in the current language.
        let widest = schedule::format_time(22 * 3600 + 30 * 60);
        while pen.size > MIN_GRID_FONT
            && (2 * u32::from(pen.size) + 4 >= l.row_h
                || pen.backend.measure_text(&widest, pen.size) > slot_w)
        {
            pen.size -= 1;
        }
        pen.line_h = pen.backend.measure_text_height(pen.size) as i32;
        self.draw_time_row(cx, cy, cw, &l, &mut pen, &colors)?;
        for row in 0..l.rows {
            let idx = self.scroll_offset + row;
            if idx < self.channels.len() {
                self.draw_channel_row(cx, cy, cw, &l, row, idx, &mut pen, &colors)?;
            }
        }
        pen.size = at.font_hint;
        self.draw_footer(cx, cy, cw, ch, &l, &mut pen, &colors)
    }

    /// Date and time, the selected channel, what is on there, and the
    /// video preview.
    #[allow(clippy::too_many_arguments)]
    fn draw_header(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        l: &GuideLayout,
        pen: &mut Pen<'_>,
        at: &ActiveTheme,
        colors: &TvGuideColors,
    ) -> Result<()> {
        pen.backend
            .fill_rect(cx, cy, cw, l.header_h, colors.header_bg)?;
        // The text stops short of the preview box on the right.
        let x = cx + 6;
        let end = cx + l.preview.x - 4;
        let date = schedule::format_date(self.local(self.current_time));
        let time = schedule::format_time(self.local(self.current_time));
        // The clock matters more than the date where both do not fit.
        let full = format!("{date}  |  {time}");
        let fits = pen.backend.measure_text(&full, pen.size) as i32 <= end - x;
        let clock = if fits { full } else { time };
        pen.text(&clock, x, cy + 3, end - x, colors.date_text)?;

        // The channel line takes what the two hint-font lines leave of the
        // header, so a skin with large chrome text cannot push the title
        // into the time row.
        let hint = i32::from(at.font_hint);
        let spare = l.header_h.saturating_sub(2 * u32::from(at.font_hint) + 8);
        let channel_font = at.content_font_small().min(spare.max(8) as u16);
        let channel = self.build_channel_info();
        let y = cy + 3 + hint + 2;
        pen.backend.draw_text_ellipsis(
            &channel,
            x,
            y,
            channel_font,
            colors.channel_label,
            (end - x).max(0) as u32,
        )?;
        if let Some(slot) = self.detail_slot() {
            let tx = x + pen.backend.measure_text(&channel, channel_font) as i32 + 8;
            let ty = y + (i32::from(channel_font) - hint) / 2;
            if end - tx > 60 {
                pen.text(
                    &self.slot_times(&slot),
                    tx,
                    ty,
                    end - tx,
                    colors.time_header,
                )?;
            }
        }
        let y = y + i32::from(channel_font) + 2;
        pen.text(&self.detail_title(), x, y, end - x, colors.playing_text)?;

        let preview = Area {
            x: cx + l.preview.x,
            y: cy + l.preview.y,
            ..l.preview
        };
        pen.backend
            .fill_rect(preview.x, preview.y, preview.w, preview.h, colors.bg)?;
        if let Some(tex) = self.preview_texture {
            let (w, h) = (preview.w.saturating_sub(2), preview.h.saturating_sub(2));
            pen.backend.blit(tex, preview.x + 1, preview.y + 1, w, h)?;
        } else if self.tuned_channel.is_some() {
            let status = self.download_status.as_deref();
            let status = status.unwrap_or(tr!("tv.loading_row"));
            pen.centered(status, preview, colors.program_text)?;
        }
        Ok(())
    }

    /// The half hours above the grid, with arrows to other times and the
    /// way back to now.
    fn draw_time_row(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        l: &GuideLayout,
        pen: &mut Pen<'_>,
        colors: &TvGuideColors,
    ) -> Result<()> {
        let y = cy + l.header_h as i32;
        pen.backend
            .fill_rect(cx, y, cw, l.time_h, colors.time_header_bg)?;
        let ty = y + 2;
        let button = l.now_button();
        if self.time_offset == 0 {
            let max_w = button.w as i32 - 4;
            pen.text(tr!("tv.time"), cx + 4, ty, max_w, colors.time_label)?;
        } else {
            pen.backend.fill_rect(
                cx + 1,
                y + 1,
                button.w.saturating_sub(2),
                l.time_h.saturating_sub(3),
                colors.selected_bg,
            )?;
            let area = Area {
                x: cx + button.x,
                y,
                h: l.time_h - 1,
                ..button
            };
            pen.centered(tr!("tv.now"), area, colors.selected_text)?;
        }

        let grid_start = self.grid_start_time();
        let later = l.later_button();
        for col in 0..VISIBLE_TIME_SLOTS as u64 {
            let x = l.x_at(col * SLOT_DURATION);
            let next = l.x_at((col + 1) * SLOT_DURATION).min(later.x);
            pen.backend
                .fill_rect(cx + x, y, 1, l.time_h, colors.grid_line)?;
            // Column labels never run into the next column, or the arrow.
            let label = schedule::format_time(self.local(grid_start + col * SLOT_DURATION));
            pen.text(&label, cx + x + 3, ty, next - x - 3, colors.time_header)?;
        }
        for (arrow, button) in [("<", l.earlier_button()), (">", later)] {
            let area = Area {
                x: cx + button.x,
                y,
                h: l.time_h - 1,
                ..button
            };
            pen.centered(arrow, area, colors.time_label)?;
        }
        let bottom = y + l.time_h as i32 - 1;
        if let Some(x) = self.now_x(l) {
            pen.backend
                .fill_rect(cx + x, bottom - 3, 2, 3, colors.live_badge)?;
        }
        pen.backend.fill_rect(cx, bottom, cw, 1, colors.grid_line)
    }

    /// One channel: its number and call sign, then its programmes.
    #[allow(clippy::too_many_arguments)]
    fn draw_channel_row(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        l: &GuideLayout,
        row: usize,
        idx: usize,
        pen: &mut Pen<'_>,
        colors: &TvGuideColors,
    ) -> Result<()> {
        let y = cy + l.grid_y() + row as i32 * l.row_h as i32;
        let row_h = l.row_h;
        let selected = idx == self.selected_channel;
        if selected {
            pen.backend
                .fill_rect(cx, y, cw, row_h, colors.selected_bg)?;
            // Top/bottom amber glow stripes on selected row.
            pen.backend.fill_rect(cx, y, cw, 2, colors.selected_glow)?;
            let bottom = y + row_h as i32 - 2;
            pen.backend
                .fill_rect(cx, bottom, cw, 2, colors.selected_glow)?;
        }

        // Two lines of text where the row has the height for them.
        let pitch = i32::from(pen.size) + 2;
        let two_lines = row_h as i32 > 2 * pitch;
        let text_h = if two_lines { 2 * pitch } else { pen.line_h };
        let ty = y + ((row_h as i32 - text_h) / 2).clamp(1, 6);

        let chan = &self.channels[idx];
        let label_color = if selected {
            colors.selected_text
        } else {
            colors.channel_label
        };
        let max_w = l.label_w as i32 - 9;
        if two_lines {
            let number = format!("CH {}", chan.number);
            pen.text(&number, cx + 6, ty, max_w, label_color)?;
            pen.text(&chan.call_sign, cx + 6, ty + pitch, max_w, label_color)?;
        } else {
            let label = format!("{} {}", chan.number, chan.call_sign);
            pen.text(&label, cx + 6, ty, max_w, label_color)?;
        }
        // The channel being watched is marked at the edge.
        if self.tuned_channel == Some(idx) {
            pen.backend
                .fill_rect(cx, y, 4, row_h - 1, colors.live_badge)?;
        }
        pen.backend
            .fill_rect(cx, y + row_h as i32 - 1, cw, 1, colors.grid_line)?;

        let grid_start = self.grid_start_time();
        let grid_end = grid_start + GRID_SECS;
        let now_x = self.now_x(l);
        let Some(Some(cached)) = self.cached_schedules.get(idx) else {
            let color = if selected {
                colors.selected_text
            } else {
                colors.dim_text
            };
            if let Some(x) = now_x {
                pen.backend
                    .fill_rect(cx + x, y, 2, row_h - 1, colors.live_badge)?;
            }
            let x = l.label_w as i32 + 6;
            return pen.text(self.row_status(idx), cx + x, ty, cw as i32 - x - 4, color);
        };

        for slot in cached.range(grid_start, grid_end) {
            let slot_end = slot.start_time + slot.episode.duration_secs as u64;
            let start = slot.start_time.max(grid_start);
            let end = slot_end.min(grid_end);
            let x = l.x_at(start - grid_start);
            let w = (l.x_at(end.saturating_sub(grid_start)) - x).max(0) as u32;
            if w <= 3 {
                continue;
            }
            let on_now = (slot.start_time..slot_end).contains(&self.current_time);
            let bg = match (selected, on_now) {
                (true, true) => colors.selected_glow,
                (true, false) => colors.selected_bg,
                (false, true) => lerp_color(colors.cell_bg, colors.grid_line, 0.35),
                (false, false) => colors.cell_bg,
            };
            let inner_h = row_h.saturating_sub(2);
            pen.backend.fill_rect(cx + x, y + 1, w - 1, inner_h, bg)?;
            // Left grid-line for the cell gives the EPG its grid look.
            pen.backend
                .fill_rect(cx + x, y + 1, 1, inner_h, colors.grid_line)?;
            // The current time crosses the row, behind the text.
            if let Some(x) = now_x.filter(|_| on_now) {
                pen.backend
                    .fill_rect(cx + x, y, 2, row_h - 1, colors.live_badge)?;
            }
            let color = if selected {
                colors.selected_text
            } else {
                colors.program_text
            };
            let picked = selected
                && self
                    .picked_time
                    .is_some_and(|t| (slot.start_time..slot_end).contains(&t));
            if picked {
                pen.backend
                    .stroke_rect(cx + x + 1, y + 2, w - 2, inner_h - 2, 1, color)?;
            }
            if w < MIN_TEXT_CELL_W {
                continue;
            }
            let max_w = w as i32 - 6;
            let title = slot.episode.title.to_uppercase();
            pen.text(&title, cx + x + 4, ty, max_w, color)?;
            let time = schedule::format_time(self.local(slot.start_time));
            if two_lines && pen.backend.measure_text(&time, pen.size) as i32 <= max_w {
                let color = if selected { color } else { colors.date_text };
                pen.text(&time, cx + x + 4, ty + pitch, max_w, color)?;
            }
        }
        Ok(())
    }

    /// Where the current time is in the grid, if it is in view.
    fn now_x(&self, l: &GuideLayout) -> Option<i32> {
        let secs = self.current_time.checked_sub(self.grid_start_time())?;
        (secs < GRID_SECS).then(|| l.x_at(secs))
    }

    /// What the buttons do, and the volume while watching.
    #[allow(clippy::too_many_arguments)]
    fn draw_footer(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        l: &GuideLayout,
        pen: &mut Pen<'_>,
        colors: &TvGuideColors,
    ) -> Result<()> {
        let y = cy + ch as i32 - l.footer_h as i32;
        pen.backend
            .fill_rect(cx, y, cw, l.footer_h, colors.footer_bg)?;
        let tuned = self.tuned_channel.is_some();
        let hint = if tuned {
            hint!("tv.hint_tuned")
        } else if self.needs_retry() {
            hint!("tv.hint_retry")
        } else {
            hint!("tv.hint_watch")
        };
        let hint = if self.total_pages() > 1 {
            format!("{}/{}  {hint}", self.current_page(), self.total_pages())
        } else {
            hint.to_string()
        };
        // The hint ends before the volume the footer shows when tuned.
        let end = if tuned {
            volume_bar_rect(cw, ch, false).x - VOLUME_LABEL_W
        } else {
            cw as i32
        };
        draw_status_strip(
            pen.backend,
            (cx + 2, y, (end - 6).max(0) as u32, l.footer_h),
            &hint,
            "",
            pen.size,
            (colors.dim_text, colors.dim_text),
        )?;
        if tuned {
            self.draw_volume(cx, cy, volume_bar_rect(cw, ch, false), pen, colors)?;
        }
        Ok(())
    }

    /// The video filling the content area, with a strip naming the channel.
    fn draw_expanded(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        pen: &mut Pen<'_>,
        colors: &TvGuideColors,
    ) -> Result<()> {
        pen.backend.fill_rect(cx, cy, cw, ch, Color::BLACK)?;
        if let Some(tex) = self.preview_texture {
            pen.backend.blit(tex, cx, cy, cw, ch)?;
        } else if self.tuned_channel.is_some() {
            let status = self.download_status.as_deref();
            let area = Area {
                x: cx,
                y: cy,
                w: cw,
                h: ch,
            };
            pen.centered(
                status.unwrap_or(tr!("tv.loading_row")),
                area,
                colors.program_text,
            )?;
        }

        let strip_h = 20u32;
        let y = cy + ch as i32 - strip_h as i32;
        pen.backend
            .fill_rect(cx, y, cw, strip_h, Color::rgba(0, 0, 0, 160))?;
        let bar = volume_bar_rect(cw, ch, true);
        let ty = y + (strip_h as i32 - pen.line_h) / 2;
        let max_w = bar.x - VOLUME_LABEL_W - 12;
        pen.text(
            &self.watching_text(),
            cx + 8,
            ty,
            max_w,
            colors.channel_label,
        )?;
        self.draw_volume(cx, cy, bar, pen, colors)
    }

    /// The volume bar: dark blue track, amber fill, cobalt border, and the
    /// level to its left.
    fn draw_volume(
        &self,
        cx: i32,
        cy: i32,
        bar: Area,
        pen: &mut Pen<'_>,
        colors: &TvGuideColors,
    ) -> Result<()> {
        let (x, y) = (cx + bar.x, cy + bar.y);
        let fill_w = bar.w * u32::from(self.volume) / 100;
        pen.backend
            .fill_rect(x, y, bar.w, bar.h, colors.time_header_bg)?;
        if fill_w > 0 {
            pen.backend
                .fill_rect(x, y, fill_w, bar.h, colors.time_label)?;
        }
        pen.backend
            .stroke_rect(x, y, bar.w, bar.h, 1, colors.grid_line)?;
        let label = self.volume_label();
        let w = pen.backend.measure_text(&label, pen.size) as i32;
        let w = w.min(VOLUME_LABEL_W - 6);
        let ty = y + (bar.h as i32 - i32::from(pen.size)) / 2;
        pen.text(&label, x - w - 5, ty, w, colors.time_label)
    }
}
