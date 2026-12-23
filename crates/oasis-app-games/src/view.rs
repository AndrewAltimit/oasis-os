//! Screen layout and drawing of the menu and every game.
//!
//! [`Layout`] is computed once per frame in `App::layout` and used by both
//! drawing and click hit-testing. A game screen is the board plus a side
//! panel (score, buttons); windows too small for both show the board while
//! playing and the panel otherwise.

use oasis_app_core::render::{draw_status_strip, fit_hint, font_size_fitting};
use oasis_i18n::{hint, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::bitmap_font::bitmap_line_height;
use oasis_types::color::contrast_ratio;
use oasis_types::error::Result;

use crate::brickfall::{BRICK_KINDS, Brick, WELL_H, WELL_W, brick_cells};
use crate::twenty48::{SIDE, SLIDE_STEPS, tile_value};
use crate::{ActiveGame, GAMES, GameState, GamesApp, PanelAction};

/// `app_themes` key for the Games app.
pub const GAMES_APP_THEME: &str = "games";

const PAD: i32 = 4;
/// Smallest window that shows board and side panel together.
const MIN_SPLIT: (i32, i32) = (220, 120);

/// Content-local rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
}

impl Rect {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x,
            y,
            w: w.max(0),
            h: h.max(0),
        }
    }

    pub(crate) fn contains(self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    fn inset(self, d: i32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2 * d, self.h - 2 * d)
    }

    fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    fn fill(self, b: &mut dyn SdiBackend, color: Color) -> Result<()> {
        b.fill_rect(self.x, self.y, self.w as u32, self.h as u32, color)
    }
}

/// Where everything of the current screen is, in content-local pixels.
#[derive(Debug, Clone, Default)]
pub(crate) struct Layout {
    /// Visible menu rows (menu screen only).
    pub(crate) menu: Vec<(usize, Rect)>,
    /// The board, or an empty rectangle when only the panel is shown.
    board: Rect,
    /// Side of a board cell.
    cell: i32,
    panel: Option<Rect>,
    pub(crate) buttons: Vec<(PanelAction, Rect)>,
    /// Key-hint strip along the bottom.
    strip: Rect,
}

fn line_h(font: u16) -> i32 {
    bitmap_line_height(font) as i32
}

impl Layout {
    pub(crate) fn compute(app: &GamesApp, cw: u32, ch: u32, at: &ActiveTheme) -> Self {
        let (cw, ch) = (cw as i32, ch as i32);
        let strip_h = if ch >= 100 {
            line_h(at.font_hint) + 6
        } else {
            0
        };
        let area = Rect::new(PAD, PAD, cw - 2 * PAD, ch - strip_h - 2 * PAD);
        let mut out = Self {
            strip: Rect::new(0, ch - strip_h, cw, strip_h),
            ..Self::default()
        };
        if app.active_game == ActiveGame::Menu {
            out.menu = menu_rows(area, app.menu_cursor, line_h(at.font_body) + 6);
            return out;
        }

        let (cols, rows) = app.board_size();
        let split = cw >= MIN_SPLIT.0 && ch >= MIN_SPLIT.1;
        let playing = app.state() == GameState::Playing;
        let panel_w = match (split, playing) {
            // Whatever a board of full height leaves.
            (true, _) => {
                (area.w - 2 * PAD - area.h / rows * cols).clamp((cw / 7).max(100), 200.max(cw / 7))
            },
            (false, true) => 0,
            (false, false) => area.w,
        };
        let board_w = area.w - if split { panel_w + 2 * PAD } else { panel_w };
        out.cell = (board_w / cols).min(area.h / rows).max(0);
        let (bw, bh) = (out.cell * cols, out.cell * rows);
        // Board and panel are centred as one group.
        let left = area.x + (board_w - bw).max(0) / 2;
        out.board = Rect::new(left, area.y + (area.h - bh) / 2, bw, bh);
        if panel_w > 0 {
            let x = if split { left + bw + 2 * PAD } else { area.x };
            let panel = Rect::new(x, area.y, panel_w, area.h);
            let actions = app.panel_actions();
            let n = actions.len() as i32;
            // Leave room for the score (and the next brick) above.
            let buttons_h = panel.h * if split { 45 } else { 70 } / 100;
            let step = (line_h(at.font_body) + 10).min(buttons_h / n);
            let top = panel.y + panel.h - n * step;
            out.buttons = (0..n)
                .map(|i| Rect::new(panel.x, top + i * step, panel.w, step - 2))
                .zip(actions)
                .map(|(rect, action)| (action, rect))
                .collect();
            out.panel = Some(panel);
        }
        out
    }

