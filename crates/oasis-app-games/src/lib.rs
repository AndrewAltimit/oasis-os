//! Games collection app: Snake, Memory Match, Sliding Puzzle, Brickfall
//! (falling blocks), Minefield (mine clearing) and 2048.
//!
//! The games are picked from a menu that shows each one's best result. All
//! of them play with the D-pad and Confirm, the keyboard or the mouse, and
//! draw their boards with fills in the skin's colors (`view`); `lines()`
//! mirrors the screen as plain text for tests and automation.
//!
//! Real-time games (Snake, Brickfall, Memory Match's reveal timer,
//! Minefield's clock) run on a fixed 60 Hz simulation clock driven by
//! [`App::tick`], so their speed is independent of the host's frame rate.
//! Boards come from a deterministic LCG PRNG. Best results persist to
//! [`HIGH_SCORES_PATH`].

mod brickfall;
mod common;
mod memory;
mod minefield;
mod prng;
mod puzzle;
mod scores;
mod snake;
mod twenty48;
mod view;

pub use brickfall::Brickfall;
pub use common::{Direction, GameState};
pub use memory::{Card, MemoryGame};
pub use minefield::{MineSize, Minefield};
pub use puzzle::SlidingPuzzle;
pub use scores::HighScores;
pub use snake::SnakeGame;
pub use twenty48::Twenty48;
pub use view::GAMES_APP_THEME;

use oasis_app_core::vfs_util::write_creating_dirs;
use oasis_app_core::{App, AppAction};
use oasis_platform::TimeService;
use oasis_skin::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::input::{Button, Key, Modifiers};
use oasis_vfs::Vfs;

// ---------------------------------------------------------------
// GamesApp (wrapper implementing App trait)
// ---------------------------------------------------------------

/// Which game (or menu) is currently active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveGame {
    /// Game selection menu.
    Menu,
    /// Snake game.
    Snake,
    /// Memory match game.
    Memory,
    /// Sliding puzzle game.
    Puzzle,
    /// Falling-block puzzle.
    Brickfall,
    /// Mine-clearing puzzle.
    Minefield,
    /// 2048.
    Twenty48,
}

/// The games in menu order.
const GAMES: [ActiveGame; 6] = [
    ActiveGame::Snake,
    ActiveGame::Memory,
    ActiveGame::Puzzle,
    ActiveGame::Brickfall,
    ActiveGame::Minefield,
    ActiveGame::Twenty48,
];

/// Button of the side panel next to a board. The mouse can always click
/// them; the D-pad reaches them while the game is paused or over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelAction {
    /// Pause or resume; play on after winning 2048.
    Pause,
    /// Start a new game.
    Restart,
    /// Turn the falling brick.
    Turn,
    /// Drop the falling brick.
    Drop,
    /// Toggle whether clicks plant flags.
    Flag,
    /// Next field size (starts a new game).
    Size,
    /// Back to the game selection.
    Menu,
}

/// Games collection app; see the crate docs.
#[derive(Debug)]
pub struct GamesApp {
    path: String,
    /// The screen as text ([`App::lines`]). Everything a tick can change on
    /// screen shows up here, so comparing it decides about redraws.
    lines: Vec<String>,
    active_game: ActiveGame,
    menu_cursor: usize,
    snake: SnakeGame,
    memory: MemoryGame,
    puzzle: SlidingPuzzle,
    brickfall: Brickfall,
    minefield: Minefield,
    twenty48: Twenty48,
    /// Where the button went down on the board of a game steered by
    /// swiping (Snake, 2048).
    swipe_from: Option<(i32, i32)>,
    /// Shuffle PRNG state: seeds every board reset.
    rng: u64,
    /// Unsimulated wall time, in thirds of a millisecond (one 60 Hz
    /// simulation step = [`SIM_STEP_UNITS`]).
    sim_accum: u32,
    /// Selected panel button while the game is not running.
    panel_focus: usize,
    /// Game state after the last input or tick.
    last_state: GameState,
    /// Time left (ms) in which Confirm is ignored after a game over: a
    /// press meant for the game must not start the next one unseen.
    confirm_guard_ms: u32,
    /// Geometry of the last laid out frame.
    layout: view::Layout,
    /// Best results so far.
    scores: HighScores,
    /// Whether the high-score file has been read (lazily, on the first
    /// hook that sees the VFS).
    scores_loaded: bool,
    /// Best results as last read from / written to disk.
    persisted_scores: HighScores,
}

/// VFS path of the persisted high-score table.
pub const HIGH_SCORES_PATH: &str = "/home/user/.games.toml";

/// Wall time per simulation step, in thirds of a millisecond: 50/3 ms is
/// exactly one 60 Hz frame, the rate the per-step game logic (Snake's
/// `speed`, Memory's reveal timer) was tuned for.
const SIM_STEP_UNITS: u32 = 50;

/// Longest wall-time gap simulated in one [`App::tick`] (ms). A host
/// stall (window drag, debugger, suspended tab) must not replay seconds
/// of game time at once and run the snake into a wall unseen.
const MAX_TICK_MS: u32 = 250;

/// Pointer travel (px) that makes a drag on the board a swipe.
const SWIPE_PX: i32 = 14;

