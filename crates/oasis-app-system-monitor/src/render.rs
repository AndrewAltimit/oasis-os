//! Windowed rendering for the System Monitor: a card with a history graph
//! for CPU, memory and frame time, and one with the other readings.
//!
//! Colors come from the active theme via [`SysmonColors`]. A metric without
//! history draws a [`ProgressBar`], an unavailable one an empty track with
//! an explicit "N/A" label.

use oasis_skin::ActiveTheme;
use oasis_types::backend::{BatchRect, Color, SdiBackend};
use oasis_types::bitmap_font::bitmap_line_height;
use oasis_types::color::{legible, lerp_color, over};
use oasis_ui::progress_bar::ProgressBar;
use oasis_ui::{DrawContext, Widget};

use crate::SystemMonitorApp;
use crate::status::{FRAME_BUDGET_MS, HISTORY_LEN, Level, Scale};

/// Padding around and inside the cards.
const PAD: i32 = 6;
/// Space below a card.
const GAP: i32 = 4;
/// Height of the bar of a metric without history.
const BAR_H: u32 = 8;
/// Shortest and tallest graph.
const MIN_GRAPH_H: i32 = 14;
const MAX_GRAPH_H: i32 = 90;
/// Card width from which the readings use two columns.
const TWO_COLUMNS_W: u32 = 300;

/// System Monitor color roles, derived from the active theme. Skins can
/// override any slot via `[app_themes.system_monitor]` in theme.toml.
#[derive(Debug, Clone)]
pub struct SysmonColors {
    /// Content background.
    pub bg: Color,
    /// Info card background / border.
    pub card_bg: Color,
    pub card_border: Color,
    /// The card as seen (`card_bg` blended over `bg`).
    pub card: Color,
    /// Labels (info-row keys, gauge names).
    pub label: Color,
    /// Values.
    pub text: Color,
    /// Secondary text (N/A values).
    pub dim_text: Color,
    /// Status line below the cards.
    pub footer: Color,
    /// Graph line.
    pub line: Color,
    /// Status dot of a running service.
    pub on: Color,
    /// Status dot of a stopped one.
    pub off: Color,
    /// Empty track of an unavailable gauge.
    pub na_track: Color,
    /// Value text for warning / critical readings.
    pub warning: Color,
    pub critical: Color,
}

impl SysmonColors {
    /// Build colors from the active theme, honouring per-app overrides.
    pub fn from_theme(at: &ActiveTheme) -> Self {
        let c = |key: &str, default: Color| at.app_color("system_monitor", key).unwrap_or(default);
        let ui = &at.ui_theme;
        let bg = c("bg", at.app.bg);
        let card_bg = c("card_bg", ui.surface);
        let card = over(card_bg, bg);
        // A skin's text colors are paired with its own surfaces, which need
        // not include this card: keep each readable.
        let on_card = |key: &str, default: Color, min: f64| legible(c(key, default), card, min);
        let dim = c("dim_text", at.app.dim_text);
        Self {
            bg,
            card_bg,
            card,
            card_border: c("card_border", ui.border_subtle),
            label: on_card("label", ui.text_secondary, 3.5),
            text: on_card("text", ui.text_primary, 4.5),
            dim_text: legible(dim, card, 3.0),
            footer: legible(dim, bg, 3.0),
            line: on_card("line", ui.accent, 2.0),
            on: on_card("on", ui.success, 2.0),
            off: c("off", lerp_color(card, legible(dim, card, 3.0), 0.6)),
            na_track: c("na_track", ui.border_subtle),
            warning: on_card("warning", ui.warning, 3.0),
            critical: on_card("critical", ui.error, 3.0),
        }
    }

    pub(crate) fn value_color(&self, level: Level) -> Color {
        match level {
            Level::Normal => self.text,
            Level::Warning => self.warning,
            Level::Critical => self.critical,
            Level::Unavailable => self.dim_text,
        }
    }
}