    /// The board cell at a content-local point.
    pub(crate) fn cell_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        (self.cell > 0 && self.board.contains(x, y)).then(|| {
            (
                ((x - self.board.x) / self.cell) as usize,
                ((y - self.board.y) / self.cell) as usize,
            )
        })
    }
}

/// As many menu rows as fit `area`, scrolled to keep `cursor` visible.
fn menu_rows(area: Rect, cursor: usize, min_h: i32) -> Vec<(usize, Rect)> {
    let n = GAMES.len();
    let visible = ((area.h / min_h).max(1) as usize).min(n);
    let row_h = (area.h / visible as i32).min(64);
    let first = (cursor + 1).saturating_sub(visible);
    (0..visible)
        .map(|i| {
            let y = area.y + i as i32 * row_h;
            (first + i, Rect::new(area.x, y, area.w, row_h - 2))
        })
        .collect()
}

/// Colors of the Games app: skin colors with `[app_themes.games]`
/// overrides.
#[derive(Debug, Clone, Copy)]
struct Colors {
    bg: Color,
    board: Color,
    tile: Color,
    tile_text: Color,
    text: Color,
    dim: Color,
    accent: Color,
    accent_text: Color,
    good: Color,
    bad: Color,
    /// Brick, card and mine-count colors.
    pieces: [Color; BRICK_KINDS],
}

/// `color` shifted toward `toward` until it stands out from `bg`.
fn distinct(color: Color, bg: Color, toward: Color, min_ratio: f64) -> Color {
    (0..=10)
        .map(|i| color.lerp(toward, i as f32 / 10.0))
        .find(|c| contrast_ratio(*c, bg) >= min_ratio)
        .unwrap_or(toward)
}

impl Colors {
    fn from_theme(at: &ActiveTheme) -> Self {
        let c = |key: &str, default: Color| at.app_color(GAMES_APP_THEME, key).unwrap_or(default);
        let ui = &at.ui_theme;
        let bg = c("bg", at.app.bg);
        let text = c("text", at.app.text);
        let board = c("board_bg", bg.lerp(text, 0.1));
        let ansi = |i: usize| at.ansi.colors[i];
        let orange = ansi(9).lerp(ansi(11), 0.5);
        let accent = c("accent", ui.accent);
        // Small labels sit on the accent: use the strongest contrast.
        let on_accent = [Color::WHITE, Color::BLACK]
            .into_iter()
            .max_by(|a, b| contrast_ratio(*a, accent).total_cmp(&contrast_ratio(*b, accent)))
            .unwrap_or(ui.text_on_accent);
        let mut pieces = [
            ansi(12),
            ansi(10),
            ansi(9),
            ansi(13),
            ansi(11),
            ansi(14),
            orange,
            ansi(12).lerp(ansi(13), 0.5),
            ansi(10).lerp(ansi(14), 0.5),
        ];
        for (i, piece) in pieces.iter_mut().enumerate() {
            *piece = distinct(c(&format!("piece_{}", i + 1), *piece), board, text, 3.0);
        }
        Self {
            bg,
            board,
            tile: c("tile_bg", ui.button_bg),
            tile_text: c("tile_text", ui.button_text),
            text,
            dim: c("dim_text", at.app.dim_text),
            accent,
            accent_text: c("accent_text", on_accent),
            good: distinct(c("good", ui.success), bg, text, 3.0),
            bad: distinct(c("bad", ui.error), bg, text, 3.0),
            pieces,
        }
    }
}

/// `m:ss` for a second count.
fn clock(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// A recorded best, or a dash for none.
fn best(value: u32, show: impl Fn(u32) -> String) -> String {
    if value == 0 {
        "-".to_string()
    } else {
        show(value)
    }
}

/// The title of a game.
fn game_name(game: ActiveGame) -> &'static str {
    match game {
        ActiveGame::Menu => tr!("app.games"),
        ActiveGame::Snake => tr!("games.snake"),
        ActiveGame::Memory => tr!("games.memory"),
        ActiveGame::Puzzle => tr!("games.puzzle"),
        ActiveGame::Brickfall => tr!("games.brickfall"),
        ActiveGame::Minefield => tr!("games.minefield"),
        ActiveGame::Twenty48 => "2048",
    }
}

/// One-line description shown in the menu.
fn game_blurb(game: ActiveGame) -> &'static str {
    match game {
        ActiveGame::Menu => "",
        ActiveGame::Snake => tr!("games.snake_blurb"),
        ActiveGame::Memory => tr!("games.memory_blurb"),
        ActiveGame::Puzzle => tr!("games.puzzle_blurb"),
        ActiveGame::Brickfall => tr!("games.brickfall_blurb"),
        ActiveGame::Minefield => tr!("games.minefield_blurb"),
        ActiveGame::Twenty48 => tr!("games.twenty48_blurb"),
    }
}