/// How long Confirm is ignored after a game over (ms).
const CONFIRM_GUARD_MS: u32 = 600;

/// Seed of [`GamesApp::new`]: the same boards every run, for tests and
/// headless captures.
pub const DEFAULT_SEED: u64 = 42;

/// A shuffle seed from the platform clock: the wall-clock time when the
/// platform has one (a frozen clock, e.g. `OASIS_FIXED_TIME`, therefore
/// gives reproducible boards), else the uptime, else [`DEFAULT_SEED`].
pub fn clock_seed(clock: &dyn TimeService) -> u64 {
    let raw = match clock.now() {
        Ok(t) => {
            let date = (u64::from(t.year) * 12 + u64::from(t.month)) * 31 + u64::from(t.day);
            ((date * 24 + u64::from(t.hour)) * 60 + u64::from(t.minute)) * 60 + u64::from(t.second)
        },
        Err(_) => match clock.uptime_secs() {
            Ok(secs) => secs,
            Err(_) => return DEFAULT_SEED,
        },
    };
    // Spread nearby clock readings (one second apart) over the whole
    // state space so consecutive launches shuffle unrelated boards.
    let mut state = raw ^ 0x9E37_79B9_7F4A_7C15;
    prng::next_random(&mut state);
    prng::next_random(&mut state)
}

impl GamesApp {
    /// Create a new games app with the given VFS path and the fixed
    /// [`DEFAULT_SEED`] (deterministic boards; see [`Self::with_clock`]).
    pub fn new(path: &str) -> Self {
        Self::with_seed(path, DEFAULT_SEED)
    }

    /// Create a games app whose boards are shuffled from the platform
    /// clock ([`clock_seed`]), so every session deals new ones.
    pub fn with_clock(path: &str, clock: &dyn TimeService) -> Self {
        Self::with_seed(path, clock_seed(clock))
    }

    /// Create a games app with an explicit shuffle seed (deterministic).
    pub fn with_seed(path: &str, seed: u64) -> Self {
        let mut rng = seed;
        let mut app = Self {
            path: path.to_string(),
            lines: Vec::new(),
            active_game: ActiveGame::Menu,
            menu_cursor: 0,
            snake: SnakeGame::new(20, 15, prng::next_random(&mut rng)),
            memory: MemoryGame::new(4, 4, prng::next_random(&mut rng)),
            puzzle: SlidingPuzzle::new(4, prng::next_random(&mut rng)),
            brickfall: Brickfall::new(prng::next_random(&mut rng)),
            minefield: Minefield::new(MineSize::Small, prng::next_random(&mut rng)),
            twenty48: Twenty48::new(prng::next_random(&mut rng)),
            swipe_from: None,
            rng,
            sim_accum: 0,
            panel_focus: 0,
            last_state: GameState::Playing,
            confirm_guard_ms: 0,
            layout: view::Layout::default(),
            scores: HighScores::default(),
            scores_loaded: false,
            persisted_scores: HighScores::default(),
        };
        app.update_lines();
        app
    }

    /// Next seed for a board reset.
    fn next_seed(&mut self) -> u64 {
        prng::next_random(&mut self.rng)
    }

    /// Get the currently active game.
    pub fn active_game(&self) -> ActiveGame {
        self.active_game
    }

    /// Get a reference to the snake game.
    pub fn snake(&self) -> &SnakeGame {
        &self.snake
    }

    /// Get a reference to the memory game.
    pub fn memory(&self) -> &MemoryGame {
        &self.memory
    }

    /// Get a reference to the sliding puzzle.
    pub fn puzzle(&self) -> &SlidingPuzzle {
        &self.puzzle
    }

    /// Get a reference to the falling-block game.
    pub fn brickfall(&self) -> &Brickfall {
        &self.brickfall
    }

    /// Get a reference to the mine-clearing game.
    pub fn minefield(&self) -> &Minefield {
        &self.minefield
    }

    /// Get a reference to the 2048 board.
    pub fn twenty48(&self) -> &Twenty48 {
        &self.twenty48
    }

    /// Best results so far.
    pub fn high_scores(&self) -> HighScores {
        self.scores
    }

    /// State of the active game (`Playing` on the menu).
    pub fn state(&self) -> GameState {
        match self.active_game {
            ActiveGame::Menu => GameState::Playing,
            ActiveGame::Snake => self.snake.state,
            ActiveGame::Memory => self.memory.state,
            ActiveGame::Puzzle => self.puzzle.state,
            ActiveGame::Brickfall => self.brickfall.state,
            ActiveGame::Minefield => self.minefield.state,
            ActiveGame::Twenty48 => self.twenty48.state,
        }
    }

    /// State of the active game when it is one that can be paused.
    fn pausable_state(&mut self) -> Option<&mut GameState> {
        match self.active_game {
            ActiveGame::Snake => Some(&mut self.snake.state),
            ActiveGame::Brickfall => Some(&mut self.brickfall.state),
            ActiveGame::Minefield => Some(&mut self.minefield.state),
            ActiveGame::Menu | ActiveGame::Memory | ActiveGame::Puzzle | ActiveGame::Twenty48 => {
                None
            },
        }
    }

