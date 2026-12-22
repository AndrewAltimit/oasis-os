//! CSS 2.1 float layout.
//!
//! Implements `float: left`, `float: right`, and `clear: left/right/both`.
//! The float context tracks active floats and provides available-width
//! queries for inline layout. Inline content wraps around floated boxes
//! by querying the float context for the left offset and available width
//! at each vertical position.

use super::box_model::Rect;
use crate::css::values::Clear;

// -------------------------------------------------------------------
// FloatSide
// -------------------------------------------------------------------

/// Whether a float is placed on the left or right side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatSide {
    Left,
    Right,
}

// -------------------------------------------------------------------
// ClearSide
// -------------------------------------------------------------------

/// Which side(s) to clear past when resolving `clear`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearSide {
    Left,
    Right,
    Both,
}

impl ClearSide {
    /// The sides a `clear` value clears; `None` for `clear: none`.
    pub fn of(clear: Clear) -> Option<Self> {
        match clear {
            Clear::None => None,
            Clear::Left => Some(Self::Left),
            Clear::Right => Some(Self::Right),
            Clear::Both => Some(Self::Both),
        }
    }
}

// -------------------------------------------------------------------
// FloatBox
// -------------------------------------------------------------------

/// A floated box with its side and positioned rectangle.
///
/// The `rect` describes the margin box of the float in the coordinate
/// space of its block formatting context.
#[derive(Debug, Clone)]
pub struct FloatBox {
    /// The positioned rectangle of the float (margin box).
    pub rect: Rect,
}

// -------------------------------------------------------------------
// FloatContext
// -------------------------------------------------------------------

/// The floats of one block formatting context.
///
/// Every block in the context shares it (CSS 2.1 §9.5): a float pushed
/// by one block narrows the lines of the paragraphs after it, whichever
/// block they are in. Coordinates are therefore those of the layout tree
/// under the context's root; each query names the containing block (its
/// content box's left edge and width) it is made for.
///
/// Left floats are anchored to the left edge of their containing block
/// and stack rightward. Right floats are anchored to its right edge
/// and stack leftward. Inline content queries this context to find
/// the usable horizontal band at any given vertical position.
#[derive(Debug, Default)]
pub struct FloatContext {
    /// All active left floats, ordered by placement.
    left_floats: Vec<FloatBox>,
    /// All active right floats, ordered by placement.
    right_floats: Vec<FloatBox>,
    /// Top edge of the most recently placed float (either side).
    last_top: Option<f32>,
    /// Bottom edge of the lowest float.
    bottom: Option<f32>,
    /// The line limit of the box that establishes the context, when it
    /// has one.
    pub(super) clamp: Option<LineClamp>,
}

/// Progress of a `line-clamp` through the lines of its box, which may be
/// spread over nested blocks.
#[derive(Debug, Clone, Copy)]
pub(super) struct LineClamp {
    /// Lines that may still be shown.
    pub left: u32,
    /// Whether the last line shown ends in an ellipsis although its own
    /// paragraph ends there: found out by an earlier layout that ran into
    /// more lines after it.
    pub force_ellipsis: bool,
    /// Bottom edge of the last line shown, once `left` is 0.
    pub bottom: f32,
    /// Whether lines were left out.
    pub overflowed: bool,
    /// Whether the ellipsis is in place.
    pub ellipsized: bool,
}

impl LineClamp {
    pub fn new(lines: u32) -> Self {
        Self {
            left: lines,
            force_ellipsis: false,
            bottom: 0.0,
            overflowed: false,
            ellipsized: false,
        }
    }
}

/// Slack when testing whether a box fits beside floats, for widths that
/// add up to the containing block only before rounding (`33.33%` x 3).
pub(super) const FIT_EPSILON: f32 = 0.05;