/// The largest font size up to `size` at which `text` is at most `w` x `h`
/// pixels (not below 8).
fn fitting(b: &dyn SdiBackend, text: &str, size: u16, w: i32, h: i32) -> u16 {
    let mut size = font_size_fitting(b, size, h.max(0) as u32);
    while size > 8 && b.measure_text(text, size) as i32 > w {
        size -= 1;
    }
    size
}

/// `text` centred in `rect`, shrunk to fit it (then cut to its width).
fn centered(b: &mut dyn SdiBackend, text: &str, rect: Rect, size: u16, color: Color) -> Result<()> {
    let size = fitting(b, text, size, rect.w, rect.h);
    let w = (b.measure_text(text, size) as i32).min(rect.w);
    // Centre the glyphs, not the line box with its leading.
    let y = rect.y + (rect.h - b.font_ascent(size) as i32) / 2;
    let x = rect.x + (rect.w - w) / 2;
    b.draw_text_ellipsis(text, x, y, size, color, rect.w as u32)?;
    Ok(())
}

/// A raised block: a filled square with a light top / left edge and a dark
/// bottom / right one.
fn block(b: &mut dyn SdiBackend, rect: Rect, color: Color) -> Result<()> {
    let r = Rect::new(rect.x, rect.y, rect.w - 1, rect.h - 1);
    r.fill(b, color)?;
    let edge = (rect.w / 9).clamp(1, 3);
    if rect.w >= 6 {
        let (light, dark) = (color.lighten(0.35), color.darken(0.35));
        Rect { h: edge, ..r }.fill(b, light)?;
        Rect { w: edge, ..r }.fill(b, light)?;
        Rect::new(r.x, r.y + r.h - edge, r.w, edge).fill(b, dark)?;
        Rect::new(r.x + r.w - edge, r.y, edge, r.h).fill(b, dark)?;
    }
    Ok(())
}

/// Selection outline just inside `rect`.
fn outline(b: &mut dyn SdiBackend, rect: Rect, color: Color) -> Result<()> {
    b.stroke_rect(rect.x, rect.y, rect.w as u32, rect.h as u32, 2, color)
}

fn mine(b: &mut dyn SdiBackend, rect: Rect, color: Color) -> Result<()> {
    let (cx, cy) = (rect.x + rect.w / 2, rect.y + rect.h / 2);
    let arm = rect.w * 2 / 5;
    Rect::new(cx - arm, cy, 2 * arm, 1).fill(b, color)?;
    Rect::new(cx, cy - arm, 1, 2 * arm).fill(b, color)?;
    b.fill_circle(cx, cy, (rect.w * 3 / 10).max(1) as u16, color)
}

fn flag(b: &mut dyn SdiBackend, rect: Rect, pole: Color, cloth: Color) -> Result<()> {
    let u = (rect.w / 8).max(1);
    let x = rect.x + rect.w * 2 / 5;
    let (top, bottom) = (rect.y + rect.h / 5, rect.y + rect.h * 4 / 5);
    b.fill_triangle(
        x,
        top,
        x + rect.w * 2 / 5,
        top + rect.h / 5,
        x,
        top + rect.h * 2 / 5,
        cloth,
    )?;
    Rect::new(x - u, top, u, bottom - top).fill(b, pole)?;
    Rect::new(x - 2 * u, bottom, 4 * u, u).fill(b, pole)
}