    /// Columns and rows of the active board.
    fn board_size(&self) -> (i32, i32) {
        match self.active_game {
            ActiveGame::Menu => (1, 1),
            ActiveGame::Snake => (self.snake.width as i32, self.snake.height as i32),
            ActiveGame::Memory => (self.memory.cols as i32, self.memory.rows as i32),
            ActiveGame::Puzzle => (self.puzzle.size as i32, self.puzzle.size as i32),
            ActiveGame::Brickfall => (brickfall::WELL_W as i32, brickfall::WELL_H as i32),
            ActiveGame::Minefield => (self.minefield.cols as i32, self.minefield.rows as i32),
            ActiveGame::Twenty48 => (twenty48::SIDE as i32, twenty48::SIDE as i32),
        }
    }

    /// Panel buttons of the active game, top to bottom.
    fn panel_actions(&self) -> Vec<PanelAction> {
        let state = self.state();
        let playing = state == GameState::Playing;
        let mut actions = Vec::new();
        if playing && self.active_game == ActiveGame::Brickfall {
            actions.extend([PanelAction::Turn, PanelAction::Drop]);
        }
        if playing && self.active_game == ActiveGame::Minefield {
            actions.push(PanelAction::Flag);
        }
        let pausable = matches!(
            self.active_game,
            ActiveGame::Snake | ActiveGame::Brickfall | ActiveGame::Minefield
        );
        let goes_on = self.active_game == ActiveGame::Twenty48 && state == GameState::Won;
        if goes_on || (pausable && (playing || state == GameState::Paused)) {
            actions.push(PanelAction::Pause);
        }
        actions.push(PanelAction::Restart);
        // Changing the size drops the game: not next to the board in play.
        if self.active_game == ActiveGame::Minefield && !playing {
            actions.push(PanelAction::Size);
        }
        actions.push(PanelAction::Menu);
        actions
    }

    /// Carry out a panel button.
    fn activate(&mut self, action: PanelAction) {
        match action {
            PanelAction::Pause => self.toggle_pause(),
            PanelAction::Restart => self.restart(),
            PanelAction::Turn => {
                self.brickfall.turn(true);
            },
            PanelAction::Drop => self.brickfall.hard_drop(),
            PanelAction::Flag => self.minefield.flag_mode = !self.minefield.flag_mode,
            PanelAction::Size => {
                self.minefield.size = self.minefield.size.next();
                self.restart();
                // Wait, paused, with the button still selected, so that
                // sizes can be stepped through.
                self.minefield.state = GameState::Paused;
                self.last_state = GameState::Paused;
                self.panel_focus = self
                    .panel_actions()
                    .iter()
                    .position(|a| *a == PanelAction::Size)
                    .unwrap_or(0);
            },
            PanelAction::Menu => self.leave_game(),
        }
    }

    fn toggle_pause(&mut self) {
        if self.active_game == ActiveGame::Twenty48 {
            self.twenty48.keep_going();
        }
        if let Some(state) = self.pausable_state() {
            *state = match *state {
                GameState::Playing => GameState::Paused,
                GameState::Paused => GameState::Playing,
                over => over,
            };
        }
    }

    /// Start a new round of the active game.
    fn restart(&mut self) {
        let seed = self.next_seed();
        match self.active_game {
            ActiveGame::Menu => {},
            ActiveGame::Snake => self.snake.reset(),
            ActiveGame::Memory => self.memory.reset(seed),
            ActiveGame::Puzzle => self.puzzle.reset(seed),
            ActiveGame::Brickfall => self.brickfall.reset(seed),
            ActiveGame::Minefield => self.minefield.reset(seed),
            ActiveGame::Twenty48 => self.twenty48.reset(seed),
        }
    }

    /// Back to the menu; a running game waits, paused.
    fn leave_game(&mut self) {
        if self.state() == GameState::Playing {
            self.toggle_pause();
        }
        self.active_game = ActiveGame::Menu;
    }

    /// Merge the results reached in this session into the best ones.
    fn collect_scores(&mut self) {
        // A score counts even when its game is never finished.
        if self.brickfall.state != GameState::Playing {
            self.brickfall.bank_score();
        }
        self.twenty48.bank_score();
        let mut reached = HighScores {
            snake: self.snake.high_score,
            brickfall: self.brickfall.high_score,
            twenty48: self.twenty48.high_score,
            ..HighScores::default()
        };
        if self.memory.state == GameState::Won {
            reached.memory_moves = self.memory.moves;
        }
        if self.puzzle.state == GameState::Won {
            reached.puzzle_moves = self.puzzle.moves;
        }
        if self.minefield.state == GameState::Won {
            reached.minefield_secs[self.minefield.size as usize] = self.minefield.seconds().max(1);
        }
        self.scores = self.scores.best_of(reached);
        self.snake.high_score = self.scores.snake;
        self.brickfall.high_score = self.scores.brickfall;
        self.twenty48.high_score = self.scores.twenty48;
    }

    /// Read the persisted high scores once. Returns whether it did.
    fn load_high_scores(&mut self, vfs: &dyn Vfs) -> bool {
        if self.scores_loaded {
            return false;
        }
        self.scores_loaded = true;
        if let Ok(data) = vfs.read(HIGH_SCORES_PATH) {
            self.persisted_scores = HighScores::parse(&String::from_utf8_lossy(&data));
            self.scores = self.scores.best_of(self.persisted_scores);
        }
        true
    }

