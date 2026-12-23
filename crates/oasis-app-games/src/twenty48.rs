//! 2048: slide all tiles at once, equal neighbours merge and double.

use crate::common::{Direction, GameState};
use crate::prng::random_range;

/// Side of the board in cells.
pub const SIDE: usize = 4;
/// Exponent of the tile that wins (2^11 = 2048).
const WIN_EXP: u8 = 11;
/// 60 Hz steps a move is animated for.
pub(crate) const SLIDE_STEPS: u32 = 7;

/// The 2048 board.
#[derive(Debug, Clone)]
pub struct Twenty48 {
    /// Exponents row by row: 0 = empty, 1 = "2", 2 = "4", ...
    pub(crate) cells: [u8; SIDE * SIDE],
    pub(crate) score: u32,
    pub(crate) high_score: u32,
    pub(crate) moves: u32,
    pub(crate) state: GameState,
    /// The player went on after winning; the win is not announced again.
    kept_going: bool,
    /// What the last move moved, for the animation: `(from, to, exponent)`
    /// with the exponent before merging.
    pub(crate) slides: Vec<(usize, usize, u8)>,
    /// Cell the last move put a new tile on.
    pub(crate) spawned: Option<usize>,
    /// Animation steps left of the last move.
    pub(crate) anim_steps: u32,
    rng_state: u64,
}

/// Cell `i` of line `line`, counted from the side the tiles slide to.
fn cell(dir: Direction, line: usize, i: usize) -> usize {
    let far = SIDE - 1 - i;
    match dir {
        Direction::Left => line * SIDE + i,
        Direction::Right => line * SIDE + far,
        Direction::Up => i * SIDE + line,
        Direction::Down => far * SIDE + line,
    }
}

impl Twenty48 {
    /// Start a game with two tiles; the seed fixes every tile to come.
    pub fn new(seed: u64) -> Self {
        let mut game = Self {
            cells: [0; SIDE * SIDE],
            score: 0,
            high_score: 0,
            moves: 0,
            state: GameState::Playing,
            kept_going: false,
            slides: Vec::new(),
            spawned: None,
            anim_steps: 0,
            rng_state: seed,
        };
        game.spawn();
        game.spawn();
        game.spawned = None;
        game
    }

    /// Start over. The score reached so far still counts for the best one.
    pub fn reset(&mut self, seed: u64) {
        self.bank_score();
        *self = Self {
            high_score: self.high_score,
            ..Self::new(seed)
        };
    }

    /// Raise the best score to the current one.
    pub(crate) fn bank_score(&mut self) {
        self.high_score = self.high_score.max(self.score);
    }

    /// Put a 2 (or, one time in ten, a 4) on a random free cell.
    fn spawn(&mut self) {
        let free: Vec<usize> = (0..self.cells.len())
            .filter(|&i| self.cells[i] == 0)
            .collect();
        if free.is_empty() {
            return;
        }
        let at = free[random_range(&mut self.rng_state, free.len() as u64) as usize];
        self.cells[at] = if random_range(&mut self.rng_state, 10) == 0 {
            2
        } else {
            1
        };
        self.spawned = Some(at);
    }

    /// Slide everything toward `dir`. Returns `false`, changing nothing,
    /// when no tile can move that way.
    pub fn slide(&mut self, dir: Direction) -> bool {
        if self.state != GameState::Playing {
            return false;
        }
        let mut cells = [0u8; SIDE * SIDE];
        let mut slides = Vec::new();
        let mut gained = 0u32;
        for line in 0..SIDE {
            let mut next = 0;
            // Whether the tile last placed may still take a partner: each
            // tile merges once per move.
            let mut open = false;
            for i in 0..SIDE {
                let from = cell(dir, line, i);
                let exp = self.cells[from];
                if exp == 0 {
                    continue;
                }
                if open && cells[cell(dir, line, next - 1)] == exp {
                    let to = cell(dir, line, next - 1);
                    cells[to] = exp + 1;
                    gained = gained.saturating_add(1 << (u32::from(exp) + 1).min(31));
                    slides.push((from, to, exp));
                    open = false;
                } else {
                    let to = cell(dir, line, next);
                    cells[to] = exp;
                    slides.push((from, to, exp));
                    next += 1;
                    open = true;
                }
            }
        }
        if cells == self.cells {
            return false;
        }
        self.cells = cells;
        self.slides = slides;
        self.anim_steps = SLIDE_STEPS;
        self.score = self.score.saturating_add(gained);
        self.moves += 1;
        self.spawn();
        if !self.kept_going && self.cells.iter().any(|&e| e >= WIN_EXP) {
            self.state = GameState::Won;
        } else if !self.can_move() {
            self.state = GameState::GameOver;
        }
        true
    }