impl FloatContext {
    /// Create an empty float context with no active floats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Place a float at the given vertical position within a containing
    /// block whose content box starts at `containing_left` and is
    /// `containing_width` wide.
    ///
    /// The float is positioned as far to its side as possible without
    /// overlapping existing floats at the same vertical band. Returns
    /// the positioned [`FloatBox`].
    ///
    /// # Arguments
    ///
    /// * `side` -- left or right float
    /// * `width` -- the margin-box width of the float
    /// * `height` -- the margin-box height of the float
    /// * `y` -- the top edge of the line where the float appears
    /// * `containing_left`, `containing_width` -- the containing block
    pub fn place_float(
        &mut self,
        side: FloatSide,
        width: f32,
        height: f32,
        y: f32,
        containing_left: f32,
        containing_width: f32,
    ) -> FloatBox {
        let containing_right = containing_left + containing_width;
        // Find the y position where the float can actually fit.
        // It must be at or below `y` and, per CSS 2.1 §9.5.1 rule 5,
        // not above an earlier float's top; and there must be enough
        // horizontal room between existing floats. (Starting each
        // search back at `y` also re-walked every earlier float: 5000
        // full-width floats took ~1e10 steps.)
        let start_y = self.last_top.map_or(y, |top| y.max(top));
        let placed_y =
            self.find_y_for_float(width, height, start_y, containing_left, containing_right);
        self.last_top = Some(placed_y);
        let bottom = placed_y + height;
        self.bottom = Some(self.bottom.map_or(bottom, |b| b.max(bottom)));

        let rect = match side {
            FloatSide::Left => {
                let left_edge = self.left_edge_at(placed_y, height, containing_left);
                Rect::new(left_edge, placed_y, width, height)
            },
            FloatSide::Right => {
                let right_edge = self.right_edge_at(placed_y, height, containing_right);
                let x = right_edge - width;
                Rect::new(x, placed_y, width, height)
            },
        };

        let float_box = FloatBox { rect };

        match side {
            FloatSide::Left => self.left_floats.push(float_box.clone()),
            FloatSide::Right => {
                self.right_floats.push(float_box.clone());
            },
        }

        float_box
    }

    /// The `(left, right)` edges between which content of the containing
    /// block `[left, right)` fits beside the floats overlapping the
    /// vertical band `[y, y + height)`. `right` may be below `left`.
    pub fn band(&self, y: f32, height: f32, left: f32, right: f32) -> (f32, f32) {
        if !self.bottom().is_some_and(|b| b > y) {
            return (left, right);
        }
        (
            self.left_edge_at(y, height, left),
            self.right_edge_at(y, height, right),
        )
    }

    /// The highest bottom edge below `y` of a float overlapping the band
    /// `[y, y + height)`: the next position where the band can get wider.
    pub fn next_clear_y_after(&self, y: f32, height: f32) -> Option<f32> {
        self.left_floats
            .iter()
            .chain(self.right_floats.iter())
            .filter(|f| overlaps_band(f, y, y + height))
            .map(|f| f.rect.y + f.rect.height)
            .reduce(f32::min)
    }

    /// Bottom edge of the lowest float; `None` without floats.
    pub fn bottom(&self) -> Option<f32> {
        self.bottom
    }

    /// Get the y position below all floats on the specified side(s).
    ///
    /// Used to implement `clear: left|right|both`. The returned y is
    /// at the bottom edge of the lowest relevant float (`f32::MIN` when
    /// there is none).
    pub fn clear_y(&self, clear: ClearSide) -> f32 {
        let lowest = |floats: &[FloatBox]| {
            floats
                .iter()
                .map(|f| f.rect.y + f.rect.height)
                .fold(f32::MIN, f32::max)
        };
        match clear {
            ClearSide::Left => lowest(&self.left_floats),
            ClearSide::Right => lowest(&self.right_floats),
            ClearSide::Both => lowest(&self.left_floats).max(lowest(&self.right_floats)),
        }
    }

    /// The leftmost x at or after `left` where inline content can start
    /// at the vertical band `[y, y + height)`, considering left floats.
    fn left_edge_at(&self, y: f32, height: f32, left: f32) -> f32 {
        self.left_floats
            .iter()
            .filter(|f| overlaps_band(f, y, y + height))
            .map(|f| f.rect.x + f.rect.width)
            .fold(left, f32::max)
    }

    /// The rightmost x at or before `right` where inline content can end
    /// at the vertical band `[y, y + height)`, considering right floats.
    fn right_edge_at(&self, y: f32, height: f32, right: f32) -> f32 {
        self.right_floats
            .iter()
            .filter(|f| overlaps_band(f, y, y + height))
            .map(|f| f.rect.x)
            .fold(right, f32::min)
    }

    /// Find a y position at or below `start_y` where a float of the
    /// given dimensions can fit without exceeding the containing
    /// block.
    ///
    /// Each step moves below another float for good (`last_top` keeps
    /// later floats from starting higher), so the steps of all floats
    /// together are bounded by their number.
    fn find_y_for_float(
        &self,
        width: f32,
        height: f32,
        start_y: f32,
        containing_left: f32,
        containing_right: f32,
    ) -> f32 {
        let mut y = start_y;
        loop {
            let left = self.left_edge_at(y, height, containing_left);
            let right = self.right_edge_at(y, height, containing_right);
            if right - left >= width - FIT_EPSILON {
                return y;
            }
            match self.next_clear_y_after(y, height) {
                Some(next) if next > y => y = next,
                // No more floats to clear; place here regardless.
                _ => return y,
            }
        }
    }
}