    /// Run one fixed 60 Hz simulation step of the active game.
    fn sim_step(&mut self) {
        match self.active_game {
            ActiveGame::Snake => self.snake.tick(),
            ActiveGame::Memory => self.memory.tick(),
            ActiveGame::Brickfall => self.brickfall.tick(),
            ActiveGame::Minefield => self.minefield.tick(),
            ActiveGame::Twenty48 => self.twenty48.tick(),
            ActiveGame::Menu | ActiveGame::Puzzle => {},
        }
    }

    /// Bring everything derived from the game up to date after an input or
    /// a tick.
    fn refresh(&mut self) {
        let state = self.state();
        if state != self.last_state {
            self.last_state = state;
            self.panel_focus = 0;
            self.confirm_guard_ms = if state == GameState::GameOver {
                CONFIRM_GUARD_MS
            } else {
                0
            };
        }
        self.collect_scores();
        self.update_lines();
    }

    /// Rebuild the text mirror of the screen.
    fn update_lines(&mut self) {
        self.lines = match self.active_game {
            ActiveGame::Menu => self.menu_lines(),
            ActiveGame::Snake => self.snake.grid_text(),
            ActiveGame::Memory => self.memory.grid_text(),
            ActiveGame::Puzzle => self.puzzle.grid_text(),
            ActiveGame::Brickfall => self.brickfall.grid_text(),
            ActiveGame::Minefield => self.minefield.grid_text(),
            ActiveGame::Twenty48 => self.twenty48.grid_text(),
        };
    }

    /// The menu as text.
    fn menu_lines(&self) -> Vec<String> {
        const NAMES: [&str; GAMES.len()] = [
            "Snake",
            "Memory Match",
            "Sliding Puzzle",
            "Brickfall",
            "Minefield",
            "2048",
        ];
        NAMES
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mark = if i == self.menu_cursor { "> " } else { "  " };
                format!("{mark}{name}")
            })
            .collect()
    }

    /// Handle input when on the menu screen.
    fn handle_menu_input(&mut self, button: &Button) -> AppAction {
        match button {
            Button::Up => self.menu_cursor = self.menu_cursor.saturating_sub(1),
            Button::Down => self.menu_cursor = (self.menu_cursor + 1).min(GAMES.len() - 1),
            Button::Confirm => self.active_game = GAMES[self.menu_cursor],
            Button::Cancel => return AppAction::Exit,
            _ => {},
        }
        AppAction::None
    }

    /// Handle input while a game is paused or over: the D-pad walks the
    /// panel buttons.
    fn handle_panel_input(&mut self, button: &Button) {
        let actions = self.panel_actions();
        match button {
            Button::Up => self.panel_focus = self.panel_focus.saturating_sub(1),
            Button::Down => self.panel_focus = (self.panel_focus + 1).min(actions.len() - 1),
            Button::Confirm if self.confirm_guard_ms == 0 => {
                if let Some(&action) = actions.get(self.panel_focus) {
                    self.activate(action);
                }
            },
            _ => {},
        }
    }

    /// Handle input of the running game.
    fn handle_play_input(&mut self, button: &Button) {
        let dir = match button {
            Button::Up => Some(Direction::Up),
            Button::Down => Some(Direction::Down),
            Button::Left => Some(Direction::Left),
            Button::Right => Some(Direction::Right),
            _ => None,
        };
        match (self.active_game, button, dir) {
            (ActiveGame::Snake, _, Some(dir)) => self.snake.set_direction(dir),
            (ActiveGame::Memory, _, Some(dir)) => {
                let (dx, dy) = dir.delta();
                let (x, y) = self.memory.cursor;
                self.memory.cursor = (
                    x.saturating_add_signed(dx).min(self.memory.cols - 1),
                    y.saturating_add_signed(dy).min(self.memory.rows - 1),
                );
            },
            (ActiveGame::Memory, Button::Confirm, _) => self.memory.flip_at_cursor(),
            (ActiveGame::Puzzle, _, Some(dir)) => {
                self.puzzle.slide(dir);
            },
            (ActiveGame::Brickfall, Button::Left, _) => {
                self.brickfall.shift(-1);
            },
            (ActiveGame::Brickfall, Button::Right, _) => {
                self.brickfall.shift(1);
            },
            (ActiveGame::Brickfall, Button::Up, _) => {
                self.brickfall.turn(true);
            },
            (ActiveGame::Brickfall, Button::Square, _) => {
                self.brickfall.turn(false);
            },
            (ActiveGame::Brickfall, Button::Down, _) => self.brickfall.soft_drop(),
            (ActiveGame::Brickfall, Button::Confirm | Button::Triangle, _) => {
                self.brickfall.hard_drop();
            },
            (ActiveGame::Minefield, _, Some(dir)) => {
                let (dx, dy) = dir.delta();
                self.minefield.move_cursor(dx as isize, dy as isize);
            },
            (ActiveGame::Minefield, Button::Confirm, _) => self.minefield.dig(),
            (ActiveGame::Minefield, Button::Square | Button::Triangle, _) => {
                self.minefield.toggle_flag();
            },
            (ActiveGame::Twenty48, _, Some(dir)) => {
                self.twenty48.slide(dir);
            },
            _ => {},
        }
    }

    /// Handle a click on board cell `(col, row)` of the running game.
    fn click_board(&mut self, col: usize, row: usize) {
        match self.active_game {
            // Steered by dragging, see `handle_drag`.
            ActiveGame::Menu | ActiveGame::Snake | ActiveGame::Twenty48 => {},
            ActiveGame::Memory => {
                self.memory.cursor = (col as u32, row as u32);
                self.memory.flip_at_cursor();
            },
            ActiveGame::Puzzle => {
                self.puzzle
                    .slide_tile(row * self.puzzle.size as usize + col);
            },
            ActiveGame::Brickfall => self.brickfall.slide_to(col as i32),
            ActiveGame::Minefield => {
                self.minefield.cursor = (col, row);
                self.minefield.act();
            },
        }
    }
}

