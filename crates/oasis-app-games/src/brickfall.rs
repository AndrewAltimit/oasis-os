//! Brickfall: a falling-block puzzle.
//!
//! Bricks of three and four cells drop into a 9x16 well; full rows are
//! cleared. The well and the nine-brick set (two short bricks next to the
//! four-cell ones) are sized for a 272-pixel-high screen, where a taller
//! well would leave cells too small to read.

use crate::common::GameState;
use crate::prng::random_range;

/// Well width in cells.
pub const WELL_W: usize = 9;
/// Well height in cells.
pub const WELL_H: usize = 16;
/// Number of different bricks.
pub const BRICK_KINDS: usize = 9;

/// Rows cleared per level.
const ROWS_PER_LEVEL: u32 = 8;
/// 60 Hz steps per fallen row at each level (the last one repeats).
const FALL_STEPS: [u32; 13] = [48, 40, 33, 27, 22, 18, 15, 12, 10, 8, 6, 5, 4];
/// Steps a landed brick can still be moved before it locks.
const LOCK_STEPS: u32 = 30;
/// Moves / turns of a landed brick that restart the lock delay, per row it
/// reaches: enough to slide it anywhere, not to hold it up forever.
const MAX_LOCK_RESETS: u32 = 12;
/// Steps full rows stay highlighted before they collapse.
const FLASH_STEPS: u32 = 14;

/// Bounding-box size and cells of each brick, unrotated.
const BRICKS: [(i32, &[(i32, i32)]); BRICK_KINDS] = [
    (3, &[(0, 1), (1, 1), (2, 1)]),
    (2, &[(0, 0), (0, 1), (1, 1)]),
    (4, &[(0, 1), (1, 1), (2, 1), (3, 1)]),
    (2, &[(0, 0), (1, 0), (0, 1), (1, 1)]),
    (3, &[(1, 0), (0, 1), (1, 1), (2, 1)]),
    (3, &[(1, 0), (2, 0), (0, 1), (1, 1)]),
    (3, &[(0, 0), (1, 0), (1, 1), (2, 1)]),
    (3, &[(2, 0), (0, 1), (1, 1), (2, 1)]),
    (3, &[(0, 0), (0, 1), (1, 1), (2, 1)]),
];

/// Cells of an unrotated brick, for the preview.
pub(crate) fn brick_cells(kind: usize) -> &'static [(i32, i32)] {
    BRICKS[kind].1
}

/// The falling brick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Brick {
    pub(crate) kind: usize,
    /// Clockwise quarter turns, 0-3.
    turns: u8,
    /// Bounding-box origin; may lie outside the well.
    x: i32,
    y: i32,
}

impl Brick {
    /// Well cells the brick covers.
    pub(crate) fn cells(self) -> impl Iterator<Item = (i32, i32)> {
        let (n, cells) = BRICKS[self.kind];
        cells.iter().map(move |&(mut x, mut y)| {
            for _ in 0..self.turns {
                (x, y) = (n - 1 - y, x);
            }
            (self.x + x, self.y + y)
        })
    }

    fn moved(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
}

/// Falling-block puzzle.
#[derive(Debug, Clone)]
pub struct Brickfall {
    /// Locked cells: 0 = empty, else brick kind + 1.
    pub(crate) well: [[u8; WELL_W]; WELL_H],
    /// The falling brick (`None` while full rows flash and after the end).
    pub(crate) brick: Option<Brick>,
    pub(crate) next: usize,
    /// Kinds left to deal before the bag is refilled.
    bag: Vec<usize>,
    pub(crate) score: u32,
    pub(crate) high_score: u32,
    pub(crate) rows: u32,
    pub(crate) state: GameState,
    fall_steps: u32,
    lock_steps: u32,
    lock_resets: u32,
    /// Lowest `y` the brick has reached.
    lowest: i32,
    /// Full rows waiting to collapse, top to bottom.
    pub(crate) flashing: Vec<usize>,
    flash_steps: u32,
    rng_state: u64,
}

impl Brickfall {
    /// Start a game; the seed fixes the brick sequence.
    pub fn new(seed: u64) -> Self {
        let mut game = Self {
            well: [[0; WELL_W]; WELL_H],
            brick: None,
            next: 0,
            bag: Vec::new(),
            score: 0,
            high_score: 0,
            rows: 0,
            state: GameState::Playing,
            fall_steps: 0,
            lock_steps: 0,
            lock_resets: 0,
            lowest: 0,
            flashing: Vec::new(),
            flash_steps: 0,
            rng_state: seed,
        };
        game.next = game.deal();
        game.spawn();
        game
    }