/// Check whether a float's vertical extent overlaps the band
/// `[band_top, band_bottom)`.
fn overlaps_band(float_box: &FloatBox, band_top: f32, band_bottom: f32) -> bool {
    let float_top = float_box.rect.y;
    let float_bottom = float_box.rect.y + float_box.rect.height;
    float_top < band_bottom && float_bottom > band_top
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const CONTAINING_WIDTH: f32 = 480.0;
    const LINE_HEIGHT: f32 = 20.0;

    /// `(left offset, available width)` of a line at `y`.
    fn available(ctx: &FloatContext, y: f32) -> (f32, f32) {
        let (left, right) = ctx.band(y, LINE_HEIGHT, 0.0, CONTAINING_WIDTH);
        (left, right - left)
    }

    #[test]
    fn empty_context_full_width_available() {
        let ctx = FloatContext::new();
        let (offset, width) = available(&ctx, 0.0);
        assert_eq!(offset, 0.0);
        assert_eq!(width, CONTAINING_WIDTH);
    }

    /// Regression: each float searched from the line top, re-walking
    /// every earlier float (and allowing a later float above an earlier
    /// one, against CSS 2.1 §9.5.1 rule 5). Full-width floats now stack
    /// in linear-ish time.
    #[test]
    fn stacked_full_width_floats_place_quickly_and_in_order() {
        let mut ctx = FloatContext::new();
        let start = std::time::Instant::now();
        let mut last_y = -1.0;
        for _ in 0..5000 {
            let fb = ctx.place_float(
                FloatSide::Left,
                CONTAINING_WIDTH,
                1.0,
                0.0,
                0.0,
                CONTAINING_WIDTH,
            );
            assert!(fb.rect.y > last_y);
            last_y = fb.rect.y;
        }
        assert_eq!(last_y, 4999.0);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        // A narrow float after a tall one may not rise above its top.
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Left, 400.0, 10.0, 0.0, 0.0, CONTAINING_WIDTH);
        let fb = ctx.place_float(FloatSide::Right, 10.0, 10.0, 0.0, 0.0, CONTAINING_WIDTH);
        assert!(fb.rect.y >= 50.0, "{}", fb.rect.y);
    }

    #[test]
    fn place_left_float() {
        let mut ctx = FloatContext::new();
        let fb = ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        assert_eq!(fb.rect.x, 0.0);
        assert_eq!(fb.rect.y, 0.0);
        assert_eq!(fb.rect.width, 100.0);
        assert_eq!(fb.rect.height, 50.0);
    }

    #[test]
    fn place_right_float() {
        let mut ctx = FloatContext::new();
        let fb = ctx.place_float(FloatSide::Right, 120.0, 40.0, 0.0, 0.0, CONTAINING_WIDTH);
        // Right float: x = containing_width - width = 480 - 120 = 360
        assert_eq!(fb.rect.x, 360.0);
        assert_eq!(fb.rect.y, 0.0);
        assert_eq!(fb.rect.width, 120.0);
        assert_eq!(fb.rect.height, 40.0);
    }

    #[test]
    fn available_width_with_left_float() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);

        // Within the float's vertical extent (y=0..50), the left
        // offset should be 100 and available width 380.
        let (offset, width) = available(&ctx, 10.0);
        assert_eq!(offset, 100.0);
        assert_eq!(width, 380.0);

        // Below the float (y=60), full width is available again.
        let (offset, width) = available(&ctx, 60.0);
        assert_eq!(offset, 0.0);
        assert_eq!(width, CONTAINING_WIDTH);
    }

    #[test]
    fn available_width_with_both_floats() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Right, 80.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);

        // Left offset = 100 (right edge of left float).
        // Right edge = 480 - 80 = 400 (left edge of right float).
        // Available = 400 - 100 = 300.
        let (offset, width) = available(&ctx, 10.0);
        assert_eq!(offset, 100.0);
        assert_eq!(width, 300.0);
    }

    #[test]
    fn clear_left_moves_below_left_floats() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Left, 80.0, 30.0, 10.0, 0.0, CONTAINING_WIDTH);

        // The bottom of the tallest left float: max(0+50, 10+30) = 50.
        let y = ctx.clear_y(ClearSide::Left);
        assert_eq!(y, 50.0);
    }

    #[test]
    fn clear_both_moves_below_all_floats() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Right, 80.0, 80.0, 0.0, 0.0, CONTAINING_WIDTH);

        // Left bottom = 50, right bottom = 80, clear both = 80.
        let y = ctx.clear_y(ClearSide::Both);
        assert_eq!(y, 80.0);
    }

    #[test]
    fn multiple_left_floats_stack_horizontally() {
        let mut ctx = FloatContext::new();
        let f1 = ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        let f2 = ctx.place_float(FloatSide::Left, 80.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);

        // First float at x=0, second float should start at x=100
        // (right edge of first float).
        assert_eq!(f1.rect.x, 0.0);
        assert_eq!(f2.rect.x, 100.0);
        assert_eq!(f2.rect.width, 80.0);

        // Available width should account for both floats:
        // 480 - 100 - 80 = 300.
        let (offset, width) = available(&ctx, 10.0);
        assert_eq!(offset, 180.0); // 100 + 80
        assert_eq!(width, 300.0);
    }

    /// Floats of a nested block anchor to that block's edges, and
    /// narrow only the part of another block they reach into.
    #[test]
    fn floats_use_their_own_containing_block() {
        let mut ctx = FloatContext::new();
        let l = ctx.place_float(FloatSide::Left, 50.0, 40.0, 0.0, 100.0, 200.0);
        assert_eq!(l.rect.x, 100.0);
        let r = ctx.place_float(FloatSide::Right, 50.0, 40.0, 0.0, 100.0, 200.0);
        assert_eq!(r.rect.x, 250.0);
        assert_eq!(ctx.band(0.0, 10.0, 0.0, 480.0), (150.0, 250.0));
        assert_eq!(ctx.band(0.0, 10.0, 200.0, 220.0), (200.0, 220.0));
        assert_eq!(ctx.band(40.0, 10.0, 0.0, 480.0), (0.0, 480.0));
    }

    /// A float drops only as far as needed: below the shorter of two
    /// floats when that makes room, not below both.
    #[test]
    fn float_drops_below_the_first_float_that_makes_room() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 100.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Right, 300.0, 20.0, 0.0, 0.0, CONTAINING_WIDTH);
        let fb = ctx.place_float(FloatSide::Left, 200.0, 10.0, 0.0, 0.0, CONTAINING_WIDTH);
        assert_eq!((fb.rect.x, fb.rect.y), (100.0, 20.0));
    }

    #[test]
    fn clear_right_only_considers_right_floats() {
        let mut ctx = FloatContext::new();
        ctx.place_float(FloatSide::Left, 100.0, 50.0, 0.0, 0.0, CONTAINING_WIDTH);
        ctx.place_float(FloatSide::Right, 80.0, 30.0, 0.0, 0.0, CONTAINING_WIDTH);

        let y = ctx.clear_y(ClearSide::Right);
        // Only right floats: bottom = 30.
        assert_eq!(y, 30.0);
    }

    #[test]
    fn float_drops_below_when_no_room() {
        let mut ctx = FloatContext::new();
        // Place a wide left float that takes most of the width.
        ctx.place_float(FloatSide::Left, 400.0, 30.0, 0.0, 0.0, CONTAINING_WIDTH);

        // Try to place another left float of width 200. There is
        // only 80px remaining (480 - 400), so it should drop below
        // the first float to y=30.
        let fb = ctx.place_float(FloatSide::Left, 200.0, 25.0, 0.0, 0.0, CONTAINING_WIDTH);
        assert_eq!(fb.rect.y, 30.0);
        assert_eq!(fb.rect.x, 0.0);
    }

    #[test]
    fn overlaps_band_function() {
        let fb = FloatBox {
            rect: Rect::new(0.0, 10.0, 50.0, 20.0),
        };
        // Band fully overlaps.
        assert!(overlaps_band(&fb, 10.0, 30.0));
        // Band partially overlaps (bottom edge).
        assert!(overlaps_band(&fb, 25.0, 40.0));
        // Band partially overlaps (top edge).
        assert!(overlaps_band(&fb, 0.0, 15.0));
        // Band does not overlap (entirely below).
        assert!(!overlaps_band(&fb, 30.0, 50.0));
        // Band does not overlap (entirely above).
        assert!(!overlaps_band(&fb, 0.0, 10.0));
    }
}