impl App for GamesApp {
    fn title(&self) -> &str {
        "Games"
    }

    fn path(&self) -> &str {
        &self.path
    }

    fn lines(&self) -> &[String] {
        &self.lines
    }

    fn layout(&mut self, cw: u32, ch: u32, at: &ActiveTheme) {
        self.layout = view::Layout::compute(self, cw, ch, at);
    }

    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        self.draw(cx, cy, cw, ch, backend, at)
    }

    fn handle_input(&mut self, button: &Button, _vfs: &dyn Vfs) -> AppAction {
        let mut action = AppAction::None;
        match (self.active_game, button) {
            (ActiveGame::Menu, _) => action = self.handle_menu_input(button),
            (_, Button::Cancel) => self.leave_game(),
            (_, Button::Start) => self.toggle_pause(),
            (_, Button::Select) => self.restart(),
            _ if self.state() == GameState::Playing => self.handle_play_input(button),
            _ => self.handle_panel_input(button),
        }
        self.refresh();
        action
    }

    /// Letter shortcuts for actions whose buttons sit on function keys.
    fn handle_key(&mut self, key: &Key, mods: Modifiers, vfs: &dyn Vfs) -> Option<AppAction> {
        if mods != Modifiers::NONE || self.active_game == ActiveGame::Menu {
            return None;
        }
        let button = match key {
            Key::Char('p') => Button::Start,
            Key::Char('n') => Button::Select,
            Key::Char('f') if self.active_game == ActiveGame::Minefield => Button::Triangle,
            _ => return None,
        };
        Some(self.handle_input(&button, vfs))
    }

    fn handle_click(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) -> AppAction {
        self.swipe_from = None;
        if self.active_game == ActiveGame::Menu {
            let hit = self.layout.menu.iter().find(|(_, r)| r.contains(lx, ly));
            let Some(&(index, _)) = hit else {
                return AppAction::None;
            };
            self.menu_cursor = index;
            return self.handle_input(&Button::Confirm, vfs);
        }
        let button = self.layout.buttons.iter().find(|(_, r)| r.contains(lx, ly));
        if let Some(&(action, _)) = button {
            self.activate(action);
        } else if let Some((col, row)) = self.layout.cell_at(lx, ly)
            && self.state() == GameState::Playing
        {
            if matches!(self.active_game, ActiveGame::Snake | ActiveGame::Twenty48) {
                self.swipe_from = Some((lx, ly));
            }
            self.click_board(col, row);
        }
        self.refresh();
        AppAction::None
    }

    /// Swiping across the board steers the snake (any number of turns in
    /// one drag) and slides the 2048 tiles (once per drag).
    fn handle_drag(&mut self, lx: i32, ly: i32, _vfs: &dyn Vfs) -> bool {
        let Some((x, y)) = self.swipe_from else {
            return false;
        };
        let (dx, dy) = (lx - x, ly - y);
        if dx.abs().max(dy.abs()) < SWIPE_PX {
            return false;
        }
        let dir = match (dx.abs() > dy.abs(), dx > 0, dy > 0) {
            (true, true, _) => Direction::Right,
            (true, false, _) => Direction::Left,
            (false, _, true) => Direction::Down,
            (false, _, false) => Direction::Up,
        };
        self.swipe_from = None;
        if self.state() != GameState::Playing {
            return false;
        }
        match self.active_game {
            ActiveGame::Snake => {
                self.snake.set_direction(dir);
                self.swipe_from = Some((lx, ly));
            },
            ActiveGame::Twenty48 if self.twenty48.slide(dir) => {},
            _ => return false,
        }
        self.refresh();
        true
    }

    fn handle_drag_end(&mut self, _vfs: &dyn Vfs) -> bool {
        self.swipe_from = None;
        false
    }

    /// The wheel moves the menu selection and turns the falling brick. In
    /// the other games Up / Down steer or slide tiles, which a scroll must
    /// not do.
    fn handle_scroll(&mut self, delta: i32, _vfs: &dyn Vfs) -> bool {
        if delta == 0 {
            return false;
        }
        match self.active_game {
            ActiveGame::Menu => {
                let button = if delta < 0 { Button::Up } else { Button::Down };
                for _ in 0..delta.unsigned_abs().min(oasis_app_core::MAX_WHEEL_STEPS) {
                    self.handle_menu_input(&button);
                }
            },
            ActiveGame::Brickfall if self.brickfall.turn(delta > 0) => {},
            _ => return false,
        }
        self.refresh();
        true
    }

    fn tick(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        let scores = self.scores;
        let mut stale = self.load_high_scores(vfs);
        self.confirm_guard_ms = self.confirm_guard_ms.saturating_sub(dt_ms);
        let sliding = self.twenty48.anim_steps;

        if matches!(self.active_game, ActiveGame::Menu | ActiveGame::Puzzle) {
            // Turn-based screens: drop the backlog so resuming a real-time
            // game does not replay the time spent here.
            self.sim_accum = 0;
        } else {
            self.sim_accum += dt_ms.min(MAX_TICK_MS) * 3;
            while self.sim_accum >= SIM_STEP_UNITS {
                self.sim_accum -= SIM_STEP_UNITS;
                self.sim_step();
                stale = true;
            }
        }
        if !stale {
            return false;
        }

        let lines = std::mem::take(&mut self.lines);
        self.refresh();
        self.lines != lines || self.scores != scores || self.twenty48.anim_steps != sliding
    }

    fn apply_vfs_ops(&mut self, vfs: &mut dyn Vfs) -> bool {
        self.collect_scores();
        if !self.scores_loaded || self.scores == self.persisted_scores {
            return false;
        }
        // Record the attempt either way: a read-only VFS must not turn
        // into a write retry every frame.
        self.persisted_scores = self.scores;
        if let Err(e) = write_creating_dirs(vfs, HIGH_SCORES_PATH, self.scores.format().as_bytes())
        {
            log::warn!("games: cannot save high scores: {e}");
        }
        true
    }
}