    /// Start over with a new brick sequence. The score reached so far still
    /// counts for the high score.
    pub fn reset(&mut self, seed: u64) {
        self.bank_score();
        *self = Self {
            high_score: self.high_score,
            ..Self::new(seed)
        };
    }

    /// Current level, from 1.
    pub fn level(&self) -> u32 {
        self.rows / ROWS_PER_LEVEL + 1
    }

    /// Raise the high score to the current score.
    pub(crate) fn bank_score(&mut self) {
        self.high_score = self.high_score.max(self.score);
    }

    /// Next kind from the shuffled bag (every kind once per bag, so no
    /// brick stays away for long).
    fn deal(&mut self) -> usize {
        if self.bag.is_empty() {
            self.bag.extend(0..BRICK_KINDS);
        }
        let i = random_range(&mut self.rng_state, self.bag.len() as u64) as usize;
        self.bag.swap_remove(i)
    }

    /// Drop the next brick in at the top; a blocked entry ends the game.
    fn spawn(&mut self) {
        let kind = self.next;
        self.next = self.deal();
        let (n, cells) = BRICKS[kind];
        let top = cells.iter().map(|c| c.1).min().unwrap_or(0);
        let brick = Brick {
            kind,
            turns: 0,
            x: (WELL_W as i32 - n) / 2,
            y: -top,
        };
        self.fall_steps = 0;
        self.lock_steps = 0;
        self.lock_resets = 0;
        self.lowest = brick.y;
        if self.fits(brick) {
            self.brick = Some(brick);
        } else {
            self.brick = None;
            self.state = GameState::GameOver;
            self.bank_score();
        }
    }

    /// Whether every cell of `brick` is free. Above the rim is free.
    fn fits(&self, brick: Brick) -> bool {
        brick.cells().all(|(x, y)| {
            (0..WELL_W as i32).contains(&x)
                && y < WELL_H as i32
                && (y < 0 || self.well[y as usize][x as usize] == 0)
        })
    }

    /// Advance one 60 Hz step.
    pub fn tick(&mut self) {
        if self.state != GameState::Playing {
            return;
        }
        if self.flash_steps > 0 {
            self.flash_steps -= 1;
            if self.flash_steps == 0 {
                self.collapse();
                self.spawn();
            }
            return;
        }
        let Some(brick) = self.brick else {
            return;
        };
        if !self.fits(brick.moved(0, 1)) {
            self.lock_steps += 1;
            if self.lock_steps >= LOCK_STEPS {
                self.lock(brick);
            }
            return;
        }
        self.fall_steps += 1;
        let level = (self.level() as usize - 1).min(FALL_STEPS.len() - 1);
        if self.fall_steps >= FALL_STEPS[level] {
            self.descend(brick);
        }
    }

    /// Move the brick one row down (the caller checked that it fits).
    fn descend(&mut self, brick: Brick) {
        let brick = brick.moved(0, 1);
        self.brick = Some(brick);
        self.fall_steps = 0;
        if brick.y > self.lowest {
            self.lowest = brick.y;
            self.lock_steps = 0;
            self.lock_resets = 0;
        }
    }

    /// The brick a player may steer right now.
    fn steerable(&self) -> Option<Brick> {
        self.brick.filter(|_| self.state == GameState::Playing)
    }

    /// Put the brick at `to` if it fits there.
    fn place(&mut self, to: Brick) -> bool {
        if !self.fits(to) {
            return false;
        }
        self.brick = Some(to);
        if self.lock_steps > 0 && self.lock_resets < MAX_LOCK_RESETS {
            self.lock_steps = 0;
            self.lock_resets += 1;
        }
        true
    }

    /// Shift the brick one column. Returns whether it moved.
    pub fn shift(&mut self, dx: i32) -> bool {
        self.steerable()
            .is_some_and(|b| self.place(b.moved(dx.signum(), 0)))
    }

    /// Turn the brick a quarter, nudging it off walls and neighbours.
    pub fn turn(&mut self, clockwise: bool) -> bool {
        let Some(brick) = self.steerable() else {
            return false;
        };
        let turned = Brick {
            turns: (brick.turns + if clockwise { 1 } else { 3 }) % 4,
            ..brick
        };
        [(0, 0), (-1, 0), (1, 0), (0, -1), (-2, 0), (2, 0)]
            .iter()
            .any(|&(dx, dy)| self.place(turned.moved(dx, dy)))
    }