/// The menu pictogram of a game.
fn icon(b: &mut dyn SdiBackend, game: ActiveGame, rect: Rect, c: &Colors) -> Result<()> {
    rect.fill(b, c.board)?;
    let u = rect.w / 5;
    if u < 2 {
        return Ok(());
    }
    let left = rect.x + (rect.w - 5 * u) / 2;
    let top = rect.y + (rect.h - 5 * u) / 2;
    let at = |x: i32, y: i32| Rect::new(left + x * u, top + y * u, u, u);
    let mut cells = |cells: &[(i32, i32)], color: Color| -> Result<()> {
        cells
            .iter()
            .try_for_each(|&(x, y)| block(b, at(x, y), color))
    };
    match game {
        ActiveGame::Menu => Ok(()),
        ActiveGame::Snake => {
            cells(&[(1, 3), (1, 2), (2, 2), (3, 2), (3, 1)], c.good)?;
            cells(&[(3, 3)], c.bad)
        },
        ActiveGame::Memory => {
            cells(&[(1, 1), (3, 3)], c.pieces[0])?;
            cells(&[(3, 1), (1, 3)], c.tile)
        },
        ActiveGame::Puzzle => cells(
            &[
                (1, 1),
                (2, 1),
                (3, 1),
                (1, 2),
                (2, 2),
                (3, 2),
                (1, 3),
                (2, 3),
            ],
            c.accent,
        ),
        ActiveGame::Brickfall => {
            cells(&[(2, 0), (1, 1), (2, 1), (3, 1)], c.pieces[4])?;
            cells(&[(0, 4), (1, 4), (1, 3)], c.pieces[1])?;
            cells(&[(3, 4), (4, 4), (4, 3)], c.pieces[2])
        },
        ActiveGame::Minefield => mine(b, rect.inset(u / 2), c.bad),
        ActiveGame::Twenty48 => {
            // Tiles of three values, the big one just merged.
            for (x, y, exp) in [(0, 0, 11), (3, 0, 5), (0, 3, 5), (3, 3, 1)] {
                let size = if exp == 11 { 3 * u } else { 2 * u };
                let r = Rect::new(left + x * u, top + y * u, size, size);
                block(b, r, tile_color(exp, c))?;
            }
            Ok(())
        },
    }
}

/// Fill of a 2048 tile: from the skin's tile color over the accent (64) to
/// the success color (2048 and up).
fn tile_color(exp: u8, c: &Colors) -> Color {
    let t = f32::from(exp.clamp(1, 11) - 1) / 5.0;
    if t <= 1.0 {
        c.tile.lerp(c.accent, t)
    } else {
        c.accent.lerp(c.good, t - 1.0)
    }
}

/// Black or white, whichever reads better on `bg`.
fn ink_on(bg: Color) -> Color {
    if contrast_ratio(Color::WHITE, bg) >= contrast_ratio(Color::BLACK, bg) {
        Color::WHITE
    } else {
        Color::BLACK
    }
}

impl GamesApp {
    /// Draw the current screen into the content area.
    pub(crate) fn draw(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        b: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> Result<()> {
        let c = Colors::from_theme(at);
        b.fill_rect(cx, cy, cw, ch, c.bg)?;
        let l = &self.layout;
        if self.active_game == ActiveGame::Menu {
            for &(i, rect) in &l.menu {
                self.draw_menu_row(b, i, rect.offset(cx, cy), &c, at)?;
            }
        } else {
            let board = l.board.offset(cx, cy);
            if l.cell > 0 {
                board.fill(b, c.board)?;
                self.draw_board(b, board, l.cell, &c)?;
                self.draw_banner(b, board, &c, at)?;
            }
            if let Some(panel) = l.panel {
                self.draw_panel(b, panel.offset(cx, cy), (cx, cy), &c, at)?;
            }
        }
        let strip = l.strip.offset(cx, cy);
        if strip.h > 0 {
            let rect = (strip.x, strip.y, strip.w as u32, strip.h as u32);
            let hint = fit_hint(b, self.hint(), at.font_hint, rect.2.saturating_sub(8));
            draw_status_strip(b, rect, &hint, "", at.font_hint, (c.dim, c.dim))?;
        }
        Ok(())
    }

    /// Key help for the current screen.
    fn hint(&self) -> &'static str {
        match (self.active_game, self.state()) {
            (ActiveGame::Menu, _) => hint!("games.hint_menu"),
            (_, s) if s != GameState::Playing => hint!("games.hint_panel"),
            (ActiveGame::Snake, _) => hint!("games.hint_snake"),
            (ActiveGame::Memory, _) => hint!("games.hint_memory"),
            (ActiveGame::Puzzle, _) => hint!("games.hint_puzzle"),
            (ActiveGame::Brickfall, _) => hint!("games.hint_brickfall"),
            (ActiveGame::Minefield, _) => hint!("games.hint_minefield"),
            (ActiveGame::Twenty48, _) => hint!("games.hint_twenty48"),
        }
    }