/// Draw `samples` (newest at the right edge) as a filled line graph.
fn draw_graph(
    (x, y, w, h): (i32, i32, u32, u32),
    samples: &[f32],
    scale: Scale,
    line: Color,
    fill: Color,
    guide: Color,
    backend: &mut dyn SdiBackend,
) -> oasis_types::error::Result<()> {
    let top = scale.top(samples);
    let base = y + h as i32;
    let y_of = |v: f32| {
        let up = (v / top).clamp(0.0, 1.0) * (h.saturating_sub(1)) as f32;
        base - 1 - up.round() as i32
    };
    let mut rects = Vec::with_capacity(2 * w as usize + 1);
    // Sample position `t` of pixel column `px` (the newest is `len - 1`).
    let per_px = (HISTORY_LEN - 1) as f32 / w.max(2).saturating_sub(1) as f32;
    let newest = samples.len() as f32 - 1.0;
    let mut prev: Option<i32> = None;
    for px in 0..w as i32 {
        let t = newest - (w as i32 - 1 - px) as f32 * per_px;
        if t < 0.0 {
            continue;
        }
        let i = t as usize;
        let a = samples[i.min(samples.len() - 1)];
        let b = samples[(i + 1).min(samples.len() - 1)];
        let at = y_of(a + (b - a) * t.fract());
        let from = prev.map_or(at, |p| p.min(at));
        let to = prev.map_or(at, |p| p.max(at));
        prev = Some(at);
        let column = |y: i32, h: i32, color| BatchRect {
            x: x + px,
            y,
            w: 1,
            h: h.max(0) as u32,
            color,
        };
        rects.push(column(at + 1, base - at - 1, fill));
        rects.push(column(from, to - from + 1, line));
    }
    // Half of the scale, or the 60 Hz budget once a frame exceeded it.
    let mark = match scale {
        Scale::Millis if top > FRAME_BUDGET_MS => FRAME_BUDGET_MS,
        _ => top / 2.0,
    };
    backend.fill_rect(x, y_of(mark), w, 1, guide)?;
    backend.submit_rect_batch(&rects)
}

