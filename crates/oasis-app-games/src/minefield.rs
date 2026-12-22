//! Minefield: clear every safe cell, guided by neighbour counts.

use crate::common::GameState;
use crate::prng::random_range;

/// Board size. All are landscape so the cells stay legible on a 480x272
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MineSize {
    Small,
    Medium,
    Large,
}

impl MineSize {
    /// `(columns, rows, mines)`.
    pub fn dims(self) -> (usize, usize, usize) {
        match self {
            Self::Small => (9, 9, 10),
            Self::Medium => (16, 10, 24),
            Self::Large => (22, 12, 50),
        }
    }

    /// The next size, wrapping.
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large => Self::Small,
        }
    }
}

/// One cell of the field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) mine: bool,
    pub(crate) open: bool,
    pub(crate) flag: bool,
    /// Mines among the eight neighbours.
    pub(crate) near: u8,
}

/// Mine-clearing puzzle.
#[derive(Debug, Clone)]
pub struct Minefield {
    pub(crate) size: MineSize,
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) mines: usize,
    pub(crate) cells: Vec<Cell>,
    /// Selected `(column, row)`.
    pub(crate) cursor: (usize, usize),
    pub(crate) state: GameState,
    /// Mines are laid by the first dig, so that it never hits one.
    laid: bool,
    /// The mine that ended the game.
    pub(crate) hit: Option<usize>,
    /// A click plants flags instead of digging (pointer play).
    pub(crate) flag_mode: bool,
    /// 60 Hz steps since the first dig.
    steps: u32,
    rng_state: u64,
}

impl Minefield {
    /// Create an unopened field; the seed and the first dig fix the mines.
    pub fn new(size: MineSize, seed: u64) -> Self {
        let (cols, rows, mines) = size.dims();
        Self {
            size,
            cols,
            rows,
            mines,
            cells: vec![Cell::default(); cols * rows],
            cursor: (cols / 2, rows / 2),
            state: GameState::Playing,
            laid: false,
            hit: None,
            flag_mode: false,
            steps: 0,
            rng_state: seed,
        }
    }

    /// Start over on a new field of the same size.
    pub fn reset(&mut self, seed: u64) {
        *self = Self::new(self.size, seed);
    }

    /// Seconds played.
    pub fn seconds(&self) -> u32 {
        self.steps / 60
    }

    /// Mines not yet flagged (negative when over-flagged).
    pub fn mines_left(&self) -> i32 {
        self.mines as i32 - self.cells.iter().filter(|c| c.flag).count() as i32
    }

    /// Advance one 60 Hz step of the clock, which the first dig starts.
    pub fn tick(&mut self) {
        if self.state == GameState::Playing && self.laid {
            self.steps = self.steps.saturating_add(1);
        }
    }

    /// Move the selection, stopping at the edges.
    pub fn move_cursor(&mut self, dx: isize, dy: isize) {
        let (x, y) = self.cursor;
        self.cursor = (
            x.saturating_add_signed(dx).min(self.cols - 1),
            y.saturating_add_signed(dy).min(self.rows - 1),
        );
    }

    /// Index of the selected cell.
    fn selected(&self) -> usize {
        self.cursor.1 * self.cols + self.cursor.0
    }

    /// Indices of the up to eight neighbours of `idx`.
    fn neighbours(&self, idx: usize) -> impl Iterator<Item = usize> + use<> {
        let (cols, rows) = (self.cols, self.rows);
        let (x, y) = (idx % cols, idx / cols);
        (y.saturating_sub(1)..(y + 2).min(rows))
            .flat_map(move |ny| {
                (x.saturating_sub(1)..(x + 2).min(cols)).map(move |nx| ny * cols + nx)
            })
            .filter(move |&n| n != idx)
    }

    /// Lay the mines anywhere but on `first` and its neighbours.
    fn lay_mines(&mut self, first: usize) {
        self.laid = true;
        let near: Vec<usize> = self.neighbours(first).collect();
        let mut free: Vec<usize> = (0..self.cells.len())
            .filter(|i| *i != first && !near.contains(i))
            .collect();
        for _ in 0..self.mines {
            let pick = random_range(&mut self.rng_state, free.len() as u64) as usize;
            let mine = free.swap_remove(pick);
            self.cells[mine].mine = true;
            for n in self.neighbours(mine) {
                self.cells[n].near += 1;
            }
        }
    }