    fn draw_menu_row(
        &self,
        b: &mut dyn SdiBackend,
        index: usize,
        rect: Rect,
        c: &Colors,
        at: &ActiveTheme,
    ) -> Result<()> {
        let game = GAMES[index];
        let (bg, name_color, dim) = if index == self.menu_cursor {
            (c.accent, c.accent_text, c.accent_text)
        } else {
            (c.board, c.text, c.dim)
        };
        rect.fill(b, bg)?;
        let side = rect.h - 4;
        icon(b, game, Rect::new(rect.x + 2, rect.y + 2, side, side), c)?;

        let x = rect.x + side + 10;
        let right = rect.x + rect.w - 8;
        let record = format!("{} {}", tr!("games.best"), self.best_text(game));
        let record_size = font_size_fitting(b, at.font_body, rect.h as u32);
        let record_w = b.measure_text(&record, record_size) as i32;
        let mut text_w = right - x;
        // The record gives way to the name in a narrow window.
        if record_w + 120 < text_w {
            let h = b.measure_text_height(record_size) as i32;
            let y = rect.y + (rect.h - h) / 2;
            b.draw_text(&record, right - record_w, y, record_size, dim)?;
            text_w -= record_w + 8;
        }
        let text_w = text_w.max(0) as u32;
        let hint_h = b.measure_text_height(at.font_hint) as i32;
        let head_h = b.measure_text_height(at.font_heading) as i32;
        if head_h + hint_h + 2 <= rect.h {
            let y = rect.y + (rect.h - head_h - hint_h) / 2;
            b.draw_text_ellipsis(game_name(game), x, y, at.font_heading, name_color, text_w)?;
            b.draw_text_ellipsis(game_blurb(game), x, y + head_h, at.font_hint, dim, text_w)?;
        } else {
            let size = font_size_fitting(b, at.font_body, rect.h as u32);
            let y = rect.y + (rect.h - b.measure_text_height(size) as i32) / 2;
            b.draw_text_ellipsis(game_name(game), x, y, size, name_color, text_w)?;
        }
        Ok(())
    }

    /// The recorded best result of a game.
    fn best_text(&self, game: ActiveGame) -> String {
        let s = &self.scores;
        let number = |n: u32| n.to_string();
        match game {
            ActiveGame::Menu => String::new(),
            ActiveGame::Snake => best(s.snake, number),
            ActiveGame::Memory => best(s.memory_moves, number),
            ActiveGame::Puzzle => best(s.puzzle_moves, number),
            ActiveGame::Brickfall => best(s.brickfall, number),
            ActiveGame::Twenty48 => best(s.twenty48, number),
            ActiveGame::Minefield => best(s.minefield_secs[self.minefield.size as usize], clock),
        }
    }

    /// `(label, value)` rows of the side panel.
    fn stats(&self) -> Vec<(&'static str, String)> {
        let mut rows = match self.active_game {
            ActiveGame::Menu => vec![],
            ActiveGame::Snake => vec![(tr!("games.score"), self.snake.score.to_string())],
            ActiveGame::Memory => vec![
                (tr!("games.moves"), self.memory.moves.to_string()),
                (
                    tr!("games.pairs"),
                    format!("{}/{}", self.memory.pairs_found, self.memory.total_pairs),
                ),
            ],
            ActiveGame::Puzzle => vec![(tr!("games.moves"), self.puzzle.moves.to_string())],
            ActiveGame::Brickfall => vec![
                (tr!("games.score"), self.brickfall.score.to_string()),
                (tr!("games.level"), self.brickfall.level().to_string()),
                (tr!("games.rows"), self.brickfall.rows.to_string()),
            ],
            ActiveGame::Twenty48 => vec![
                (tr!("games.score"), self.twenty48.score.to_string()),
                (tr!("games.top_tile"), self.twenty48.top_tile().to_string()),
                (tr!("games.moves"), self.twenty48.moves.to_string()),
            ],
            ActiveGame::Minefield => vec![
                (tr!("games.mines"), self.minefield.mines_left().to_string()),
                (tr!("games.time"), clock(self.minefield.seconds())),
            ],
        };
        // A record being set right now shows as such.
        let best = match self.active_game {
            ActiveGame::Snake if self.snake.score > self.scores.snake => {
                self.snake.score.to_string()
            },
            ActiveGame::Brickfall if self.brickfall.score > self.scores.brickfall => {
                self.brickfall.score.to_string()
            },
            game => self.best_text(game),
        };
        rows.push((tr!("games.best"), best));
        rows
    }

    /// Text and color announcing a paused or finished game.
    fn announcement(&self, c: &Colors) -> Option<(&'static str, Color)> {
        match self.state() {
            GameState::Playing => None,
            GameState::Paused => Some((tr!("games.paused"), c.accent)),
            GameState::GameOver => Some((tr!("games.game_over"), c.bad)),
            GameState::Won => Some((tr!("games.won"), c.good)),
        }
    }

