//! Intrinsic (min-content and max-content) widths, measured without
//! laying boxes out.
//!
//! A content-sized box is given a width from these: a flex item's base
//! size is its max-content width and its automatic minimum size its
//! min-content width, intrinsic grid tracks use both as their bounds,
//! and floats, inline-blocks and `width: fit-content` boxes shrink to
//! fit between the two. Measuring by laying the box out and reading back
//! its extent made every nesting level lay its subtree out once more.
//! Here the widths are computed from the box tree directly and cached
//! per box for the duration of one layout pass, so nested containers
//! query each subtree once: layout cost stays linear in the tree size.
//!
//! A *layout pass* is one outermost layout call (see [`PassGuard`]);
//! cached values from an earlier pass are ignored, so a relayout after
//! a style or content change never sees stale widths.

use std::cell::Cell;

use super::block::{TextMeasurer, clamp_size, content_limit, establishes_bfc, is_out_of_flow};
use super::box_model::{BoxType, IntrinsicWidths, LayoutBox, MAX_LAYOUT_PX, ReplacedContent};
use super::inline::{for_each_word, inline_margins, replaced_used_size};
use super::text::{measure_space, web_font_of};
use crate::css::values::{
    BorderCollapse, BorderStyle, BoxSizing, Clear, ComputedStyle, Dimension, Display,
    FlexDirection, FlexWrap, Float, OverflowWrap, WhiteSpace, WordBreak,
};