    /// Dig the selected cell. On an open number whose mines are all
    /// flagged, dig its other neighbours instead.
    pub fn dig(&mut self) {
        let idx = self.selected();
        if self.state != GameState::Playing || self.cells[idx].flag {
            return;
        }
        if !self.laid {
            self.lay_mines(idx);
        }
        if !self.cells[idx].open {
            self.open(idx);
        } else {
            let around: Vec<usize> = self.neighbours(idx).collect();
            let flags = around.iter().filter(|&&n| self.cells[n].flag).count();
            if flags == usize::from(self.cells[idx].near) {
                for n in around {
                    self.open(n);
                }
            }
        }
        let open = self.cells.iter().filter(|c| c.open && !c.mine).count();
        if self.state == GameState::Playing && open == self.cells.len() - self.mines {
            self.state = GameState::Won;
            for cell in &mut self.cells {
                cell.flag = cell.mine;
            }
        }
    }

    /// Open `idx` and, from cells without mines around them, everything
    /// connected.
    fn open(&mut self, idx: usize) {
        let mut todo = vec![idx];
        while let Some(i) = todo.pop() {
            if self.cells[i].open || self.cells[i].flag {
                continue;
            }
            self.cells[i].open = true;
            if self.cells[i].mine {
                self.state = GameState::GameOver;
                self.hit.get_or_insert(i);
            } else if self.cells[i].near == 0 {
                todo.extend(self.neighbours(i));
            }
        }
    }

    /// Plant or remove a flag on the selected closed cell.
    pub fn toggle_flag(&mut self) {
        let idx = self.selected();
        if self.state == GameState::Playing && !self.cells[idx].open {
            self.cells[idx].flag = !self.cells[idx].flag;
        }
    }

    /// Pointer action on the selected cell: dig, or flag in flag mode.
    pub(crate) fn act(&mut self) {
        // An open number always digs around itself.
        if self.flag_mode && !self.cells[self.selected()].open {
            self.toggle_flag();
        } else {
            self.dig();
        }
    }