    /// Whether any move is left: a free cell or two equal neighbours.
    pub fn can_move(&self) -> bool {
        (0..self.cells.len()).any(|i| {
            let exp = self.cells[i];
            exp == 0
                || (i % SIDE + 1 < SIDE && self.cells[i + 1] == exp)
                || (i + SIDE < self.cells.len() && self.cells[i + SIDE] == exp)
        })
    }

    /// Play on after reaching 2048.
    pub fn keep_going(&mut self) {
        if self.state == GameState::Won {
            self.kept_going = true;
            self.state = if self.can_move() {
                GameState::Playing
            } else {
                GameState::GameOver
            };
        }
    }

    /// Points scored so far: the sum of every merged tile.
    pub fn score(&self) -> u32 {
        self.score
    }

    /// The highest tile on the board.
    pub fn top_tile(&self) -> u32 {
        self.cells.iter().max().map_or(0, |&exp| tile_value(exp))
    }

    /// Advance the animation one 60 Hz step.
    pub fn tick(&mut self) {
        self.anim_steps = self.anim_steps.saturating_sub(1);
    }

    /// The board as text.
    pub fn grid_text(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "2048 - Score: {}  High: {}",
            self.score,
            self.high_score.max(self.score)
        )];
        for row in self.cells.chunks(SIDE) {
            lines.push(
                row.iter()
                    .map(|&exp| match exp {
                        0 => "     .".to_string(),
                        exp => format!("{:>6}", tile_value(exp)),
                    })
                    .collect(),
            );
        }
        lines.push(match self.state {
            GameState::Won => "2048! Start: Keep going  Select: New game".into(),
            GameState::GameOver => "GAME OVER - Select: Restart".into(),
            _ => "D-pad: Slide all tiles".into(),
        });
        lines
    }
}