impl SystemMonitorApp {
    /// Draw the whole System Monitor UI into the content rect: a card per
    /// graph, then the other readings, then the status line. A window too
    /// short for everything drops the readings first.
    pub(crate) fn draw_monitor(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = SysmonColors::from_theme(at);
        let font = at.font_hint;
        let line_h = bitmap_line_height(font) as i32 + 3;
        backend.fill_rect(cx, cy, cw, ch, colors.bg)?;
        let w = cw.saturating_sub(2 * PAD as u32);
        let x = cx + PAD;
        let mut y = cy + PAD;

        let mut info: Vec<(String, String, Level)> =
            [self.status.battery_gauge(), self.status.uptime_gauge()]
                .into_iter()
                .map(|g| (g.label, g.text, g.level))
                .collect();
        info.extend(
            self.info_rows()
                .into_iter()
                .map(|(label, value)| (label.to_string(), value, Level::Normal)),
        );
        let cols = if w >= TWO_COLUMNS_W { 2 } else { 1 };
        let info_h = info.len().div_ceil(cols) as i32 * line_h + PAD;

        let graphs = self.status.graphs();
        let n = graphs.len() as i32;
        let footer_y = cy + ch as i32 - line_h - 1;
        let min_card = line_h + PAD + MIN_GRAPH_H;
        let room = footer_y - y;
        let show_info = room - info_h - GAP >= n * (min_card + GAP);
        let for_graphs = room - if show_info { info_h + GAP } else { 0 };
        let card_h = (for_graphs / n - GAP).clamp(min_card, line_h + PAD + MAX_GRAPH_H);
        for (gauge, samples, scale) in &graphs {
            let level = colors.value_color(gauge.level);
            draw_card(backend, at, &colors, (x, y, w, card_h as u32))?;
            let ty = y + 3;
            let label_w = backend.measure_text(&gauge.label, font) as i32;
            backend.draw_text(&gauge.label, x + PAD, ty, font, colors.label)?;
            let value_x = (x + w as i32 - PAD - backend.measure_text(&gauge.text, font) as i32)
                .max(x + PAD + label_w + 6);
            let value_w = (x + w as i32 - PAD - value_x).max(0) as u32;
            backend.draw_text_ellipsis(&gauge.text, value_x, ty, font, level, value_w)?;
            let inner_w = w.saturating_sub(2 * PAD as u32);
            let graph = (
                x + PAD,
                y + line_h + 2,
                inner_w,
                (card_h - line_h - PAD).max(1) as u32,
            );
            match gauge.fraction {
                Some(_) if samples.len() > 1 => {
                    let line = match gauge.level {
                        Level::Normal => colors.line,
                        _ => level,
                    };
                    let fill = lerp_color(colors.card, line, 0.3);
                    let guide = colors.card_border;
                    draw_graph(graph, samples, *scale, line, fill, guide, backend)?;
                },
                // No past yet, or a host that publishes none: a bar.
                Some(f) => {
                    let mut ctx = DrawContext::new(backend, &at.ui_theme);
                    ProgressBar::new(f).draw(&mut ctx, graph.0, graph.1, inner_w, BAR_H)?;
                },
                None => {
                    let radius = BAR_H as u16 / 2;
                    let (gx, gy, ..) = graph;
                    backend.fill_rounded_rect(gx, gy, inner_w, BAR_H, radius, colors.na_track)?;
                },
            }
            y += card_h + GAP;
        }

        if show_info {
            draw_card(backend, at, &colors, (x, y, w, info_h as u32))?;
            // The left column holds the long values (platform, battery).
            let left_w = (w as i32 - PAD) * if cols == 2 { 3 } else { 5 } / 5;
            for col in 0..cols {
                let col_x = x + PAD + if col == 0 { 0 } else { left_w };
                let col_w = if col == 0 {
                    left_w
                } else {
                    w as i32 - PAD - left_w
                };
                let entries = info.iter().skip(col).step_by(cols);
                // Values line up after the widest label, at most halfway in.
                let label_w = entries
                    .clone()
                    .map(|(label, ..)| backend.measure_text(label, font) as i32 + 8)
                    .max()
                    .unwrap_or(0)
                    .min(col_w / 2);
                let max_label = (label_w - 4).max(0) as u32;
                let max_value = (col_w - PAD - label_w).max(0) as u32;
                for (row, (label, value, level)) in entries.enumerate() {
                    let ly = y + 4 + row as i32 * line_h;
                    backend.draw_text_ellipsis(label, col_x, ly, font, colors.label, max_label)?;
                    let value_x = col_x + label_w;
                    let color = colors.value_color(*level);
                    backend.draw_text_ellipsis(value, value_x, ly, font, color, max_value)?;
                }
            }
            y += info_h + GAP;
        }

        let footer_y = footer_y.max(y);
        backend
            .draw_text_ellipsis(self.footer(), x, footer_y, font, colors.footer, w)
            .map(|_| ())
    }
}

/// Fill and outline one card.
fn draw_card(
    backend: &mut dyn SdiBackend,
    at: &ActiveTheme,
    colors: &SysmonColors,
    (x, y, w, h): (i32, i32, u32, u32),
) -> oasis_types::error::Result<()> {
    let radius = at.ui_theme.border_radius_md;
    backend.fill_rounded_rect(x, y, w, h, radius, colors.card_bg)?;
    backend.stroke_rounded_rect(x, y, w, h, radius, 1, colors.card_border)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_types::color::contrast_ratio;

    /// The xp skin drew white values on its cream window.
    #[test]
    fn text_is_readable_on_every_builtin_skin() {
        for name in oasis_skin::builtin::builtin_names() {
            let skin = oasis_skin::resolve_skin(name).expect("builtin");
            let c = SysmonColors::from_theme(&ActiveTheme::from_skin(&skin.theme));
            for (what, fg, bg) in [
                ("text", c.text, c.card),
                ("label", c.label, c.card),
                ("warning", c.warning, c.card),
                ("critical", c.critical, c.card),
                ("dim", c.dim_text, c.card),
                ("footer", c.footer, c.bg),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 3.0, "{name}: {what} has contrast {ratio:.1}");
            }
        }
    }
}