    /// Slide the brick toward well column `col` as far as it gets.
    pub fn slide_to(&mut self, col: i32) {
        while let Some(brick) = self.steerable() {
            let (lo, hi) = brick
                .cells()
                .fold((i32::MAX, i32::MIN), |(lo, hi), (x, _)| {
                    (lo.min(x), hi.max(x))
                });
            let center = (lo + hi) / 2;
            if center == col || !self.shift(col - center) {
                return;
            }
        }
    }

    /// Pull the brick one row down (1 point). Does nothing once landed.
    pub fn soft_drop(&mut self) {
        if let Some(brick) = self.steerable()
            && self.fits(brick.moved(0, 1))
        {
            self.descend(brick);
            self.score += 1;
        }
    }

    /// Where the falling brick would land.
    pub(crate) fn landing(&self) -> Option<Brick> {
        let mut brick = self.brick?;
        while self.fits(brick.moved(0, 1)) {
            brick = brick.moved(0, 1);
        }
        Some(brick)
    }

    /// Drop the brick to the floor and lock it (2 points per row).
    pub fn hard_drop(&mut self) {
        if let (Some(from), Some(to)) = (self.steerable(), self.landing()) {
            self.score += 2 * (to.y - from.y) as u32;
            self.lock(to);
        }
    }

    /// Fix the brick into the well and score the rows it fills.
    fn lock(&mut self, brick: Brick) {
        self.brick = None;
        let mut above_rim = false;
        for (x, y) in brick.cells() {
            if y < 0 {
                above_rim = true;
            } else {
                self.well[y as usize][x as usize] = brick.kind as u8 + 1;
            }
        }
        if above_rim {
            self.state = GameState::GameOver;
            self.bank_score();
            return;
        }
        self.flashing = (0..WELL_H)
            .filter(|&y| self.well[y].iter().all(|&c| c != 0))
            .collect();
        if self.flashing.is_empty() {
            self.spawn();
        } else {
            let points = [100, 300, 500, 800][self.flashing.len().min(4) - 1];
            self.score += points * self.level();
            self.rows += self.flashing.len() as u32;
            self.flash_steps = FLASH_STEPS;
        }
    }

    /// Remove the flashing rows and let everything above them fall.
    fn collapse(&mut self) {
        for row in std::mem::take(&mut self.flashing) {
            self.well[..=row].rotate_right(1);
            self.well[0] = [0; WELL_W];
        }
    }

    /// The well as text: `#` locked, `@` falling, `=` clearing.
    pub fn grid_text(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Brickfall - Score: {}  High: {}  Level: {}  Rows: {}  Next: {}",
            self.score,
            self.high_score.max(self.score),
            self.level(),
            self.rows,
            self.next
        )];
        let falling: Vec<_> = self.brick.into_iter().flat_map(Brick::cells).collect();
        for (y, row) in self.well.iter().enumerate() {
            lines.push(
                row.iter()
                    .enumerate()
                    .map(|(x, &cell)| {
                        if self.flashing.contains(&y) {
                            '='
                        } else if falling.contains(&(x as i32, y as i32)) {
                            '@'
                        } else if cell != 0 {
                            '#'
                        } else {
                            '.'
                        }
                    })
                    .collect(),
            );
        }
        lines.push(
            match self.state {
                GameState::Playing => "Left/Right: Move  Up: Turn  Confirm: Drop",
                GameState::Paused => "PAUSED - Start to resume",
                GameState::GameOver | GameState::Won => "GAME OVER - Select: Restart",
            }
            .into(),
        );
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(game: &mut Brickfall, n: u32) {
        for _ in 0..n {
            game.tick();
        }
    }

    fn with_brick(kind: usize) -> Brickfall {
        let mut game = Brickfall::new(1);
        game.next = kind;
        game.spawn();
        game
    }

    fn cells(game: &Brickfall) -> Vec<(i32, i32)> {
        let mut c: Vec<_> = game.brick.unwrap().cells().collect();
        c.sort_unstable();
        c
    }

    #[test]
    fn same_seed_deals_the_same_bricks() {
        let deal = |seed| {
            let mut game = Brickfall::new(seed);
            (0..30).map(|_| game.deal()).collect::<Vec<_>>()
        };
        assert_eq!(deal(5), deal(5));
        assert_ne!(deal(5), deal(6));
    }

    #[test]
    fn every_bag_holds_every_brick_once() {
        let mut game = Brickfall::new(3);
        game.bag.clear();
        for _ in 0..5 {
            let mut bag: Vec<_> = (0..BRICK_KINDS).map(|_| game.deal()).collect();
            bag.sort_unstable();
            assert_eq!(bag, (0..BRICK_KINDS).collect::<Vec<_>>());
        }
    }