thread_local! {
    /// Id of the current layout pass (bumped by each outermost entry).
    static PASS: Cell<u32> = const { Cell::new(0) };
    /// Nesting depth of layout entry points on this thread.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Marks a layout entry point. The outermost guard on the thread starts
/// a new layout pass, which invalidates every cached intrinsic width.
pub(crate) struct PassGuard;

impl PassGuard {
    pub(crate) fn enter() -> Self {
        DEPTH.with(|d| {
            if d.get() == 0 {
                PASS.with(|p| p.set(p.get().wrapping_add(1)));
            }
            d.set(d.get() + 1);
        });
        PassGuard
    }
}

impl Drop for PassGuard {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// How deep layouts that may lay their content out more than once nest.
const MAX_RETRY_DEPTH: u32 = 3;

thread_local! {
    static RETRY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Permission to lay a box out again when the size it got moves it: a
/// block beside floats, the items of a multi-line column. Each level of
/// that multiplies the work for what is inside, so only a few nest.
pub(crate) struct RetryGuard;

impl RetryGuard {
    pub(crate) fn enter() -> Option<Self> {
        let depth = RETRY_DEPTH.get();
        (depth < MAX_RETRY_DEPTH).then(|| {
            RETRY_DEPTH.set(depth + 1);
            Self
        })
    }
}

impl Drop for RetryGuard {
    fn drop(&mut self) {
        RETRY_DEPTH.set(RETRY_DEPTH.get() - 1);
    }
}

/// Id of the layout pass in progress, for values cached on a box that
/// only hold within it.
pub(crate) fn current_pass() -> u32 {
    PASS.with(Cell::get)
}

/// The intrinsic widths of `b`'s *content*, whatever its own `width`,
/// `min-width` and `max-width` say. Percentages resolve to `0` / `auto`,
/// as they do in intrinsic sizing.
pub(crate) fn content_widths(b: &mut LayoutBox, measurer: &dyn TextMeasurer) -> IntrinsicWidths {
    let _pass = PassGuard::enter();
    let pass = current_pass();
    if let Some((p, w)) = b.sizing.intrinsic
        && p == pass
    {
        return w;
    }
    // Finite, ordered bounds whatever the page declared, so callers can
    // subtract and divide them.
    let cap = |v: f32| {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(0.0, MAX_LAYOUT_PX)
        }
    };
    let w = compute_content_widths(b, measurer);
    let min = cap(w.min);
    let w = IntrinsicWidths {
        min,
        max: cap(w.max).max(min),
    };
    b.sizing.intrinsic = Some((pass, w));
    w
}

/// `b`'s min- and max-content contributions to its parent: its declared
/// width (or its content's intrinsic widths) within `min-width` /
/// `max-width`, plus its own padding, border and (non-auto) margins.
pub(crate) fn contribution(b: &mut LayoutBox, measurer: &dyn TextMeasurer) -> IntrinsicWidths {
    // (One with a node is an inline element as a flex item, with its style.)
    if matches!(b.box_type, BoxType::Anonymous) && b.node.is_none() {
        // Its style is a copy of its parent's, for the inherited half.
        return content_widths(b, measurer);
    }
    let edges = horizontal_edges(&b.style, false);
    let declared = match b.style.width {
        Dimension::Px(w) if b.style.box_sizing == BoxSizing::BorderBox => Some(w - edges),
        Dimension::Px(w) => Some(w),
        _ => None,
    };
    let mut w = match declared {
        Some(w) => IntrinsicWidths {
            min: w.max(0.0),
            max: w.max(0.0),
        },
        None => content_widths(b, measurer),
    };
    match b.style.width {
        Dimension::MinContent => w.max = w.min,
        Dimension::MaxContent => w.min = w.max,
        _ => {},
    }
    let min = content_limit(b.style.min_width, None, edges, &b.style);
    let max = content_limit(b.style.max_width, None, edges, &b.style);
    w.min = clamp_size(w.min, min, max);
    w.max = clamp_size(w.max, min, max);
    // An image sized in percentages shrinks with its container, so it
    // asks for no minimum (CSS Sizing 3 §5.2.2: `max-width: 100%`).
    if matches!(b.box_type, BoxType::Replaced(_))
        && (matches!(b.style.width, Dimension::Percent(_))
            || matches!(b.style.max_width, Dimension::Percent(_)))
    {
        w.min = min.unwrap_or(0.0);
    }
    let outer = horizontal_edges(&b.style, true);
    IntrinsicWidths {
        min: (w.min + outer).max(0.0),
        max: (w.max + outer).max(0.0),
    }
}

/// `min(max-content, max(min-content, available))`: the content width of
/// a shrink-to-fit box with `available` content-box space.
pub(crate) fn fit_content(b: &mut LayoutBox, available: f32, measurer: &dyn TextMeasurer) -> f32 {
    let w = content_widths(b, measurer);
    w.max.min(w.min.max(available))
}

fn compute_content_widths(b: &mut LayoutBox, measurer: &dyn TextMeasurer) -> IntrinsicWidths {
    match &b.box_type {
        BoxType::Replaced(r) => {
            let edges = (horizontal_edges(&b.style, false), 0.0);
            let w = replaced_used_size(r, &b.style, None, (None, None), edges).0;
            return IntrinsicWidths { min: w, max: w };
        },
        BoxType::Grid => return super::grid::intrinsic_widths(b, measurer),
        BoxType::TableWrapper => return super::table::intrinsic_widths(b, measurer),
        BoxType::Flex => return flex_widths(b, measurer),
        _ => {},
    }
    let style = &b.style;
    let mode = RunMode {
        nowrap: style.white_space == WhiteSpace::NoWrap,
        any_char: style.word_break == WordBreak::BreakAll
            || style.overflow_wrap == OverflowWrap::Anywhere,
    };
    if let Some(text) = &b.text {
        let mut lines = LineWidths::default();
        add_text(&mut lines, text, &b.style, mode, measurer);
        return lines.finish(mode);
    }
    let w = if !b.holds_inline_content() {
        block_flow_widths(b, measurer)
    } else {
        // Measure the original inline content, not the line fragments an
        // earlier layout left in `children`.
        let content = match b.inline_source.as_deref_mut() {
            Some(source) => source,
            None => &mut b.children,
        };
        let mut lines = LineWidths::default();
        add_inline_children(&mut lines, content, mode, measurer);
        lines.finish(mode)
    };
    if b.style.column_count > 1 {
        let n = b.style.column_count as f32;
        let gaps = b.style.column_gap * (n - 1.0);
        return IntrinsicWidths {
            min: w.min * n + gaps,
            max: w.max * n + gaps,
        };
    }
    w
}

/// Block children stack, so the widest one counts; floats sit side by
/// side, and beside the inline content or formatting context after them.
fn block_flow_widths(b: &mut LayoutBox, measurer: &dyn TextMeasurer) -> IntrinsicWidths {
    let mut out = IntrinsicWidths::default();
    // Total max-content width of the current row of floats, and whether
    // in-flow content has followed it (the next float starts a new row).
    let mut floats = 0.0f32;
    let mut row_closed = false;
    for c in in_flow(&mut b.children) {
        let w = contribution(c, measurer);
        out.min = out.min.max(w.min);
        if c.style.clear != Clear::None {
            floats = 0.0;
        }
        if c.style.float != Float::None {
            if row_closed {
                floats = 0.0;
                row_closed = false;
            }
            floats += w.max;
            out.max = out.max.max(floats);
        } else {
            let beside = matches!(c.box_type, BoxType::Anonymous) || establishes_bfc(&c.style);
            out.max = out.max.max(w.max + if beside { floats } else { 0.0 });
            row_closed = true;
        }
    }
    out
}

/// Row items add up (their minimums only when they cannot wrap); column
/// items stack.
fn flex_widths(b: &mut LayoutBox, measurer: &dyn TextMeasurer) -> IntrinsicWidths {
    let row = matches!(
        b.style.flex_direction,
        FlexDirection::Row | FlexDirection::RowReverse
    );
    let nowrap = b.style.flex_wrap == FlexWrap::NoWrap;
    let gap = b.style.gap;
    let mut sum = IntrinsicWidths::default();
    let mut widest = IntrinsicWidths::default();
    let mut n = 0usize;
    for c in in_flow(&mut b.children) {
        let w = contribution(c, measurer);
        sum.min += w.min;
        sum.max += w.max;
        widest.min = widest.min.max(w.min);
        widest.max = widest.max.max(w.max);
        n += 1;
    }
    let gaps = gap * n.saturating_sub(1) as f32;
    match (row, nowrap) {
        (true, true) => IntrinsicWidths {
            min: sum.min + gaps,
            max: sum.max + gaps,
        },
        (true, false) => IntrinsicWidths {
            min: widest.min,
            max: sum.max + gaps,
        },
        (false, _) => widest,
    }
}

/// In-flow children (absolutely positioned boxes take no space).
fn in_flow(children: &mut [LayoutBox]) -> impl Iterator<Item = &mut LayoutBox> {
    children.iter_mut().filter(|c| !is_out_of_flow(c))
}

/// How an inline formatting context may break its lines.
#[derive(Clone, Copy)]
struct RunMode {
    /// Only at forced breaks.
    nowrap: bool,
    /// Between any two characters.
    any_char: bool,
}

/// Widest line and widest unbreakable run of an inline formatting
/// context, built up run by run.
#[derive(Default)]
struct LineWidths {
    widest: f32,
    line: f32,
    /// Width of a collapsible space ending the current line (trimmed if
    /// the line ends there).
    trailing_space: f32,
    /// Widest run that a line cannot break in.
    unbreakable: f32,
    /// Width of the run the content so far ends in, and its text.
    run: f32,
    run_text: String,
    /// Edges of the elements that started since: they stay with what
    /// comes next.
    edges: f32,
}

impl LineWidths {
    /// Add a fragment `w` wide, of which `unbreakable` cannot be split
    /// or trimmed.
    fn push(&mut self, w: f32, unbreakable: f32, trailing_space: f32) {
        self.line += w;
        self.run = std::mem::take(&mut self.edges) + unbreakable;
        self.run_text.clear();
        self.unbreakable = self.unbreakable.max(self.run);
        self.trailing_space = trailing_space;
    }

    /// [`push`](Self::push) a word; one that starts a text node may go on
    /// from the one before (`<b>so</b>,`).
    fn push_text(&mut self, text: &str, starts: bool, sizes: (f32, f32, f32)) {
        let before = if starts && super::inline::text_is_glued(&self.run_text, text) {
            self.run
        } else {
            0.0
        };
        self.push(sizes.0, before + sizes.1, sizes.2);
        self.run_text.push_str(text);
    }

    /// Add the left edge of an inline element.
    fn open(&mut self, w: f32) {
        self.line += w;
        self.edges += w;
        self.unbreakable = self.unbreakable.max(self.edges);
        if w > 0.0 {
            self.trailing_space = 0.0;
        }
    }

    /// Add the right edge of an inline element.
    fn close(&mut self, w: f32) {
        self.line += w;
        self.run += w;
        self.unbreakable = self.unbreakable.max(self.run + self.edges);
        if w > 0.0 {
            self.trailing_space = 0.0;
        }
    }

    fn end_line(&mut self) {
        self.run_text.clear();
        self.widest = self.widest.max(self.line - self.trailing_space);
        self.line = 0.0;
        self.trailing_space = 0.0;
    }

    fn finish(mut self, mode: RunMode) -> IntrinsicWidths {
        self.end_line();
        let max = self.widest.max(0.0);
        IntrinsicWidths {
            min: if mode.nowrap {
                max
            } else {
                self.unbreakable.min(max)
            },
            max,
        }
    }
}

fn add_text(
    lines: &mut LineWidths,
    text: &str,
    style: &ComputedStyle,
    mode: RunMode,
    measurer: &dyn TextMeasurer,
) {
    let collapsible = !matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap);
    let space = measure_space(
        style.font_size,
        style.word_spacing,
        web_font_of(style),
        measurer,
    );
    let mut starts = true;
    for_each_word(text, style, measurer, |text, width, _| {
        let starts = std::mem::replace(&mut starts, false);
        if text == "\n" {
            lines.end_line();
            return;
        }
        let blank = text.trim().is_empty();
        let edge = |has: bool| if collapsible && has { space } else { 0.0 };
        // A collapsible space opening a line is removed by layout.
        let opens = lines.line == 0.0;
        let lead = edge(text.starts_with(' '));
        if opens && lead > 0.0 && blank {
            return;
        }
        let trail = if blank {
            0.0
        } else {
            edge(text.ends_with(' '))
        };
        let word = if mode.any_char {
            widest_char(&text, style, measurer)
        } else {
            width - lead - trail
        };
        let w = if opens {
            (width - lead).max(0.0)
        } else {
            width
        };
        let trimmed = if blank { edge(true) } else { trail };
        lines.push_text(&text, starts && !mode.any_char, (w, word, trimmed));
    });
}

fn widest_char(text: &str, style: &ComputedStyle, measurer: &dyn TextMeasurer) -> f32 {
    let mut buf = [0u8; 4];
    text.chars()
        .map(|c| {
            measurer.measure_text_font(
                c.encode_utf8(&mut buf),
                style.font_size as u16,
                web_font_of(style),
            )
        })
        .max()
        .unwrap_or(0) as f32
}

fn add_inline_children(
    lines: &mut LineWidths,
    children: &mut [LayoutBox],
    mode: RunMode,
    measurer: &dyn TextMeasurer,
) {
    for c in children {
        if c.is_block_level() && is_out_of_flow(c) {
            continue;
        }
        if c.style.float != Float::None {
            // Sits beside the line it occurs in.
            let w = contribution(c, measurer);
            lines.push(w.max, w.min, lines.trailing_space);
            continue;
        }
        match &c.box_type {
            BoxType::Inline => {
                if let Some(text) = &c.text {
                    add_text(lines, text, &c.style, mode, measurer);
                } else {
                    let (left, right) = inline_sides(&c.style);
                    lines.open(left);
                    add_inline_children(lines, &mut c.children, mode, measurer);
                    lines.close(right);
                }
            },
            BoxType::Replaced(ReplacedContent::LineBreak) => lines.end_line(),
            BoxType::Replaced(_) => {
                let w = contribution(c, measurer);
                lines.push(w.max, w.min, 0.0);
            },
            _ if c.is_inline_container() => {
                let w = contribution(c, measurer);
                lines.push(w.max, w.min, 0.0);
            },
            BoxType::InlineBlock => {
                let w = contribution(c, measurer);
                lines.push(w.max, w.min, 0.0);
            },
            _ => {
                // A block inside inline content sits on its own line.
                lines.end_line();
                let w = contribution(c, measurer);
                lines.push(w.max, w.min, 0.0);
                lines.end_line();
            },
        }
    }
}

/// Left and right margin, border and padding of an inline element;
/// percentages count as `0`.
fn inline_sides(s: &ComputedStyle) -> (f32, f32) {
    let margins = inline_margins(s);
    let side = |style, border, pct: Option<f32>, padding| {
        let border = if style == BorderStyle::None {
            0.0
        } else {
            border
        };
        border + if pct.is_some() { 0.0 } else { padding }
    };
    (
        margins.left
            + side(
                s.border_left_style,
                s.border_left_width,
                s.padding_left_pct,
                s.padding_left,
            ),
        margins.right
            + side(
                s.border_right_style,
                s.border_right_width,
                s.padding_right_pct,
                s.padding_right,
            ),
    )
}

/// Padding + border (+ non-auto margins when `margins`) on the inline
/// axis, from the style; percentages count as `0`.
pub(crate) fn horizontal_edges(s: &ComputedStyle, margins: bool) -> f32 {
    let in_cells = s.display == Display::Table && s.border_collapse == BorderCollapse::Collapse;
    let pct = |pct: Option<f32>, v: f32| if pct.is_some() { 0.0 } else { v };
    let border = |style: BorderStyle, w: f32| if style == BorderStyle::None { 0.0 } else { w };
    let mut e = pct(s.padding_left_pct, s.padding_left)
        + pct(s.padding_right_pct, s.padding_right)
        + border(s.border_left_style, s.border_left_width)
        + border(s.border_right_style, s.border_right_width);
    if in_cells {
        // (Its cells have the borders, and it has no padding.)
        e = 0.0;
    }
    if margins {
        if !s.margin_left_auto {
            e += pct(s.margin_left_pct, s.margin_left);
        }
        if !s.margin_right_auto {
            e += pct(s.margin_right_pct, s.margin_right);
        }
    }
    e
}