    /// The field as text: `#` closed, `F` flag, `*` mine, digits; hidden
    /// while paused, as on screen.
    pub fn grid_text(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Minefield - Mines: {}  Time: {}",
            self.mines_left(),
            self.seconds()
        )];
        let over = self.state == GameState::GameOver;
        for row in self.cells.chunks(self.cols) {
            lines.push(
                row.iter()
                    .map(|c| match c {
                        _ if self.state == GameState::Paused => '?',
                        Cell { flag: true, .. } => 'F',
                        Cell {
                            mine: true, open, ..
                        } if *open || over => '*',
                        Cell { open: false, .. } => '#',
                        Cell { near: 0, .. } => '.',
                        c => char::from(b'0' + c.near),
                    })
                    .collect(),
            );
        }
        lines.push(match self.state {
            GameState::Playing => "Confirm: Dig  Triangle: Flag".into(),
            GameState::Paused => "PAUSED - Start to resume".into(),
            GameState::GameOver => "GAME OVER - Select: Restart".into(),
            GameState::Won => format!("CLEARED in {} s! Select: New game", self.seconds()),
        });
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [MineSize; 3] = [MineSize::Small, MineSize::Medium, MineSize::Large];

    fn select(game: &mut Minefield, idx: usize) {
        game.cursor = (idx % game.cols, idx / game.cols);
    }

    /// A small field with mines exactly at `mines`.
    fn field(mines: &[usize]) -> Minefield {
        let mut game = Minefield::new(MineSize::Small, 0);
        game.laid = true;
        game.mines = mines.len();
        for &m in mines {
            game.cells[m].mine = true;
            for n in game.neighbours(m) {
                game.cells[n].near += 1;
            }
        }
        game
    }

    #[test]
    fn first_dig_is_safe_everywhere_and_opens_an_area() {
        for size in SIZES {
            let (cols, rows, mines) = size.dims();
            for idx in 0..cols * rows {
                let mut game = Minefield::new(size, idx as u64);
                select(&mut game, idx);
                game.dig();
                assert_ne!(game.state, GameState::GameOver, "{size:?} {idx}");
                assert_eq!(game.cells[idx].near, 0);
                assert!(game.cells.iter().filter(|c| c.open).count() >= 4);
                assert_eq!(game.cells.iter().filter(|c| c.mine).count(), mines);
            }
        }
    }

    #[test]
    fn counts_match_a_brute_force_recount() {
        let mut game = Minefield::new(MineSize::Large, 77);
        game.dig();
        for (i, cell) in game.cells.iter().enumerate() {
            let (x, y) = ((i % game.cols) as i32, (i / game.cols) as i32);
            let near = game
                .cells
                .iter()
                .enumerate()
                .filter(|(j, c)| {
                    let (dx, dy) = ((*j % game.cols) as i32 - x, (*j / game.cols) as i32 - y);
                    c.mine && *j != i && dx.abs() <= 1 && dy.abs() <= 1
                })
                .count();
            assert_eq!(usize::from(cell.near), near, "cell {i}");
        }
    }

    #[test]
    fn the_seed_fixes_the_field() {
        let layout = |seed| {
            let mut game = Minefield::new(MineSize::Medium, seed);
            game.dig();
            game.cells
        };
        assert_eq!(layout(4), layout(4));
        assert_ne!(layout(4), layout(5));
    }

    #[test]
    fn flags_block_digging_and_are_counted() {
        let mut game = field(&[0]);
        select(&mut game, 0);
        game.toggle_flag();
        assert_eq!(game.mines_left(), 0);
        game.dig();
        assert_eq!(game.state, GameState::Playing, "flagged mine not dug");
        game.toggle_flag();
        game.dig();
        assert_eq!(game.state, GameState::GameOver);
        assert_eq!(game.hit, Some(0));
        game.toggle_flag();
        assert_eq!(game.mines_left(), 1, "no flags after the end");
    }

    #[test]
    fn digging_every_safe_cell_wins() {
        // One mine in the corner: a single dig opens all other cells.
        let mut game = field(&[0]);
        select(&mut game, 80);
        game.dig();
        assert_eq!(game.state, GameState::Won);
        assert!(game.cells[0].flag, "remaining mines are flagged");
        assert_eq!(game.mines_left(), 0);
    }

    #[test]
    fn digging_a_satisfied_number_opens_its_neighbours() {
        // Mines at 0 and 8 (top corners); cell 10 touches only mine 0.
        let mut game = field(&[0, 8]);
        select(&mut game, 10);
        game.dig();
        assert_eq!(game.cells[10].near, 1);
        game.dig();
        assert!(!game.cells[1].open, "needs the flag first");
        select(&mut game, 0);
        game.toggle_flag();
        select(&mut game, 10);
        game.dig();
        assert!(game.cells[1].open && game.cells[9].open);
        assert!(!game.cells[0].open);
        // A wrong flag makes it dig into the mine.
        let mut game = field(&[0, 8]);
        select(&mut game, 10);
        game.dig();
        select(&mut game, 1);
        game.toggle_flag();
        select(&mut game, 10);
        game.dig();
        assert_eq!(game.state, GameState::GameOver);
    }

    #[test]
    fn clock_runs_from_the_first_dig_to_the_end() {
        let mut game = Minefield::new(MineSize::Small, 1);
        for _ in 0..600 {
            game.tick();
        }
        assert_eq!(game.seconds(), 0);
        game.dig();
        for _ in 0..120 {
            game.tick();
        }
        assert_eq!(game.seconds(), 2);
        game.state = GameState::Paused;
        for _ in 0..120 {
            game.tick();
        }
        assert_eq!(game.seconds(), 2);
    }

    #[test]
    fn paused_text_hides_the_field() {
        let mut game = Minefield::new(MineSize::Small, 1);
        game.dig();
        game.state = GameState::Paused;
        let text = game.grid_text();
        assert!(text[1..10].iter().all(|l| l == "?????????"));
    }
}