    /// Score, next brick and buttons.
    fn draw_panel(
        &self,
        b: &mut dyn SdiBackend,
        panel: Rect,
        origin: (i32, i32),
        c: &Colors,
        at: &ActiveTheme,
    ) -> Result<()> {
        let buttons = &self.layout.buttons;
        let bottom = buttons
            .first()
            .map_or(panel.y + panel.h, |(_, r)| r.y + origin.1 - PAD);
        let (title, color) = self
            .announcement(c)
            .unwrap_or((game_name(self.active_game), c.text));
        let mut y = panel.y;
        let head_h = b.measure_text_height(at.font_heading) as i32;
        if y + head_h <= bottom {
            let size = fitting(b, title, at.font_heading, panel.w, head_h);
            b.draw_text_ellipsis(title, panel.x, y, size, color, panel.w as u32)?;
        }
        y += head_h + PAD;
        let row_h = b.measure_text_height(at.font_body) as i32 + 1;
        for (label, value) in self.stats() {
            if y + row_h > bottom {
                break;
            }
            let value_w = b.measure_text(&value, at.font_body) as i32;
            let label_w = (panel.w - value_w - 6).max(0) as u32;
            let size = fitting(b, label, at.font_body, label_w as i32, row_h);
            b.draw_text_ellipsis(label, panel.x, y, size, c.dim, label_w)?;
            let vx = panel.x + (panel.w - value_w).max(0);
            b.draw_text_ellipsis(&value, vx, y, at.font_body, c.text, panel.w as u32)?;
            y += row_h;
        }
        if self.active_game == ActiveGame::Brickfall {
            let free = Rect::new(panel.x, y + PAD, panel.w, bottom - y - PAD);
            self.draw_next_brick(b, free, c, at)?;
        }

        let focused = (self.state() != GameState::Playing).then_some(self.panel_focus);
        for (i, &(action, rect)) in buttons.iter().enumerate() {
            let rect = rect.offset(origin.0, origin.1);
            let on = action == PanelAction::Flag && self.minefield.flag_mode;
            let (bg, fg) = if focused == Some(i) || on {
                (c.accent, c.accent_text)
            } else {
                (c.tile, c.tile_text)
            };
            rect.fill(b, bg)?;
            if focused == Some(i) {
                // Some skins fill buttons with (nearly) the accent.
                b.stroke_rect(rect.x, rect.y, rect.w as u32, rect.h as u32, 1, fg)?;
            }
            let label = Rect::new(rect.x + 2, rect.y, rect.w - 4, rect.h);
            centered(b, self.button_label(action), label, at.font_body, fg)?;
        }
        Ok(())
    }