    #[test]
    fn four_turns_restore_every_brick() {
        for kind in 0..BRICK_KINDS {
            for clockwise in [true, false] {
                let mut game = with_brick(kind);
                game.soft_drop();
                game.soft_drop();
                let start = cells(&game);
                for _ in 0..4 {
                    assert!(game.turn(clockwise));
                }
                assert_eq!(cells(&game), start, "kind {kind}");
            }
        }
    }

    #[test]
    fn opposite_turns_cancel_and_walls_nudge_the_brick() {
        let mut game = with_brick(2);
        steps(&mut game, 200);
        assert!(game.turn(true) && game.turn(false));
        // Upright against the left wall, the bar still turns flat.
        assert!(game.turn(true));
        while game.shift(-1) {}
        assert!(game.turn(true), "kicked off the wall");
        assert!(cells(&game).iter().all(|c| (0..9).contains(&c.0)));
    }

    #[test]
    fn gravity_speeds_up_with_the_level() {
        let mut slow = with_brick(3);
        let y = slow.brick.unwrap().y;
        steps(&mut slow, FALL_STEPS[0] - 1);
        assert_eq!(slow.brick.unwrap().y, y);
        steps(&mut slow, 1);
        assert_eq!(slow.brick.unwrap().y, y + 1);

        let mut fast = with_brick(3);
        fast.rows = ROWS_PER_LEVEL * 100;
        steps(&mut fast, FALL_STEPS[12]);
        assert_eq!(fast.brick.unwrap().y, y + 1);
    }

    #[test]
    fn landed_brick_locks_after_the_delay_and_cannot_stall_forever() {
        let mut game = with_brick(3);
        while game.fits(game.brick.unwrap().moved(0, 1)) {
            game.soft_drop();
        }
        steps(&mut game, LOCK_STEPS - 1);
        assert!(game.well.iter().flatten().all(|&c| c == 0));
        // A move restarts the delay, but only so often.
        let mut waited = 0;
        while game.well.iter().flatten().all(|&c| c == 0) {
            game.shift(if waited % 2 == 0 { 1 } else { -1 });
            game.tick();
            waited += 1;
            assert!(waited < 1000, "wiggling holds the brick up forever");
        }
        assert!(waited > LOCK_STEPS, "a move restarted the delay");
    }

    #[test]
    fn full_rows_flash_collapse_and_score() {
        let mut game = with_brick(3);
        // Two full rows but for the square's columns, plus a marker above.
        for y in [14, 15] {
            game.well[y] = [1; WELL_W];
            game.well[y][3] = 0;
            game.well[y][4] = 0;
        }
        game.well[13][0] = 5;
        assert_eq!(cells(&game), [(3, 0), (3, 1), (4, 0), (4, 1)]);
        game.hard_drop();
        assert_eq!(game.flashing, [14, 15]);
        assert_eq!(game.score, 2 * 14 + 300);
        assert_eq!(game.rows, 2);
        assert!(game.brick.is_none());
        game.hard_drop(); // Nothing to drop while the rows flash.
        steps(&mut game, FLASH_STEPS);
        assert!(game.brick.is_some());
        assert_eq!(game.well[15], [5, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(game.well.iter().flatten().filter(|&&c| c != 0).count(), 1);
    }

    #[test]
    fn stacking_to_the_rim_ends_the_game_and_banks_the_score() {
        let mut game = Brickfall::new(9);
        for _ in 0..200 {
            game.hard_drop();
            steps(&mut game, FLASH_STEPS);
        }
        assert_eq!(game.state, GameState::GameOver);
        assert!(game.score > 0);
        assert_eq!(game.high_score, game.score);
        let before = game.grid_text();
        game.hard_drop();
        game.soft_drop();
        assert!(!game.shift(1) && !game.turn(true));
        steps(&mut game, 500);
        assert_eq!(game.grid_text(), before, "nothing moves after the end");

        let high = game.high_score;
        game.reset(10);
        assert_eq!((game.score, game.high_score), (0, high));
        assert_eq!(game.state, GameState::Playing);
    }

    #[test]
    fn slide_to_stops_at_walls_and_bricks() {
        let mut game = with_brick(3);
        game.slide_to(0);
        assert_eq!(cells(&game)[0].0, 0);
        game.slide_to(99);
        assert_eq!(cells(&game)[3].0, WELL_W as i32 - 1);
        let mut game = with_brick(3);
        game.well[0][6] = 1;
        game.slide_to(8);
        assert_eq!(cells(&game)[3].0, 5, "blocked by the locked cell");
    }
}