// ---------------------------------------------------------------
// Tests
// ---------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_app_core::AsAny;
    use oasis_app_core::testing::click_at;
    use oasis_vfs::MemoryVfs;

    fn make_vfs() -> MemoryVfs {
        MemoryVfs::new()
    }

    /// A clock frozen at `now` (or without wall time) with a fixed uptime.
    struct TestClock(Option<oasis_platform::SystemTime>, u64);

    impl TimeService for TestClock {
        fn now(&self) -> oasis_types::error::Result<oasis_platform::SystemTime> {
            self.0
                .ok_or_else(|| oasis_types::error::OasisError::Platform("no clock".into()))
        }
        fn uptime_secs(&self) -> oasis_types::error::Result<u64> {
            Ok(self.1)
        }
    }

    fn at(second: u8) -> TestClock {
        TestClock(
            Some(oasis_platform::SystemTime {
                year: 2026,
                month: 10,
                day: 30,
                hour: 12,
                minute: 0,
                second,
            }),
            7,
        )
    }

    fn memory_layout(app: &GamesApp) -> Vec<u8> {
        app.memory.cards.iter().map(|c| c.symbol as u8).collect()
    }

    #[test]
    fn clock_seed_follows_the_clock() {
        // Same (frozen) time -> same seed; one second later -> different.
        assert_eq!(clock_seed(&at(5)), clock_seed(&at(5)));
        assert_ne!(clock_seed(&at(5)), clock_seed(&at(6)));
        // No wall clock: the uptime still varies the seed.
        assert_ne!(
            clock_seed(&TestClock(None, 3)),
            clock_seed(&TestClock(None, 4))
        );
        assert_ne!(clock_seed(&at(5)), DEFAULT_SEED);
    }

    #[test]
    fn clock_seeded_boards_differ_between_sessions() {
        let a = GamesApp::with_clock("/apps/games", &at(1));
        let b = GamesApp::with_clock("/apps/games", &at(2));
        assert_ne!(memory_layout(&a), memory_layout(&b));
        // Reproducible for a frozen clock and for explicit seeds.
        let a2 = GamesApp::with_clock("/apps/games", &at(1));
        assert_eq!(memory_layout(&a), memory_layout(&a2));
        assert_eq!(
            memory_layout(&GamesApp::new("/apps/games")),
            memory_layout(&GamesApp::with_seed("/apps/games", DEFAULT_SEED))
        );
    }

    /// Board resets used to reseed from a per-session counter (1, 2, ...),
    /// so the Nth reset dealt the same board in every session.
    #[test]
    fn resets_depend_on_the_session_seed() {
        let vfs = make_vfs();
        let reset_layout = |seed: u64| {
            let mut app = GamesApp::with_seed("/apps/games", seed);
            app.handle_input(&Button::Down, &vfs);
            app.handle_input(&Button::Confirm, &vfs);
            assert_eq!(app.active_game(), ActiveGame::Memory);
            app.handle_input(&Button::Select, &vfs);
            memory_layout(&app)
        };
        assert_ne!(reset_layout(1), reset_layout(2));
    }

    #[test]
    fn games_app_creation() {
        let app = GamesApp::new("/apps/games");
        assert_eq!(app.title(), "Games");
        assert_eq!(app.path(), "/apps/games");
        assert_eq!(app.active_game(), ActiveGame::Menu);
    }

    #[test]
    fn games_app_menu_lines() {
        let app = GamesApp::new("/apps/games");
        let lines = app.lines();
        assert!(lines.iter().any(|l| l.contains("Snake")));
        assert!(lines.iter().any(|l| l.contains("Memory Match")));
        assert!(lines.iter().any(|l| l.contains("Sliding Puzzle")));
    }

    #[test]
    fn games_app_menu_navigation() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        assert_eq!(app.menu_cursor, 0);

        app.handle_input(&Button::Down, &vfs);
        assert_eq!(app.menu_cursor, 1);

        app.handle_input(&Button::Down, &vfs);
        assert_eq!(app.menu_cursor, 2);

        // Should not go past last item.
        for _ in 0..GAMES.len() {
            app.handle_input(&Button::Down, &vfs);
        }
        assert_eq!(app.menu_cursor, GAMES.len() - 1);

        app.handle_input(&Button::Up, &vfs);
        assert_eq!(app.menu_cursor, GAMES.len() - 2);

        // Should not go above first item.
        for _ in 0..GAMES.len() {
            app.handle_input(&Button::Up, &vfs);
        }
        assert_eq!(app.menu_cursor, 0);
    }

    #[test]
    fn games_app_launch_snake() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Snake);
    }

    #[test]
    fn games_app_launch_memory() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Memory);
    }

    #[test]
    fn games_app_launch_puzzle() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Puzzle);
    }

    #[test]
    fn games_app_return_to_menu_from_snake() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Snake);
        app.handle_input(&Button::Cancel, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Menu);
    }

    #[test]
    fn games_app_return_to_menu_from_memory() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Memory);
        app.handle_input(&Button::Cancel, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Menu);
    }

    #[test]
    fn games_app_return_to_menu_from_puzzle() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Puzzle);
        app.handle_input(&Button::Cancel, &vfs);
        assert_eq!(app.active_game(), ActiveGame::Menu);
    }

    #[test]
    fn games_app_cancel_on_menu_exits() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        let action = app.handle_input(&Button::Cancel, &vfs);
        assert_eq!(action, AppAction::Exit);
    }

    #[test]
    fn games_app_snake_direction_input() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs); // Launch snake.
        app.handle_input(&Button::Down, &vfs);
        assert_eq!(app.snake.next_direction, Direction::Down);
    }

    #[test]
    fn games_app_snake_pause() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.handle_input(&Button::Start, &vfs);
        assert_eq!(app.snake.state, GameState::Paused);
        app.handle_input(&Button::Start, &vfs);
        assert_eq!(app.snake.state, GameState::Playing);
    }

    #[test]
    fn games_app_snake_restart() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.snake.score = 5;
        app.handle_input(&Button::Select, &vfs);
        assert_eq!(app.snake.score, 0);
        assert_eq!(app.snake.state, GameState::Playing);
    }

    #[test]
    fn games_app_memory_cursor_movement() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs); // Launch memory.

        assert_eq!(app.memory.cursor, (0, 0));
        app.handle_input(&Button::Right, &vfs);
        assert_eq!(app.memory.cursor, (1, 0));
        app.handle_input(&Button::Down, &vfs);
        assert_eq!(app.memory.cursor, (1, 1));
        app.handle_input(&Button::Left, &vfs);
        assert_eq!(app.memory.cursor, (0, 1));
        app.handle_input(&Button::Up, &vfs);
        assert_eq!(app.memory.cursor, (0, 0));
    }

    #[test]
    fn games_app_memory_cursor_bounds() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);

        // At (0,0), Up and Left should be clamped.
        app.handle_input(&Button::Up, &vfs);
        assert_eq!(app.memory.cursor, (0, 0));
        app.handle_input(&Button::Left, &vfs);
        assert_eq!(app.memory.cursor, (0, 0));
    }

    #[test]
    fn games_app_puzzle_slide_input() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs); // Launch puzzle.

        // Try all four directions; at least one should work.
        app.handle_input(&Button::Up, &vfs);
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Left, &vfs);
        app.handle_input(&Button::Right, &vfs);
        // Moves counter should have increased (some slides succeed).
        assert!(app.puzzle.moves > 0);
    }

    #[test]
    fn games_app_tick_steps_snake() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs); // Launch snake.
        app.handle_input(&Button::Right, &vfs); // Off it goes.
        app.snake.speed = 1;
        let old_head = app.snake.snake[0];
        assert!(app.tick(17, &vfs), "a moving snake must request a redraw");
        assert_ne!(app.snake.snake[0], old_head);
    }

    #[test]
    fn games_app_click_and_wheel_do_not_step_or_steer_snake() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.snake.speed = 1;
        let old_head = app.snake.snake[0];
        let old_dir = app.snake.next_direction;
        click_at(&mut app, 10, 10, 200, 200, &vfs);
        assert!(!app.handle_scroll(3, &vfs), "wheel is ignored in a game");
        assert_eq!(
            app.snake.snake[0], old_head,
            "clicks must not advance game time"
        );
        assert_eq!(
            app.snake.next_direction, old_dir,
            "the wheel must not steer"
        );
    }

    #[test]
    fn wheel_moves_the_menu_selection() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        assert!(app.handle_scroll(1, &vfs));
        assert!(app.lines().iter().any(|l| l.contains("> Memory Match")));
        assert!(app.handle_scroll(-1, &vfs));
        assert!(app.lines().iter().any(|l| l.contains("> Snake")));
    }

    #[test]
    fn games_app_tick_counts_down_memory() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs); // Launch memory.
        app.memory.reveal_timer = 5;
        // 50 ms = exactly three 60 Hz steps.
        app.tick(50, &vfs);
        assert_eq!(app.memory.reveal_timer, 2);
    }

    /// Cells the snake head advanced over `total_ms` of wall time
    /// delivered in `dt_ms` frames. The head starts at x=10 on a 20-wide
    /// grid moving right, so keep `total_ms` under ~900 ms.
    fn snake_cells_after(total_ms: u32, dt_ms: u32) -> usize {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.handle_input(&Button::Right, &vfs); // Off it goes.
        let start = app.snake.snake[0].0;
        let mut t = 0;
        while t < total_ms {
            app.tick(dt_ms, &vfs);
            t += dt_ms;
        }
        (app.snake.snake[0].0 - start) as usize
    }

    #[test]
    fn snake_speed_is_independent_of_frame_rate() {
        // Default speed 6 = one cell per 100 ms of game time.
        let at_30fps = snake_cells_after(600, 33);
        let at_60fps = snake_cells_after(600, 16);
        let at_144fps = snake_cells_after(600, 7);
        let at_10fps = snake_cells_after(600, 100);
        assert!((5..=6).contains(&at_60fps), "60 fps moved {at_60fps}");
        for (fps, cells) in [(30, at_30fps), (144, at_144fps), (10, at_10fps)] {
            assert!(
                cells.abs_diff(at_60fps) <= 1,
                "{fps} fps moved {cells}, 60 fps moved {at_60fps}"
            );
        }
    }

    #[test]
    fn snake_ticks_between_steps_request_no_redraw() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        // 1 ms is well under one 60 Hz step: nothing simulated.
        assert!(!app.tick(1, &vfs));
        // Simulated steps that don't move the snake (speed 6) don't
        // redraw either.
        assert!(!app.tick(17, &vfs));
        app.handle_input(&Button::Start, &vfs); // Pause.
        assert!(!app.tick(1000, &vfs), "a paused game never redraws");
    }

    #[test]
    fn menu_time_is_not_banked() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        assert!(!app.tick(5000, &vfs));
        app.handle_input(&Button::Confirm, &vfs); // Snake.
        let head = app.snake.snake[0];
        app.tick(1, &vfs);
        assert_eq!(app.snake.snake[0], head, "menu time must not replay");
    }

    #[test]
    fn long_stall_is_clamped() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.tick(60_000, &vfs);
        assert_eq!(app.snake.state, GameState::Playing);
        assert!(app.snake.snake[0].0 <= 13, "at most 250 ms simulated");
    }

    #[test]
    fn high_score_round_trips_through_vfs() {
        let mut vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.tick(0, &vfs); // Loads (absent) scores.
        app.snake.high_score = 7;
        assert!(app.apply_vfs_ops(&mut vfs), "new high score is written");
        assert!(!app.apply_vfs_ops(&mut vfs), "written once");
        let text = String::from_utf8(vfs.read(HIGH_SCORES_PATH).unwrap()).unwrap();
        assert_eq!(HighScores::parse(&text).snake, 7);

        let mut fresh = GamesApp::new("/apps/games");
        fresh.tick(0, &vfs); // Loads the saved scores.
        assert_eq!(fresh.snake().high_score, 7);
        assert!(!fresh.apply_vfs_ops(&mut vfs), "loaded score is not dirty");
    }

    #[test]
    fn game_over_persists_high_score() {
        let mut vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Confirm, &vfs);
        app.handle_input(&Button::Right, &vfs); // Off it goes.
        app.snake.score = 3;
        // Run right into the wall (10 cells at 100 ms each).
        for _ in 0..40 {
            app.tick(100, &vfs);
        }
        assert_eq!(app.snake.state, GameState::GameOver);
        // (Food on the row may have added to the score on the way.)
        assert!(app.snake.high_score >= 3);
        assert!(app.apply_vfs_ops(&mut vfs));
        let text = String::from_utf8(vfs.read(HIGH_SCORES_PATH).unwrap()).unwrap();
        assert_eq!(HighScores::parse(&text).snake, app.snake.high_score);
    }

    #[test]
    fn games_app_downcast() {
        let app = GamesApp::new("/apps/games");
        let any = app.as_any();
        assert!(any.downcast_ref::<GamesApp>().is_some());
    }

    #[test]
    fn games_app_lines_update_on_game_switch() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        let menu_lines = app.lines().to_vec();

        app.handle_input(&Button::Confirm, &vfs);
        let snake_lines = app.lines().to_vec();
        assert_ne!(menu_lines, snake_lines);
        assert!(snake_lines.iter().any(|l| l.contains("Snake")));
    }

    #[test]
    fn games_app_select_restarts_memory() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        app.memory.moves = 10;
        app.handle_input(&Button::Select, &vfs);
        assert_eq!(app.memory.moves, 0);
    }

    #[test]
    fn games_app_select_restarts_puzzle() {
        let vfs = make_vfs();
        let mut app = GamesApp::new("/apps/games");
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Down, &vfs);
        app.handle_input(&Button::Confirm, &vfs);
        app.puzzle.moves = 50;
        app.handle_input(&Button::Select, &vfs);
        assert_eq!(app.puzzle.moves, 0);
    }
}