    /// Caption of a panel button.
    fn button_label(&self, action: PanelAction) -> &'static str {
        match action {
            PanelAction::Pause if self.state() == GameState::Paused => tr!("games.resume"),
            PanelAction::Pause if self.state() == GameState::Won => tr!("games.keep_going"),
            PanelAction::Pause => tr!("games.pause"),
            PanelAction::Restart => tr!("games.new_game"),
            PanelAction::Turn => tr!("games.turn"),
            PanelAction::Drop => tr!("games.drop"),
            PanelAction::Flag => tr!("games.flag"),
            PanelAction::Size => match self.minefield.size {
                crate::MineSize::Small => tr!("games.size_small"),
                crate::MineSize::Medium => tr!("games.size_medium"),
                crate::MineSize::Large => tr!("games.size_large"),
            },
            PanelAction::Menu => tr!("games.all_games"),
        }
    }

    /// The next brick with its caption, if there is room for it.
    fn draw_next_brick(
        &self,
        b: &mut dyn SdiBackend,
        free: Rect,
        c: &Colors,
        at: &ActiveTheme,
    ) -> Result<()> {
        let caption_h = b.measure_text_height(at.font_body) as i32;
        let cell = (free.h / 3).min(free.w / 8).min(self.layout.cell);
        if cell < 4 || free.h < caption_h {
            return Ok(());
        }
        let w = free.w as u32;
        b.draw_text_ellipsis(tr!("games.next"), free.x, free.y, at.font_body, c.dim, w)?;
        let cells = brick_cells(self.brickfall.next);
        let cols = cells.iter().map(|p| p.0).max().unwrap_or(0) + 1;
        let top = cells.iter().map(|p| p.1).min().unwrap_or(0);
        let x0 = free.x + free.w - cols * cell;
        for &(x, y) in cells {
            let rect = Rect::new(x0 + x * cell, free.y + (y - top) * cell, cell, cell);
            block(b, rect, c.pieces[self.brickfall.next])?;
        }
        Ok(())
    }

    fn draw_board(&self, b: &mut dyn SdiBackend, board: Rect, cell: i32, c: &Colors) -> Result<()> {
        let at = |x: i32, y: i32| Rect::new(board.x + x * cell, board.y + y * cell, cell, cell);
        let glyph_size = cell.clamp(8, 48) as u16;
        match self.active_game {
            ActiveGame::Menu => {},
            ActiveGame::Snake => {
                let (fx, fy) = self.snake.food;
                let food = at(fx, fy);
                let (mx, my) = (food.x + cell / 2, food.y + cell / 2);
                b.fill_circle(mx, my, (cell / 2 - 1).max(1) as u16, c.bad)?;
                for (i, &(x, y)) in self.snake.snake.iter().enumerate() {
                    let color = if i == 0 {
                        c.good
                    } else {
                        c.good.lerp(c.board, 0.3)
                    };
                    block(b, at(x, y), color)?;
                }
            },
            ActiveGame::Memory => {
                for (i, card) in self.memory.cards.iter().enumerate() {
                    let (x, y) = (i as u32 % self.memory.cols, i as u32 / self.memory.cols);
                    let rect = at(x as i32, y as i32).inset((cell / 16).max(1));
                    let color = c.pieces[(card.symbol as usize - 'A' as usize) % BRICK_KINDS];
                    if self.memory.matched[i] {
                        centered(b, &card.symbol.to_string(), rect, glyph_size / 2, c.dim)?;
                    } else if card.face_up {
                        rect.fill(b, c.bg)?;
                        centered(b, &card.symbol.to_string(), rect, glyph_size, color)?;
                    } else {
                        block(b, rect, c.tile)?;
                    }
                    if self.memory.cursor == (x, y) && self.state() == GameState::Playing {
                        outline(b, rect, c.accent)?;
                    }
                }
            },
            ActiveGame::Puzzle => {
                let side = self.puzzle.size as usize;
                for (i, &tile) in self.puzzle.tiles.iter().enumerate() {
                    if tile == 0 {
                        continue;
                    }
                    let rect = at((i % side) as i32, (i / side) as i32).inset(1);
                    // Tiles already home take the accent color.
                    let home = usize::from(tile) == i + 1;
                    let (bg, fg) = if home {
                        (c.accent, c.accent_text)
                    } else {
                        (c.tile, c.tile_text)
                    };
                    block(b, rect, bg)?;
                    centered(b, &tile.to_string(), rect, glyph_size / 2, fg)?;
                }
            },
            ActiveGame::Brickfall => self.draw_well(b, &at, c)?,
            ActiveGame::Minefield => self.draw_field(b, &at, glyph_size, c)?,
            ActiveGame::Twenty48 => self.draw_twenty48(b, &at, cell, c)?,
        }
        Ok(())
    }

    /// The 2048 board; tiles glide to their new cells after a move, then the
    /// merged and new ones show.
    fn draw_twenty48(
        &self,
        b: &mut dyn SdiBackend,
        at: &dyn Fn(i32, i32) -> Rect,
        cell: i32,
        c: &Colors,
    ) -> Result<()> {
        let game = &self.twenty48;
        let spot = |i: usize| at((i % SIDE) as i32, (i / SIDE) as i32).inset(1 + cell / 24);
        let tile = |b: &mut dyn SdiBackend, rect: Rect, exp: u8| -> Result<()> {
            let color = tile_color(exp, c);
            block(b, rect, color)?;
            let text = tile_value(exp).to_string();
            let size = (cell / 2).clamp(8, 48) as u16;
            centered(b, &text, rect.inset(1 + cell / 16), size, ink_on(color))
        };
        for i in 0..SIDE * SIDE {
            spot(i).fill(b, c.board.lerp(c.text, 0.08))?;
        }
        if game.anim_steps > 0 {
            let left = game.anim_steps as i32;
            let total = SLIDE_STEPS as i32;
            for &(from, to, exp) in &game.slides {
                let (a, z) = (spot(from), spot(to));
                let glide = |from: i32, to: i32| to + (from - to) * left / total;
                let rect = Rect {
                    x: glide(a.x, z.x),
                    y: glide(a.y, z.y),
                    ..z
                };
                tile(b, rect, exp)?;
            }
        } else {
            for (i, &exp) in game.cells.iter().enumerate().filter(|(_, e)| **e > 0) {
                tile(b, spot(i), exp)?;
            }
        }
        Ok(())
    }

    fn draw_well(
        &self,
        b: &mut dyn SdiBackend,
        at: &dyn Fn(i32, i32) -> Rect,
        c: &Colors,
    ) -> Result<()> {
        let game = &self.brickfall;
        let grid = c.board.lerp(c.text, 0.12);
        for y in 0..WELL_H {
            for x in 0..WELL_W {
                let rect = at(x as i32, y as i32);
                match game.well[y][x] {
                    _ if game.flashing.contains(&y) => rect.fill(b, c.text)?,
                    // A dot per free cell helps to line bricks up.
                    0 => Rect::new(rect.x + rect.w / 2, rect.y + rect.h / 2, 1, 1).fill(b, grid)?,
                    kind => block(b, rect, c.pieces[usize::from(kind) - 1])?,
                }
            }
        }
        let on_screen = |brick: Brick| brick.cells().filter(|c| c.1 >= 0);
        if let Some(ghost) = game.landing() {
            let color = c.pieces[ghost.kind].lerp(c.board, 0.4);
            for (x, y) in on_screen(ghost) {
                let r = at(x, y).inset(1);
                b.stroke_rect(r.x, r.y, r.w as u32, r.h as u32, 1, color)?;
            }
        }
        if let Some(brick) = game.brick {
            for (x, y) in on_screen(brick) {
                block(b, at(x, y), c.pieces[brick.kind])?;
            }
        }
        Ok(())
    }

    fn draw_field(
        &self,
        b: &mut dyn SdiBackend,
        at: &dyn Fn(i32, i32) -> Rect,
        glyph_size: u16,
        c: &Colors,
    ) -> Result<()> {
        // Counts 1-8, most common first in the most different colors.
        const COUNT_COLORS: [usize; 8] = [0, 1, 2, 3, 6, 5, 7, 4];
        let game = &self.minefield;
        let hidden = game.state == GameState::Paused;
        let over = game.state == GameState::GameOver;
        for (i, cell) in game.cells.iter().enumerate() {
            let rect = at((i % game.cols) as i32, (i / game.cols) as i32);
            if hidden {
                block(b, rect, c.tile)?;
                continue;
            }
            if cell.open {
                let inner = Rect::new(rect.x, rect.y, rect.w - 1, rect.h - 1);
                inner.fill(b, if game.hit == Some(i) { c.bad } else { c.bg })?;
                if cell.mine {
                    mine(b, rect, c.bg)?;
                } else if cell.near > 0 {
                    let color = c.pieces[COUNT_COLORS[usize::from(cell.near) - 1]];
                    let color = distinct(color, c.bg, c.text, 4.5);
                    centered(b, &cell.near.to_string(), rect, glyph_size, color)?;
                }
            } else {
                block(b, rect, c.tile)?;
                if cell.flag {
                    flag(b, rect, c.tile_text, c.bad)?;
                    // A flag on a safe cell is crossed out at the end.
                    if over && !cell.mine {
                        let r = rect.inset(2);
                        b.draw_line(r.x, r.y, r.x + r.w - 1, r.y + r.h - 1, 1, c.tile_text)?;
                    }
                } else if over && cell.mine {
                    mine(b, rect, c.tile_text)?;
                }
            }
        }
        if game.state == GameState::Playing {
            outline(b, at(game.cursor.0 as i32, game.cursor.1 as i32), c.accent)?;
        }
        Ok(())
    }

    /// "Paused" / "Game over" across the board of the action games. The
    /// puzzles keep their final board readable; the panel names the result.
    fn draw_banner(
        &self,
        b: &mut dyn SdiBackend,
        board: Rect,
        c: &Colors,
        at: &ActiveTheme,
    ) -> Result<()> {
        if self.active_game == ActiveGame::Snake
            && self.snake().waiting
            && self.state() == GameState::Playing
        {
            // The snake lies across the middle: in the half without the food.
            let h = (line_h(at.font_hint) + 6).min(board.h / 3);
            let above = self.snake().food.1 > self.snake().snake[0].1;
            let y = if above {
                board.h / 6
            } else {
                board.h * 5 / 6 - h
            };
            let band = Rect::new(board.x, board.y + y, board.w, h);
            return centered(b, tr!("games.steer_to_start"), band, at.font_hint, c.text);
        }
        let action = matches!(self.active_game, ActiveGame::Snake | ActiveGame::Brickfall);
        let Some((text, color)) = self.announcement(c) else {
            return Ok(());
        };
        if !action && self.state() != GameState::Paused {
            return Ok(());
        }
        let h = (line_h(at.font_heading) + 12).min(board.h);
        let band = Rect::new(board.x, board.y + (board.h - h) / 2, board.w, h);
        band.fill(b, c.bg)?;
        Rect { h: 1, ..band }.fill(b, color)?;
        Rect::new(band.x, band.y + band.h - 1, band.w, 1).fill(b, color)?;
        centered(b, text, band.inset(2), at.font_heading, color)
    }
}
