//! Persistent best results of every game (`.games.toml`).

/// Best result per game. `0` means "none yet"; for the games where less is
/// better (moves, seconds) a recorded result is never 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HighScores {
    /// Snake: most food eaten.
    pub snake: u32,
    /// Brickfall: most points.
    pub brickfall: u32,
    /// 2048: most points.
    pub twenty48: u32,
    /// Memory Match: fewest moves.
    pub memory_moves: u32,
    /// Sliding Puzzle: fewest moves.
    pub puzzle_moves: u32,
    /// Minefield: fewest seconds, per [`MineSize`](crate::MineSize).
    pub minefield_secs: [u32; 3],
}

/// The smaller recorded value (`0` = not recorded).
fn fewest(a: u32, b: u32) -> u32 {
    match (a, b) {
        (0, v) | (v, 0) => v,
        (a, b) => a.min(b),
    }
}

impl HighScores {
    /// The better result of each game.
    #[must_use]
    pub fn best_of(self, other: Self) -> Self {
        let mut minefield_secs = self.minefield_secs;
        for (mine, theirs) in minefield_secs.iter_mut().zip(other.minefield_secs) {
            *mine = fewest(*mine, theirs);
        }
        Self {
            snake: self.snake.max(other.snake),
            brickfall: self.brickfall.max(other.brickfall),
            twenty48: self.twenty48.max(other.twenty48),
            memory_moves: fewest(self.memory_moves, other.memory_moves),
            puzzle_moves: fewest(self.puzzle_moves, other.puzzle_moves),
            minefield_secs,
        }
    }

    /// The field stored as `key` under `[section]`.
    fn slot(&mut self, section: &str, key: &str) -> Option<&mut u32> {
        match (section, key) {
            ("[snake]", "high_score") => Some(&mut self.snake),
            ("[brickfall]", "high_score") => Some(&mut self.brickfall),
            ("[2048]", "high_score") => Some(&mut self.twenty48),
            ("[memory]", "best_moves") => Some(&mut self.memory_moves),
            ("[puzzle]", "best_moves") => Some(&mut self.puzzle_moves),
            ("[minefield]", "best_small_secs") => Some(&mut self.minefield_secs[0]),
            ("[minefield]", "best_medium_secs") => Some(&mut self.minefield_secs[1]),
            ("[minefield]", "best_large_secs") => Some(&mut self.minefield_secs[2]),
            _ => None,
        }
    }

    /// Parse the table. Hand-rolled for the flat `key = integer` lines it
    /// holds; anything unknown or malformed is skipped.
    pub fn parse(text: &str) -> Self {
        let mut scores = Self::default();
        let mut section = "";
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                section = line;
            } else if let Some((key, value)) = line.split_once('=')
                && let Some(slot) = scores.slot(section, key.trim())
                && let Ok(n) = value.trim().parse()
            {
                *slot = n;
            }
        }
        scores
    }

    /// Serialize the table.
    pub fn format(&self) -> String {
        let [small, medium, large] = self.minefield_secs;
        format!(
            "# OASIS_OS games high scores (0 = none yet)\n\n\
             [snake]\nhigh_score = {}\n\n\
             [brickfall]\nhigh_score = {}\n\n\
             [2048]\nhigh_score = {}\n\n\
             [memory]\nbest_moves = {}\n\n\
             [puzzle]\nbest_moves = {}\n\n\
             [minefield]\nbest_small_secs = {small}\nbest_medium_secs = {medium}\n\
             best_large_secs = {large}\n",
            self.snake, self.brickfall, self.twenty48, self.memory_moves, self.puzzle_moves,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: HighScores = HighScores {
        snake: 42,
        brickfall: 9001,
        twenty48: 5120,
        memory_moves: 11,
        puzzle_moves: 77,
        minefield_secs: [30, 0, 250],
    };

    #[test]
    fn table_round_trips() {
        assert_eq!(HighScores::parse(&FULL.format()), FULL);
    }

    #[test]
    fn files_from_before_the_other_games_still_load() {
        let old = "# OASIS_OS games high scores\n\n[snake]\nhigh_score = 7\n";
        let want = HighScores {
            snake: 7,
            ..HighScores::default()
        };
        assert_eq!(HighScores::parse(old), want);
    }

    #[test]
    fn junk_is_skipped() {
        for text in [
            "",
            "[snake]\nhigh_score = x",
            "[snake]\nhigh_score = -1",
            "[snake]\nhigh_score = 99999999999",
            "[other]\nhigh_score = 9",
            "high_score = 9",
            "[snake\nhigh_score = 9",
        ] {
            assert_eq!(HighScores::parse(text), HighScores::default(), "{text:?}");
        }
    }

    #[test]
    fn best_of_maximizes_points_and_minimizes_moves_and_time() {
        let other = HighScores {
            snake: 50,
            brickfall: 10,
            twenty48: 6000,
            memory_moves: 9,
            puzzle_moves: 0,
            minefield_secs: [31, 80, 200],
        };
        let want = HighScores {
            snake: 50,
            brickfall: 9001,
            twenty48: 6000,
            memory_moves: 9,
            puzzle_moves: 77,
            minefield_secs: [30, 80, 200],
        };
        assert_eq!(FULL.best_of(other), want);
        assert_eq!(other.best_of(FULL), want);
    }
}