/// The number on a tile (0 for an empty cell).
pub(crate) fn tile_value(exp: u8) -> u32 {
    if exp == 0 { 0 } else { 1 << exp.min(31) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(cells: [u8; 16]) -> Twenty48 {
        Twenty48 {
            cells,
            ..Twenty48::new(1)
        }
    }

    /// Slide and return the board without the tile the move added.
    fn slid(cells: [u8; 16], dir: Direction) -> ([u8; 16], u32) {
        let mut game = board(cells);
        assert!(game.slide(dir));
        let mut after = game.cells;
        after[game.spawned.expect("a new tile")] = 0;
        (after, game.score)
    }

    #[test]
    fn starts_with_two_tiles_of_two_or_four() {
        for seed in 0..200 {
            let game = Twenty48::new(seed);
            let tiles: Vec<u8> = game.cells.into_iter().filter(|&e| e != 0).collect();
            assert_eq!(tiles.len(), 2, "seed {seed}");
            assert!(tiles.iter().all(|e| (1..=2).contains(e)));
        }
    }

    #[test]
    fn every_tile_merges_once_per_move_nearest_the_wall_first() {
        #[rustfmt::skip]
        let cells = [
            1, 1, 1, 1,
            1, 1, 1, 0,
            1, 1, 2, 0,
            0, 3, 0, 3,
        ];
        #[rustfmt::skip]
        let left = [
            2, 2, 0, 0,
            2, 1, 0, 0,
            2, 2, 0, 0, // not one 8
            4, 0, 0, 0,
        ];
        assert_eq!(slid(cells, Direction::Left), (left, 4 + 4 + 4 + 4 + 16));
        #[rustfmt::skip]
        let right = [
            0, 0, 2, 2,
            0, 0, 1, 2,
            0, 0, 2, 2,
            0, 0, 0, 4,
        ];
        assert_eq!(slid(cells, Direction::Right).0, right);
    }

    #[test]
    fn columns_slide_up_and_down() {
        #[rustfmt::skip]
        let cells = [
            1, 0, 0, 3,
            1, 0, 0, 0,
            1, 2, 0, 0,
            0, 0, 0, 3,
        ];
        #[rustfmt::skip]
        let up = [
            2, 2, 0, 4,
            1, 0, 0, 0,
            0, 0, 0, 0,
            0, 0, 0, 0,
        ];
        #[rustfmt::skip]
        let down = [
            0, 0, 0, 0,
            0, 0, 0, 0,
            1, 0, 0, 0,
            2, 2, 0, 4,
        ];
        assert_eq!(slid(cells, Direction::Up).0, up);
        assert_eq!(slid(cells, Direction::Down).0, down);
    }

    #[test]
    fn a_move_that_moves_nothing_adds_no_tile() {
        let mut game = board([1, 2, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let before = game.cells;
        assert!(!game.slide(Direction::Left));
        assert_eq!((game.cells, game.moves, game.score), (before, 0, 0));
    }

    #[test]
    fn reaching_2048_wins_once_and_can_be_played_on() {
        let mut game = board([10, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(game.slide(Direction::Left));
        assert_eq!(game.state, GameState::Won);
        assert_eq!((game.top_tile(), game.score), (2048, 2048));
        assert!(!game.slide(Direction::Right), "waits for the player");
        game.keep_going();
        assert_eq!(game.state, GameState::Playing);
        assert!(game.slide(Direction::Right));
        assert_eq!(game.state, GameState::Playing, "announced once");
    }

    #[test]
    fn a_full_board_without_equal_neighbours_ends_the_game() {
        // One slide left: it fills the only gap with a 2 or a 4, and no
        // neighbour of that corner is one.
        let mut game = board([5, 6, 7, 8, 6, 7, 8, 9, 7, 8, 9, 10, 0, 8, 9, 3]);
        assert!(game.slide(Direction::Left));
        assert!(!game.can_move());
        assert_eq!(game.state, GameState::GameOver);
        // Full, but with a pair left, goes on.
        assert!(board([5, 6, 7, 8, 6, 7, 8, 9, 7, 8, 9, 10, 8, 9, 3, 3]).can_move());
    }

    #[test]
    fn the_animation_covers_every_tile() {
        let mut game = board([0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5]);
        game.slide(Direction::Left);
        let mut slides = game.slides.clone();
        slides.sort_unstable();
        assert_eq!(slides, [(1, 0, 1), (3, 0, 1), (15, 12, 5)]);
        for _ in 0..SLIDE_STEPS {
            assert!(game.anim_steps > 0);
            game.tick();
        }
        assert_eq!(game.anim_steps, 0);
    }

    #[test]
    fn random_play_keeps_the_sum_and_always_ends() {
        let dirs = [
            Direction::Left,
            Direction::Down,
            Direction::Right,
            Direction::Up,
        ];
        for seed in 0..50 {
            let mut game = Twenty48::new(seed);
            let mut rng = seed ^ 0xABCD;
            let sum = |g: &Twenty48| g.cells.iter().map(|&e| tile_value(e)).sum::<u32>();
            for _ in 0..200_000 {
                let before = sum(&game);
                if game.slide(dirs[random_range(&mut rng, 4) as usize]) {
                    // A merge keeps the sum; the new tile adds 2 or 4.
                    assert!([2, 4].contains(&(sum(&game) - before)));
                }
                game.keep_going();
                if game.state == GameState::GameOver {
                    break;
                }
            }
            assert_eq!(game.state, GameState::GameOver, "seed {seed}");
            assert!(!game.can_move());
        }
    }
}
