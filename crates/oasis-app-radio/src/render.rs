//! Windowed rendering for the Internet Radio: now-playing panel (state
//! badge, station, track, volume bar, Vol-/Vol+/Stop buttons), station
//! list and key-hint footer.
//!
//! All geometry comes from [`RadioLayout`] so drawing and hit-testing
//! agree; all colors come from the active theme via [`RadioColors`].

use oasis_app_core::render::ellipsize;
use oasis_i18n::{hint, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::color::{legible, lerp_color, over};
use oasis_ui::button::{Button as UiButton, ButtonStyle};
use oasis_ui::{DrawContext, Widget};

use crate::layout::{LIST_HEADER_H, PanelButton, ROW_H, RadioLayout, STAR_W};
use crate::{PlayState, RadioApp};

/// Radio color roles, derived from the active theme. Skins can override
/// any slot via `[app_themes.radio]` in theme.toml.
#[derive(Debug, Clone)]
pub struct RadioColors {
    /// Content background.
    pub bg: Color,
    /// Now-playing panel background / border.
    pub panel_bg: Color,
    pub panel_border: Color,
    /// Primary / secondary text on the now-playing panel (station, track).
    pub text: Color,
    pub dim_text: Color,
    /// Primary / secondary text on the window (list rows, genre, hints).
    pub list_text: Color,
    pub list_dim: Color,
    /// State badge fills.
    pub playing: Color,
    pub loading: Color,
    pub stopped: Color,
    pub error: Color,
    /// Text drawn on a state badge.
    pub badge_text: Color,
    /// List header strip background / text.
    pub header_bg: Color,
    pub header_text: Color,
    /// Selected station row background / text.
    pub selected_bg: Color,
    pub selected_text: Color,
    /// Favorite star.
    pub favorite: Color,
}

impl RadioColors {
    /// Build colors from the active theme, honouring per-app overrides.
    pub fn from_theme(at: &ActiveTheme) -> Self {
        let c = |key: &str, default: Color| at.app_color("radio", key).unwrap_or(default);
        let ui = &at.ui_theme;
        let bg = c("bg", at.app.bg);
        let panel_bg = c("panel_bg", ui.surface);
        let header_bg = c("header_bg", at.app.title_bar_bg);
        let selected_bg = c("selected_bg", at.app.selected_bg);
        // The skin's text colors are paired with its panels; the station
        // list sits on the window background, which may be the opposite.
        let text = c("text", ui.text_primary);
        let dim = c("dim_text", ui.text_secondary);
        Self {
            bg,
            panel_bg,
            panel_border: c("panel_border", ui.border_subtle),
            text: legible(text, over(panel_bg, bg), 4.5),
            dim_text: legible(dim, over(panel_bg, bg), 3.0),
            list_text: legible(text, bg, 4.5),
            list_dim: legible(dim, bg, 3.0),
            playing: c("playing", ui.success),
            loading: c("loading", ui.warning),
            stopped: c("stopped", ui.button_bg_disabled),
            error: c("error", ui.error),
            badge_text: c("badge_text", ui.text_on_accent),
            header_bg,
            header_text: legible(
                c("header_text", at.app.title_bar_text),
                over(header_bg, bg),
                3.0,
            ),
            selected_bg,
            selected_text: legible(
                c("selected_text", at.app.selected_text),
                over(selected_bg, bg),
                4.5,
            ),
            favorite: c("favorite", ui.warning),
        }
    }

    fn badge(&self, state: PlayState) -> Color {
        match state {
            PlayState::Playing => self.playing,
            PlayState::Loading => self.loading,
            PlayState::Stopped => self.stopped,
            PlayState::Error => self.error,
        }
    }
}

impl RadioApp {
    /// Draw the whole radio UI into the content rect.
    pub(crate) fn draw_radio(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        let colors = RadioColors::from_theme(at);
        let l = RadioLayout::compute(cx, cy, cw, ch);
        backend.fill_rect(cx, cy, cw, ch, colors.bg)?;
        self.draw_panel(&l, backend, at, &colors)?;
        self.draw_list(&l, backend, at, &colors)?;
        let f = l.footer;
        // The strip pads 4 px; the footer already starts at the inset.
        oasis_app_core::render::draw_status_strip(
            backend,
            (f.x - 4, f.y, f.w + 8, f.h),
            if self.registry_error.is_some() {
                tr!("radio.bad_stations")
            } else {
                hint!("radio.hint")
            },
            "",
            at.font_hint,
            (colors.list_dim, colors.list_dim),
        )
    }

    fn draw_panel(
        &self,
        l: &RadioLayout,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
        colors: &RadioColors,
    ) -> oasis_types::error::Result<()> {
        let p = l.panel;
        let radius = at.ui_theme.border_radius_md;
        let font = at.font_hint;
        backend.fill_rounded_rect(p.x, p.y, p.w, p.h, radius, colors.panel_bg)?;
        backend.stroke_rounded_rect(p.x, p.y, p.w, p.h, radius, 1, colors.panel_border)?;

        let panel = over(colors.panel_bg, colors.bg);

        // State badge + station name.
        let state = self.status.state;
        let label = state.label();
        let badge_w = backend.measure_text(label, font) + 8;
        backend.fill_rounded_rect(p.x + 6, p.y + 5, badge_w, 12, 3, colors.badge(state))?;
        let badge_text = legible(colors.badge_text, over(colors.badge(state), panel), 3.0);
        backend.draw_text(label, p.x + 10, p.y + 7, font, badge_text)?;
        let name_x = p.x + 12 + badge_w as i32;
        let name_w = (p.x + p.w as i32 - 6 - name_x).max(0) as u32;
        let station = self
            .status
            .station
            .as_deref()
            .unwrap_or(tr!("radio.no_station"));
        let station = ellipsize(backend, station, at.font_body, name_w);
        backend.draw_text(&station, name_x, p.y + 6, at.font_body, colors.text)?;

        // Track / error line.
        let (line, color) = match (&self.status.error, &self.status.now_playing) {
            (Some(err), _) if state == PlayState::Error => {
                (err.as_str(), legible(colors.error, panel, 3.0))
            },
            (_, Some(np)) => (np.as_str(), colors.dim_text),
            _ if state == PlayState::Stopped => (hint!("radio.select_station"), colors.dim_text),
            _ => match self.status.state_text.as_str() {
                "connecting" => (tr!("radio.connecting"), colors.dim_text),
                "buffering" => (tr!("radio.buffering"), colors.dim_text),
                other => (other, colors.dim_text),
            },
        };
        let line = ellipsize(backend, line, font, p.w.saturating_sub(12));
        backend.draw_text(&line, p.x + 6, p.y + 22, font, color)?;

        // Volume bar + buttons.
        let bar = l.volume_bar;
        let volume = self.volume();
        let vol_text = tr!("radio.volume", pct = volume);
        let label_w = (bar.x - p.x - 10).max(0) as u32;
        let label_y = bar.y + (bar.h as i32 - backend.measure_text_height(font) as i32) / 2;
        backend.draw_text_ellipsis(&vol_text, p.x + 6, label_y, font, colors.text, label_w)?;
        let fill = legible(at.ui_theme.accent, panel, 3.0);
        backend.fill_rect(bar.x, bar.y, bar.w, bar.h, lerp_color(panel, fill, 0.3))?;
        backend.fill_rect(bar.x, bar.y, bar.w * u32::from(volume) / 100, bar.h, fill)?;
        let mut ctx = DrawContext::new(backend, &at.ui_theme);
        for (i, kind) in PanelButton::ALL.iter().enumerate() {
            let r = l.buttons[i];
            let mut button = UiButton::new(kind.label());
            button.style = if *kind == PanelButton::Stop {
                ButtonStyle::Primary
            } else {
                ButtonStyle::Secondary
            };
            button.draw(&mut ctx, r.x, r.y, r.w, r.h)?;
        }
        Ok(())
    }

    fn draw_list(
        &self,
        l: &RadioLayout,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
        colors: &RadioColors,
    ) -> oasis_types::error::Result<()> {
        let font = at.font_hint;
        let h = l.list_header;
        backend.fill_rect(h.x, h.y, h.w, LIST_HEADER_H, colors.header_bg)?;
        let title = tr!("radio.stations", n = self.stations.len());
        backend.draw_text(&title, h.x + 4, h.y + 2, font, colors.header_text)?;

        let info_w = (l.list.w / 4).max(30);
        let genre_w = (l.list.w / 5).max(30);
        // Star, then the mark of the station that is on.
        let mark_w = (STAR_W + 12) as i32;
        let name_w = l
            .list
            .w
            .saturating_sub(info_w + genre_w + 10 + mark_w as u32);
        let text_h = backend.measure_text_height(font) as i32;
        for (row, idx) in (self.list_scroll..self.stations.len())
            .take(l.visible_rows())
            .enumerate()
        {
            let s = &self.stations[idx];
            let r = l.row_rect(row);
            let (text_color, dim_color) = if idx == self.selected {
                backend.fill_rect(r.x, r.y, r.w, ROW_H, colors.selected_bg)?;
                let dim = legible(colors.dim_text, over(colors.selected_bg, colors.bg), 3.0);
                (colors.selected_text, dim)
            } else {
                (colors.list_text, colors.list_dim)
            };
            let ty = r.y + (ROW_H as i32 - text_h) / 2;
            let row_bg = if idx == self.selected {
                over(colors.selected_bg, colors.bg)
            } else {
                colors.bg
            };
            let star = if s.favorite {
                legible(colors.favorite, row_bg, 2.0)
            } else {
                lerp_color(row_bg, dim_color, 0.35)
            };
            draw_star(backend, r.x + 5, r.y + 4, star)?;
            if self.status.is_active() && self.status.station.as_ref() == Some(&s.name) {
                let (mx, my) = (r.x + STAR_W as i32 - 1, r.y + ROW_H as i32 / 2);
                backend.fill_triangle(mx, my - 4, mx + 7, my, mx, my + 4, text_color)?;
            }
            let name = ellipsize(backend, &s.name, font, name_w);
            backend.draw_text(&name, r.x + mark_w, ty, font, text_color)?;
            let genre_x = r.x + 4 + mark_w + name_w as i32;
            let genre = ellipsize(backend, &s.genre, font, genre_w);
            backend.draw_text(&genre, genre_x, ty, font, dim_color)?;
            let info = ellipsize(backend, &s.info, font, info_w);
            let info_x = r.x + r.w as i32 - 4 - backend.measure_text(&info, font) as i32;
            backend.draw_text(&info, info_x, ty, font, dim_color)?;
        }
        Ok(())
    }
}

/// A 9 px star with its top left corner at `(x, y)`.
fn draw_star(
    backend: &mut dyn SdiBackend,
    x: i32,
    y: i32,
    color: Color,
) -> oasis_types::error::Result<()> {
    const PARTS: [(i32, i32, u32, u32); 9] = [
        (4, 0, 1, 2),
        (3, 2, 3, 1),
        (0, 3, 9, 1),
        (1, 4, 7, 1),
        (2, 5, 5, 2),
        (1, 7, 2, 1),
        (6, 7, 2, 1),
        (1, 8, 1, 1),
        (7, 8, 1, 1),
    ];
    for (dx, dy, w, h) in PARTS {
        backend.fill_rect(x + dx, y + dy, w, h, color)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_types::color::contrast_ratio;

    /// xp drew the station list white on cream.
    #[test]
    fn text_is_readable_on_every_builtin_skin() {
        for name in oasis_skin::builtin::builtin_names() {
            let skin = oasis_skin::resolve_skin(name).expect("builtin");
            let c = RadioColors::from_theme(&ActiveTheme::from_skin(&skin.theme));
            for (what, fg, bg) in [
                ("station", c.text, c.panel_bg),
                ("track", c.dim_text, c.panel_bg),
                ("list", c.list_text, c.bg),
                ("genre", c.list_dim, c.bg),
                ("header", c.header_text, c.header_bg),
                ("selection", c.selected_text, c.selected_bg),
            ] {
                let ratio = contrast_ratio(fg, over(bg, c.bg));
                assert!(ratio >= 3.0, "{name}: {what} has contrast {ratio:.1}");
            }
        }
    }
}
