//! Inline-level layout algorithm.
//!
//! Implements CSS 2.1 inline formatting context (IFC) layout. Inline
//! boxes flow horizontally and wrap into line boxes when the available
//! width is exhausted.

use super::block::{
    TextMeasurer, clamp_size, content_limit, is_out_of_flow, layout_block, layout_shrink_to_fit,
    place_float, place_out_of_flow, resolve_edge_sizes,
};
use super::box_model::*;
use super::float::{ClearSide, FloatContext, LineClamp};
use super::text::{
    apply_text_transform, collapse_whitespace, detect_direction, measure_space, measure_word,
    replace_unrenderable, split_into_words,
};
use crate::css::values::{
    Clear, ComputedStyle, Display, Float, OverflowWrap, SharedStyle, TextAlign, TextDirection,
    TextWrap, VerticalAlign, WhiteSpace, WordBreak,
};
use crate::html::dom::NodeId;

// -------------------------------------------------------------------
// Public entry point
// -------------------------------------------------------------------

/// Layout inline children of an anonymous or block box into line
/// boxes, then position fragments and update the parent's content
/// height. `floats` are those of the block formatting context the
/// parent is in: lines beside them are shortened, and floats among the
/// inline content join them.
pub fn layout_inline(
    parent: &mut LayoutBox,
    floats: &mut FloatContext,
    measurer: &dyn TextMeasurer,
) {
    // Collect all inline fragments from the original inline content
    // (kept across layouts: `children` becomes line fragments below).
    let source = match parent.inline_source.take() {
        Some(source) => *source,
        None => std::mem::take(&mut parent.children),
    };
    let available_width = parent.dimensions.content.width;
    let fragments = collect_inline_fragments(&source, available_width, measurer);
    parent.inline_source = Some(Box::new(source));
    layout_fragments(parent, fragments, floats, measurer);
}

/// The part of [`layout_inline`] after the inline-blocks have been laid
/// out: out of line so its several KB of locals are off the stack while
/// that recurses, once per nested inline-block.
#[inline(never)]
fn layout_fragments(
    parent: &mut LayoutBox,
    fragments: Vec<InlineFragment>,
    floats: &mut FloatContext,
    measurer: &dyn TextMeasurer,
) {
    let mut clamp = floats.clamp;
    let available_width = parent.dimensions.content.width;
    let text_align = parent.style.text_align;

    // Resolve `TextDirection::Auto` by detecting the dominant
    // direction from the first text fragment's content.
    let direction = if parent.style.direction == TextDirection::Auto {
        let sample = fragments.iter().find_map(|f| {
            if let InlineFragment::Text { text, .. } = f
                && !text.is_empty()
                && text != "\n"
            {
                return Some(text.as_str());
            }
            None
        });
        sample.map_or(TextDirection::Ltr, detect_direction)
    } else {
        parent.style.direction
    };

    // Break fragments into line boxes.
    // Reserve roughly (content width / line width) lines to reduce Vec
    // reallocations, but never more than one per fragment: a hostile
    // `font-size` / `letter-spacing` makes the width ratio astronomical
    // (it once asked for 69 GB up front).
    let estimated_lines = if available_width > 0.0 {
        let total_frag_width: f32 = fragments.iter().map(InlineFragment::width).sum();
        ((total_frag_width / available_width) as usize)
            .saturating_add(1)
            .min(fragments.len() + 1)
    } else {
        1
    };
    let nowrap = parent.style.white_space == WhiteSpace::NoWrap;
    let break_all = parent.style.word_break == WordBreak::BreakAll;
    let break_word = parent.style.overflow_wrap == OverflowWrap::BreakWord
        || parent.style.overflow_wrap == OverflowWrap::Anywhere;

    // Balancing breaks the same fragments again. (An inline-block only
    // counts with its size there, so its content is not copied.)
    let unbroken: Vec<InlineFragment> = if parent.style.text_wrap == TextWrap::Balance && !nowrap {
        let on_lines = |f: &&InlineFragment| !matches!(f, InlineFragment::OutOfFlow { .. });
        let light = |f: &InlineFragment| match f {
            InlineFragment::InlineBox { layout_box } => InlineFragment::InlineBox {
                layout_box: Box::new(layout_box.clone_childless()),
            },
            other => other.clone(),
        };
        fragments.iter().filter(on_lines).map(light).collect()
    } else {
        Vec::new()
    };
    let mut breaker = LineBreaker::new(parent, floats, estimated_lines, measurer);
    for fragment in fragments {
        let fragment = match fragment {
            InlineFragment::OutOfFlow { layout_box } => {
                breaker.add_out_of_flow(layout_box);
                continue;
            },
            on_line => on_line,
        };
        // Check for line break fragments (<br> or "\n" in pre mode).
        if is_forced_break(&fragment) {
            // Push current line (even if empty, to create blank lines
            // for consecutive <br>s).
            breaker.break_line();
            if let InlineFragment::ReplacedInline { style, .. } = fragment {
                breaker.clear_floats(style.clear);
            }
            continue;
        }

        // white-space: nowrap -- force-add without breaking.
        if nowrap {
            breaker.make_room(&fragment);
            breaker.line.push(fragment);
            continue;
        }

        // word-break: break-all — always break at character boundaries.
        if break_all {
            breaker.add_pieces(&fragment);
            continue;
        }

        // overflow-wrap: break-word / anywhere -- a word wider than a
        // whole line is split, starting on a line of its own.
        if break_word && fragment.width() > breaker.width {
            if !breaker.line.is_empty() {
                breaker.break_line();
            }
            breaker.add_pieces(&fragment);
            continue;
        }

        breaker.add(fragment);
    }
    let beside_floats = breaker.beside_floats;
    let (mut lines, out_of_flow) = breaker.finish();

    // CSS 2.1 §16.6.1: strip spaces at line boundaries.
    for line in &mut lines {
        trim_line_boundary_spaces(line, measurer);
    }

    // Soft-hyphen resolution: for every non-last line whose last
    // fragment has `soft_hyphen == true`, append a visible "-" and
    // widen the fragment accordingly.
    let line_count = lines.len();
    for (i, line) in lines.iter_mut().enumerate() {
        if i >= line_count - 1 {
            break; // last line: no hyphen needed
        }
        if let Some(InlineFragment::Text {
            text,
            width,
            style,
            soft_hyphen,
            ..
        }) = line.fragments.last_mut()
            && *soft_hyphen
        {
            let hyphen_w = measurer.measure_text_font(
                "-",
                style.font_size as u16,
                super::text::web_font_of(style),
            ) as f32;
            text.push('-');
            *width += hyphen_w;
            *soft_hyphen = false; // consumed
        }
    }

    let mut balanced = false;
    // text-wrap: balance — re-break lines with a narrower width so that
    // line widths are as even as possible. Uses binary search for the
    // narrowest width that still produces the same number of lines.
    if parent.style.text_wrap == TextWrap::Balance && lines.len() >= 2 && !nowrap && !beside_floats
    {
        let target_count = lines.len();
        // Binary search: find the narrowest width that still fits in
        // `target_count` lines.
        let max_line_w: f32 = lines.iter().map(|l| l.used_width()).fold(0.0_f32, f32::max);
        if max_line_w > 0.0 {
            let mut lo = max_line_w / target_count as f32;
            let mut hi = available_width;
            for _ in 0..10 {
                let mid = (lo + hi) / 2.0;
                let test_lines = rebreak_fragments(&unbroken, mid, measurer).len();
                if test_lines <= target_count {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            // Re-break at the found width.
            let balanced_w = hi;
            if balanced_w < available_width * 0.99 {
                let mut new_lines = rebreak_fragments(&unbroken, balanced_w, measurer);
                for line in &mut new_lines {
                    trim_line_boundary_spaces(line, measurer);
                }
                let mut boxes =
                    lines
                        .into_iter()
                        .flat_map(|l| l.fragments)
                        .filter_map(|f| match f {
                            InlineFragment::InlineBox { layout_box } => Some(layout_box),
                            _ => None,
                        });
                for fragment in new_lines.iter_mut().flat_map(|l| &mut l.fragments) {
                    if let InlineFragment::InlineBox { layout_box } = fragment
                        && let Some(whole) = boxes.next()
                    {
                        *layout_box = whole;
                    }
                }
                lines = new_lines;
                balanced = true;
            }
        }
    }

    // text-wrap: pretty — avoid orphans by pulling the last word of the
    // penultimate line onto the last line when the last line is very short.
    if parent.style.text_wrap == TextWrap::Pretty && lines.len() >= 2 && !nowrap && !beside_floats {
        let last_idx = lines.len() - 1;
        let last_w = lines[last_idx].used_width();
        let prev_w = lines[last_idx - 1].used_width();
        // If the last line is less than 20% of the available width and
        // the penultimate line is more than 60%, try to rebalance.
        if last_w < available_width * 0.20 && prev_w > available_width * 0.60 {
            // Move the last fragment from the penultimate line to the
            // last line (simple heuristic). Prepend a space to the moved
            // fragment since trim_line_boundary_spaces already stripped
            // inter-word whitespace at line edges.
            if let Some(mut frag) = lines[last_idx - 1].fragments.pop() {
                if let InlineFragment::Text {
                    ref mut text,
                    ref mut width,
                    ref style,
                    ..
                } = frag
                    && !text.ends_with(' ')
                    && !text.ends_with('\n')
                {
                    text.push(' ');
                    let sw = measure_space(
                        style.font_size,
                        style.word_spacing,
                        super::text::web_font_of(style),
                        measurer,
                    );
                    *width += sw;
                }
                // Remove the penultimate line if it's now empty to avoid
                // a phantom blank line in vertical layout.
                if lines[last_idx - 1].fragments.is_empty() {
                    lines.remove(last_idx - 1);
                }
                let last_idx = lines.len() - 1;
                lines[last_idx].fragments.insert(0, frag);
            }
        }
    }

    if let Some(clamp) = &mut clamp {
        clamp_lines(&mut lines, clamp, &parent.style, measurer);
    }

    // Position line boxes vertically and apply text alignment.
    let mut cursor_y = parent.dimensions.content.y;
    let last_line_idx = lines.len().saturating_sub(1);

    // Track (line, line_y) pairs for child reconstruction.
    let mut line_positions: Vec<f32> = Vec::with_capacity(lines.len());

    for (i, line) in lines.iter_mut().enumerate() {
        line.height = line.used_height(parent.style.line_height);
        // Baseline: bitmap font ascender is ~75% of em square.
        line.baseline = line.height * 0.75;

        // Position fragments horizontally.
        // (Balanced lines are positioned in the full width, so centred
        // text stays centred in the box.)
        let is_last_line = i == last_line_idx;
        let (line_avail, line_offset) = if balanced {
            (available_width, 0.0)
        } else {
            (line.width, line.offset)
        };
        position_fragments_on_line(
            line,
            line_avail,
            text_align,
            is_last_line,
            parent.dimensions.content.x + line_offset,
            direction,
        );

        // Lines below a float they did not fit beside leave a gap.
        cursor_y = cursor_y.max(line.min_y);
        line_positions.push(cursor_y);
        cursor_y += line.height;
    }

    // Store the lines' fragments back as children (flattened).
    parent.children = lines_to_children(lines, &line_positions);
    parent.children.extend(out_of_flow);
    if let Some(clamp) = &mut clamp
        && !line_positions.is_empty()
    {
        clamp.bottom = cursor_y;
    }
    floats.clamp = clamp;

    // Update parent height.
    parent.dimensions.content.height = cursor_y - parent.dimensions.content.y;
}

// -------------------------------------------------------------------
// Line breaking
// -------------------------------------------------------------------

fn is_forced_break(fragment: &InlineFragment) -> bool {
    match fragment {
        InlineFragment::ReplacedInline { replaced, .. } => {
            matches!(replaced, ReplacedContent::LineBreak)
        },
        InlineFragment::Text { text, .. } => text == "\n",
        InlineFragment::InlineBox { .. } | InlineFragment::OutOfFlow { .. } => false,
    }
}

fn is_float(b: &LayoutBox) -> bool {
    b.style.float != Float::None
}

/// Keep the lines a `line-clamp` has left and end the last one shown in
/// an ellipsis when lines after it are dropped.
fn clamp_lines(
    lines: &mut Vec<LineBox>,
    clamp: &mut LineClamp,
    style: &ComputedStyle,
    measurer: &dyn TextMeasurer,
) {
    let shown = lines.len().min(clamp.left as usize);
    let dropped = shown < lines.len();
    lines.truncate(shown);
    clamp.overflowed |= dropped;
    clamp.left -= shown as u32;
    if clamp.left == 0
        && (dropped || clamp.force_ellipsis)
        && let Some(last) = lines.last_mut()
    {
        ellipsize_line(last, style, measurer);
        clamp.ellipsized = true;
    }
}

/// End `line` in an ellipsis in the block's own `style`, dropping as much
/// text from its end as that takes.
fn ellipsize_line(line: &mut LineBox, style: &ComputedStyle, measurer: &dyn TextMeasurer) {
    const ELLIPSIS: &str = "\u{2026}";
    let web_font = super::text::web_font_of(style);
    let ellipsis_w = measurer.measure_text_font(ELLIPSIS, style.font_size as u16, web_font) as f32;
    let mut used = line.used_width();
    while used + ellipsis_w > line.width
        && let Some(last) = line.fragments.last_mut()
    {
        let before = last.width();
        if let InlineFragment::Text {
            text, width, style, ..
        } = last
        {
            let measure = |s: &str| {
                measure_word(
                    s,
                    style.font_size,
                    style.letter_spacing,
                    super::text::web_font_of(style),
                    measurer,
                )
            };
            // The longest prefix that leaves room (its width grows with
            // its length).
            let room = line.width - ellipsis_w - (used - before);
            let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            let fitting = ends.partition_point(|&end| measure(&text[..end]) <= room);
            let end = fitting.checked_sub(1).map_or(0, |i| ends[i]);
            text.truncate(text[..end].trim_end().len());
            if !text.is_empty() {
                *width = measure(text);
                break;
            }
        }
        used -= before;
        line.fragments.pop();
    }
    line.push(InlineFragment::Text {
        text: ELLIPSIS.to_string(),
        x: 0.0,
        width: ellipsis_w,
        style: SharedStyle::from(ComputedStyle {
            display: Display::Inline,
            ..ComputedStyle::inherit(style)
        }),
        node: None,
        link: None,
        style_node: None,
        soft_hyphen: false,
    });
}

/// The collapsible spaces a text fragment starts and ends with, which a
/// line drops at its edges.
fn edge_spaces(fragment: &InlineFragment, measurer: &dyn TextMeasurer) -> (f32, f32) {
    let InlineFragment::Text { text, style, .. } = fragment else {
        return (0.0, 0.0);
    };
    let (lead, trail) = (text.starts_with(' '), text.ends_with(' '));
    if !(lead || trail) || matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap) {
        return (0.0, 0.0);
    }
    let space = measure_space(
        style.font_size,
        style.word_spacing,
        super::text::web_font_of(style),
        measurer,
    );
    (
        if lead { space } else { 0.0 },
        if trail { space } else { 0.0 },
    )
}

/// Fills line boxes with fragments, each line as wide as the floats
/// beside it leave.
struct LineBreaker<'a> {
    floats: &'a mut FloatContext,
    /// Whether any float reaches the lines (skips the float queries).
    has_floats: bool,
    measurer: &'a dyn TextMeasurer,
    /// Content box of the parent.
    left: f32,
    width: f32,
    /// Height of a line without taller content.
    strut: f32,
    /// Top of the current line.
    y: f32,
    /// Height of the band the current line's width was taken from.
    band_height: f32,
    /// `text-indent`, consumed by the first line.
    indent: f32,
    /// Whether a float narrowed any line.
    beside_floats: bool,
    line: LineBox,
    lines: Vec<LineBox>,
    /// Boxes that wait for the current line to end: floats that did not
    /// fit beside it and absolutely positioned blocks.
    pending: Vec<LayoutBox>,
    /// Placed floats and absolutely positioned blocks.
    out_of_flow: Vec<LayoutBox>,
}

impl<'a> LineBreaker<'a> {
    fn new(
        parent: &LayoutBox,
        floats: &'a mut FloatContext,
        capacity: usize,
        measurer: &'a dyn TextMeasurer,
    ) -> Self {
        let content = parent.dimensions.content;
        let mut b = Self {
            has_floats: floats.bottom().is_some_and(|b| b > content.y),
            floats,
            measurer,
            left: content.x,
            width: content.width,
            strut: parent.style.line_height,
            y: content.y,
            band_height: 0.0,
            indent: parent.style.text_indent,
            beside_floats: false,
            line: LineBox::new(content.width),
            lines: Vec::with_capacity(capacity),
            pending: Vec::new(),
            out_of_flow: Vec::new(),
        };
        b.fit_band(b.strut);
        b
    }

    /// Set the current line's offset and width from the floats beside
    /// the band `height` tall at its top.
    fn fit_band(&mut self, height: f32) {
        self.band_height = height.max(1.0);
        let right = self.left + self.width;
        let (l, r) = if self.has_floats {
            self.floats.band(self.y, self.band_height, self.left, right)
        } else {
            (self.left, right)
        };
        self.beside_floats |= l > self.left || r < right;
        self.line.offset = l - self.left + self.indent;
        self.line.width = (r - l - self.indent).max(0.0);
        if !self.has_floats {
            // Not `right - left`, which can round off.
            self.line.width = (self.width - self.indent).max(0.0);
        }
    }

    /// Before `fragment` joins the current line: re-take the band when it
    /// makes the line taller, and move an empty line it does not fit on
    /// below the floats that narrow it (CSS 2.1 §9.5).
    fn make_room(&mut self, fragment: &InlineFragment) {
        if !self.has_floats {
            return;
        }
        let height = fragment.height();
        if height > self.band_height {
            self.fit_band(height);
        }
        if !self.line.is_empty() {
            return;
        }
        let (lead, trail) = edge_spaces(fragment, self.measurer);
        let needed = fragment.width() - lead - trail;
        while needed > self.line.width {
            match self.floats.next_clear_y_after(self.y, self.band_height) {
                Some(next) if next > self.y => {
                    self.y = next;
                    self.line.min_y = next;
                    self.fit_band(self.band_height);
                },
                _ => return,
            }
        }
    }

    fn fits(&mut self, fragment: &InlineFragment) -> bool {
        self.make_room(fragment);
        self.line
            .fits(fragment, || edge_spaces(fragment, self.measurer))
    }

    /// Add `fragment` to the current line, or to the next one when it
    /// does not fit.
    fn add(&mut self, fragment: InlineFragment) {
        if !self.fits(&fragment) {
            self.break_line();
            self.fits(&fragment);
        }
        self.line.push(fragment);
    }

    /// Add `fragment` split between characters into pieces that each fit
    /// a line.
    fn add_pieces(&mut self, fragment: &InlineFragment) {
        let width = if self.beside_floats {
            self.line.width
        } else {
            self.width
        };
        for piece in break_word_fragment(fragment, width, self.measurer) {
            self.add(piece);
        }
    }

    /// End the current line and open the next one below it.
    fn break_line(&mut self) {
        self.y += self.line.used_height(self.strut);
        let next = LineBox::new(self.width);
        self.lines.push(std::mem::replace(&mut self.line, next));
        self.indent = 0.0;
        self.place_pending();
        self.fit_band(self.strut);
    }

    /// Place a float or an absolutely positioned block met at this point
    /// of the content. A float goes beside the current line when it fits
    /// there with what the line already holds, else below the line (CSS
    /// 2.1 §9.5.1); the static position of an absolutely positioned block
    /// is below the line.
    fn add_out_of_flow(&mut self, mut b: Box<LayoutBox>) {
        if is_float(&b) {
            layout_block(&mut b, self.width, self.measurer);
        }
        if self.line.is_empty() {
            self.place(*b);
            return;
        }
        if !is_float(&b) && matches!(b.style.display, Display::Inline | Display::InlineBlock) {
            // Where the inline box it would be starts.
            place_out_of_flow(&mut b, self.left + self.line.used_width(), self.y);
            self.out_of_flow.push(*b);
            return;
        }
        // (A float may not rise above an earlier one.)
        let beside = is_float(&b) && !self.pending.iter().any(is_float) && {
            let trail = self
                .line
                .fragments
                .last()
                .map_or(0.0, |f| edge_spaces(f, self.measurer).1);
            let cleared =
                ClearSide::of(b.style.clear).is_none_or(|side| self.floats.clear_y(side) <= self.y);
            cleared && self.line.has_room(b.dimensions.margin_box().width, trail)
        };
        if beside {
            self.place(*b);
            self.fit_band(self.band_height);
        } else {
            self.pending.push(*b);
        }
    }

    /// Place an out-of-flow box at the top of the current line.
    fn place(&mut self, mut b: LayoutBox) {
        if is_float(&b) {
            place_float(&mut b, self.floats, self.y, self.left, self.width);
            self.has_floats = true;
            self.fit_band(self.band_height);
        } else {
            place_out_of_flow(&mut b, self.left, self.y);
            if !is_out_of_flow(&b) {
                // A block in a box that the inline content dissolved (a
                // stray table cell), so not moved out by the tree builder.
                resolve_edge_sizes(&mut b, self.width);
                let d = &mut b.dimensions;
                d.content.x += d.margin.left + d.border.left + d.padding.left;
                d.content.y += d.margin.top + d.border.top + d.padding.top;
                layout_block(&mut b, self.width, self.measurer);
            }
        }
        self.out_of_flow.push(b);
    }

    fn place_pending(&mut self) {
        for b in std::mem::take(&mut self.pending) {
            self.place(b);
        }
    }

    /// `clear` on a `<br>`: the line after it starts below the floats.
    fn clear_floats(&mut self, clear: Clear) {
        let Some(side) = ClearSide::of(clear).filter(|_| self.has_floats) else {
            return;
        };
        let bottom = self.floats.clear_y(side);
        if bottom > self.y {
            self.y = bottom;
            self.line.min_y = bottom;
            self.fit_band(self.strut);
        }
    }

    /// The lines, and the placed out-of-flow boxes.
    fn finish(mut self) -> (Vec<LineBox>, Vec<LayoutBox>) {
        if !self.line.is_empty() {
            self.y += self.line.used_height(self.strut);
            self.lines
                .push(std::mem::replace(&mut self.line, LineBox::new(self.width)));
        }
        self.place_pending();
        (self.lines, self.out_of_flow)
    }
}

// -------------------------------------------------------------------
// Fragment collection
// -------------------------------------------------------------------

/// Collect inline fragments from a list of layout box children.
///
/// Text nodes are split into word-level fragments for line breaking.
/// Inline boxes are kept as single fragments. `available_width` is the
/// containing block's content width, used for inline-block percentage
/// resolution.
fn collect_inline_fragments(
    children: &[LayoutBox],
    available_width: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<InlineFragment> {
    // Pre-allocate: most inline children produce at least one fragment.
    let mut fragments = Vec::with_capacity(children.len());

    for child in children {
        if is_float(child) || child.is_block_level() {
            push_out_of_flow_fragment(&mut fragments, child);
            continue;
        }
        match &child.box_type {
            BoxType::Inline => {
                // Check if this is a text node (has a node id and
                // the style says inline). We produce text fragments.
                fragments.extend(text_fragments_for_inline(child, available_width, measurer));
            },
            BoxType::InlineBlock => {
                push_inline_block_fragment(&mut fragments, child, available_width, measurer);
            },
            BoxType::Replaced(replaced) => {
                push_replaced_fragment(&mut fragments, child, replaced, available_width);
            },
            _ => {
                // Nested children (shouldn't happen in a well-formed
                // anonymous box, but handle gracefully).
                fragments.extend(collect_inline_fragments(
                    &child.children,
                    available_width,
                    measurer,
                ));
            },
        }
    }

    fragments
}

/// Floats and absolutely positioned blocks. (The tree builder moves
/// in-flow blocks out of inline content; out of line for the same
/// stack-depth reason as [`push_inline_block_fragment`].)
#[inline(never)]
fn push_out_of_flow_fragment(fragments: &mut Vec<InlineFragment>, child: &LayoutBox) {
    fragments.push(InlineFragment::OutOfFlow {
        layout_box: Box::new(child.clone()),
    });
}

/// `collect_inline_fragments` arm for inline-block children.
///
/// Out of line so the cloned `LayoutBox` (~1.7 KB) does not sit in the
/// frame of the recursive inline walk, which is multiplied by the
/// inline nesting depth.
#[inline(never)]
fn push_inline_block_fragment(
    fragments: &mut Vec<InlineFragment>,
    child: &LayoutBox,
    available_width: f32,
    measurer: &dyn TextMeasurer,
) {
    // InlineBlock boxes participate in inline flow but
    // establish their own block formatting context. We
    // must lay them out now so dimensions are known.
    let mut lb = boxed_clone(child);
    layout_shrink_to_fit(&mut lb, available_width, measurer);
    // InlineBlock margins must not be inflated by the
    // block-level over-constrained rule. Reset to declared
    // values (auto margins resolve to zero for inline-block).
    lb.dimensions.margin.left = if lb.style.margin_left_auto {
        0.0
    } else {
        lb.style.margin_left
    };
    lb.dimensions.margin.right = if lb.style.margin_right_auto {
        0.0
    } else {
        lb.style.margin_right
    };
    fragments.push(InlineFragment::InlineBox { layout_box: lb });
}

/// (Out of line so the box is not on the stack while it is laid out.)
#[inline(never)]
fn boxed_clone(b: &LayoutBox) -> Box<LayoutBox> {
    Box::new(b.clone())
}

/// `collect_inline_fragments` arm for replaced children (out of line
/// for the same stack-depth reason as [`push_inline_block_fragment`]).
#[inline(never)]
fn push_replaced_fragment(
    fragments: &mut Vec<InlineFragment>,
    child: &LayoutBox,
    replaced: &ReplacedContent,
    available_width: f32,
) {
    let (w, h) = replaced_used_size(
        replaced,
        &child.style,
        Some(available_width),
        (None, None),
        (0.0, 0.0),
    );
    fragments.push(InlineFragment::ReplacedInline {
        replaced: replaced.clone(),
        x: 0.0,
        width: w,
        height: h,
        style: child.style.clone(),
        node: child.node,
        link: child.link,
    });
}

/// Generate text fragments for an inline box (splitting on word
/// boundaries for line breaking).
fn text_fragments_for_inline(
    layout_box: &LayoutBox,
    available_width: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<InlineFragment> {
    let style = &layout_box.style;

    // If this is a leaf inline box with stored text content, produce
    // properly measured word fragments for line breaking.
    if let Some(ref text) = layout_box.text {
        let mut fragments = make_text_fragments(text, style, layout_box.node, measurer);
        for fragment in &mut fragments {
            if let InlineFragment::Text {
                link, style_node, ..
            } = fragment
            {
                *link = layout_box.link;
                *style_node = layout_box.style_node;
            }
        }
        return fragments;
    }

    if layout_box.children.is_empty() {
        return empty_inline_placeholder(layout_box);
    }

    // Recurse into children.
    let mut frags = collect_inline_fragments(&layout_box.children, available_width, measurer);

    // Propagate this element's node ID to child fragments so that
    // link elements (<a>) are tracked through the paint pass.
    if let Some(node_id) = layout_box.node {
        for frag in &mut frags {
            if let InlineFragment::Text { node, .. } = frag {
                *node = Some(node_id);
            }
        }
    }

    // Apply inline-level horizontal margins: left margin adds space
    // before the first fragment, right margin after the last.
    let ml = style.margin_left;
    let mr = style.margin_right;
    if !frags.is_empty() {
        if ml > 0.0
            && let InlineFragment::Text { width, .. } = &mut frags[0]
        {
            *width += ml;
        }
        let last = frags.len() - 1;
        if mr > 0.0
            && let InlineFragment::Text { width, .. } = &mut frags[last]
        {
            *width += mr;
        }
    }

    frags
}

/// Leaf inline with no text: a zero-width placeholder fragment. Out of
/// line to keep its style clone out of the recursive inline walk's frame.
#[inline(never)]
fn empty_inline_placeholder(layout_box: &LayoutBox) -> Vec<InlineFragment> {
    vec![InlineFragment::Text {
        text: String::new(),
        x: 0.0,
        width: 0.0,
        style: layout_box.style.clone(),
        node: layout_box.node,
        link: layout_box.link,
        style_node: layout_box.style_node,
        soft_hyphen: false,
    }]
}

/// Used size of a replaced element: its `width` / `height` (or the sizes
/// a container forces on it), else its intrinsic size, with the missing
/// one of the two taken from its aspect ratio, within `min-` / `max-`
/// sizes (CSS 2.1 §10.4). Percentages of a width need `containing_width`;
/// without one they count as `auto`. `edges` is the padding and border
/// the box has around its content, horizontally and vertically, which
/// `box-sizing: border-box` sizes include.
///
/// `aspect-ratio` applies to every replaced element; without it only
/// images, SVGs and canvases have a ratio (a wide text field stays one
/// line tall).
pub(crate) fn replaced_used_size(
    replaced: &ReplacedContent,
    style: &ComputedStyle,
    containing_width: Option<f32>,
    (forced_width, forced_height): (Option<f32>, Option<f32>),
    edges: (f32, f32),
) -> (f32, f32) {
    let (iw, ih) = replaced_dimensions(replaced, style);
    let css_ratio = style.aspect_ratio.filter(|r| *r > 0.0);
    let ratio = css_ratio.or_else(|| {
        let has_ratio = matches!(
            replaced,
            ReplacedContent::Image { .. }
                | ReplacedContent::Svg { .. }
                | ReplacedContent::Canvas { .. }
        );
        (has_ratio && iw > 0.0 && ih > 0.0).then_some(iw / ih)
    });
    let resolve_w = |d| content_limit(d, containing_width, edges.0, style);
    let resolve_h = |d| content_limit(d, None, edges.1, style);
    let width = forced_width.or_else(|| resolve_w(style.width));
    let height = forced_height.or_else(|| resolve_h(style.height));
    let (mut w, mut h) = match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, ratio.map_or(ih, |r| w / r)),
        (None, Some(h)) => (ratio.map_or(iw, |r| h * r), h),
        (None, None) if iw > 0.0 => (iw, css_ratio.map_or(ih, |r| iw / r)),
        (None, None) => (iw, ih),
    };
    let limited = clamp_size(w, resolve_w(style.min_width), resolve_w(style.max_width));
    if limited != w {
        w = limited;
        if let (None, Some(r)) = (height, ratio) {
            h = w / r;
        }
    }
    let limited = clamp_size(h, resolve_h(style.min_height), resolve_h(style.max_height));
    if limited != h {
        h = limited;
        if let (None, Some(r)) = (width, ratio) {
            w = h * r;
        }
    }
    (w, h)
}

/// Margins of a replaced box in a line. `auto` is `0` there, and
/// percentages are not resolved.
pub(crate) fn inline_margins(style: &ComputedStyle) -> EdgeSizes {
    let side = |v: f32, auto: bool, pct: Option<f32>| {
        if auto || pct.is_some() { 0.0 } else { v }
    };
    EdgeSizes {
        top: side(
            style.margin_top,
            style.margin_top_auto,
            style.margin_top_pct,
        ),
        right: side(
            style.margin_right,
            style.margin_right_auto,
            style.margin_right_pct,
        ),
        bottom: side(
            style.margin_bottom,
            style.margin_bottom_auto,
            style.margin_bottom_pct,
        ),
        left: side(
            style.margin_left,
            style.margin_left_auto,
            style.margin_left_pct,
        ),
    }
}

/// Intrinsic (natural) size of a replaced inline element.
fn replaced_dimensions(replaced: &ReplacedContent, style: &ComputedStyle) -> (f32, f32) {
    use crate::css::values::types::FieldSizing;
    match replaced {
        ReplacedContent::Image { width, height, .. } => (*width as f32, *height as f32),
        ReplacedContent::HorizontalRule => (0.0, 2.0),
        ReplacedContent::LineBreak => (0.0, 0.0),
        ReplacedContent::TextInput {
            size,
            value,
            placeholder,
            ..
        } => {
            let char_w = oasis_types::backend::bitmap_measure_text("M", 8) as f32;
            let w = if style.field_sizing == FieldSizing::Content {
                // Track the visible content (value, or placeholder when empty).
                // Always reserve at least one glyph so the caret has somewhere
                // to land in an empty content-sized input.
                let visible: &str = if value.is_empty() { placeholder } else { value };
                let text_w = oasis_types::backend::bitmap_measure_text(visible, 8) as f32;
                text_w.max(char_w) + 8.0
            } else {
                *size as f32 * char_w + 8.0
            };
            (w, 18.0)
        },
        ReplacedContent::SubmitButton { label } => {
            // Measured at the size the label is painted at: at a fixed
            // size a larger font's label ran into the next button.
            let (text_w, line_h) = control_label_size(label, style);
            (text_w + 16.0, line_h.max(20.0))
        },
        ReplacedContent::SelectBox { label, .. } => {
            let (text_w, line_h) = control_label_size(label, style);
            (text_w + 20.0, line_h.max(18.0)) // extra space for dropdown arrow
        },
        ReplacedContent::Checkbox { .. } => (13.0, 13.0),
        ReplacedContent::RadioButton { .. } => (13.0, 13.0),
        ReplacedContent::TextArea {
            rows,
            cols,
            value,
            placeholder,
            ..
        } => {
            let char_w = oasis_types::backend::bitmap_measure_text("M", 8) as f32;
            let line_height = 14.0;
            if style.field_sizing == FieldSizing::Content {
                // Wrap on existing newlines; size to the longest line.
                let visible: &str = if value.is_empty() { placeholder } else { value };
                let mut max_w = char_w;
                let mut lines: u32 = 0;
                for line in visible.split('\n') {
                    lines += 1;
                    let w = oasis_types::backend::bitmap_measure_text(line, 8) as f32;
                    if w > max_w {
                        max_w = w;
                    }
                }
                (max_w + 8.0, lines as f32 * line_height + 4.0)
            } else {
                (
                    *cols as f32 * char_w + 8.0,
                    *rows as f32 * line_height + 4.0,
                )
            }
        },
        ReplacedContent::Svg { element } => (element.width, element.height),
        ReplacedContent::Canvas { state } => {
            let s = state.borrow();
            (s.width as f32, s.height as f32)
        },
    }
}

/// Width of a form control's label in the font it is painted with, and
/// the height a line of it needs.
fn control_label_size(label: &str, style: &ComputedStyle) -> (f32, f32) {
    let font_size = style.font_size as u16;
    let width = oasis_types::backend::bitmap_measure_text(label, font_size) as f32;
    (width, f32::from(font_size) + 4.0)
}

// -------------------------------------------------------------------
// Fragment creation from raw text
// -------------------------------------------------------------------

/// Create inline text fragments from a raw text string, splitting on
/// word boundaries. This is used when the caller has direct access to
/// the text content.
pub fn make_text_fragments(
    text: &str,
    style: &SharedStyle,
    node: Option<NodeId>,
    measurer: &dyn TextMeasurer,
) -> Vec<InlineFragment> {
    let mut fragments = Vec::new();
    for_each_word(text, style, measurer, |text, width, soft_hyphen| {
        fragments.push(InlineFragment::Text {
            text,
            x: 0.0,
            width,
            style: style.clone(),
            node,
            link: None,
            style_node: node,
            soft_hyphen,
        });
    });
    fragments
}

/// Call `word(text, width, soft_hyphen)` for each word-level fragment of
/// a text run, in order: the words with the collapsed spaces around them
/// and their width, and an empty-width `"\n"` for a forced break.
pub(super) fn for_each_word(
    text: &str,
    style: &ComputedStyle,
    measurer: &dyn TextMeasurer,
    mut word: impl FnMut(String, f32, bool),
) {
    let transformed = apply_text_transform(text, style.text_transform);
    // Expand tabs with custom tab-size before whitespace collapsing.
    let tab_expanded = if style.tab_size != 8
        && matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap)
        && transformed.contains('\t')
    {
        let tab = style.tab_size as usize;
        let mut result = String::with_capacity(transformed.len());
        let mut col = 0usize;
        for ch in transformed.chars() {
            if ch == '\t' {
                let spaces = if tab > 0 { tab - (col % tab) } else { 0 };
                for _ in 0..spaces {
                    result.push(' ');
                }
                col += spaces;
            } else if ch == '\n' {
                result.push(ch);
                col = 0;
            } else {
                result.push(ch);
                col += 1;
            }
        }
        std::borrow::Cow::Owned(result)
    } else {
        std::borrow::Cow::Borrowed(transformed.as_str())
    };
    let collapsed = collapse_whitespace(&tab_expanded, style.white_space);
    let renderable = replace_unrenderable(&collapsed);
    let words = split_into_words(&renderable, style.white_space);

    let font_size = style.font_size;
    let letter_spacing = style.letter_spacing;
    let word_spacing = style.word_spacing;
    let space_width = measure_space(
        font_size,
        word_spacing,
        super::text::web_font_of(style),
        measurer,
    );
    for w in words {
        if w.text == "\n" {
            // Line break: represented as a zero-width fragment that
            // forces a new line.
            word(w.text, 0.0, false);
            continue;
        }

        let word_width = measure_word(
            &w.text,
            font_size,
            letter_spacing,
            super::text::web_font_of(style),
            measurer,
        );
        let mut total_width = word_width;
        let mut display_text = w.text;

        // Prepend space when the source text had whitespace before
        // this word (inter-element whitespace preservation).
        if w.leading_space {
            display_text.insert(0, ' ');
            total_width += space_width;
        }

        // Append space when the source text had whitespace after
        // this word.
        if w.trailing_space {
            display_text.push(' ');
            total_width += space_width;
        }

        word(display_text, total_width, w.soft_hyphen);
    }
}

// -------------------------------------------------------------------
// Emergency word breaking
// -------------------------------------------------------------------

/// Break fragments into lines `width` wide, at fragment boundaries only
/// (`text-wrap: balance`).
fn rebreak_fragments(
    fragments: &[InlineFragment],
    width: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<LineBox> {
    let mut lines = Vec::new();
    let mut line = LineBox::new(width);
    for fragment in fragments {
        if is_forced_break(fragment) {
            lines.push(std::mem::replace(&mut line, LineBox::new(width)));
            continue;
        }
        let spaces = || edge_spaces(fragment, measurer);
        if !line.fits(fragment, spaces) {
            lines.push(std::mem::replace(&mut line, LineBox::new(width)));
            line.fits(fragment, spaces);
        }
        line.push(fragment.clone());
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Break a text fragment at the available width boundary, producing
/// multiple sub-fragments that each fit within the given width.
fn break_word_fragment(
    fragment: &InlineFragment,
    available_width: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<InlineFragment> {
    if let InlineFragment::Text {
        text,
        style,
        node,
        link,
        style_node,
        ..
    } = fragment
    {
        let chars: Vec<char> = text.chars().collect();
        // Per-character advances, summed as a piece grows: re-measuring
        // every candidate prefix was O(L^2), which a 100k-character
        // `word-break: break-all` word (with zero-width glyphs, so it
        // never breaks) turned into ~1e10 operations. The final piece
        // is still measured whole below.
        let font_px = style.font_size as u16;
        let advances: Vec<f32> = chars
            .iter()
            .map(|c| {
                let mut buf = [0u8; 4];
                let ch = c.encode_utf8(&mut buf);
                measurer.measure_text_font(ch, font_px, super::text::web_font_of(style)) as f32
            })
            .collect();
        let mut pieces = Vec::new();
        let mut start = 0;

        while start < chars.len() {
            let mut end = start + 1;
            let mut base = advances[start];
            // Greedily extend until the piece exceeds available width.
            while end < chars.len() {
                base += advances[end];
                let gaps = (end - start) as f32;
                let w = (base + style.letter_spacing * gaps).max(0.0);
                if w > available_width && end > start + 1 {
                    break;
                }
                end += 1;
            }
            // end is now one past the last character that fits.
            let piece_text: String = chars[start..end].iter().collect();
            let piece_width = measure_word(
                &piece_text,
                style.font_size,
                style.letter_spacing,
                super::text::web_font_of(style),
                measurer,
            );
            pieces.push(InlineFragment::Text {
                text: piece_text,
                x: 0.0,
                width: piece_width,
                style: style.clone(),
                node: *node,
                link: *link,
                style_node: *style_node,
                soft_hyphen: false,
            });
            start = end;
        }

        if pieces.is_empty() {
            // Fallback: return the original fragment.
            pieces.push(fragment.clone());
        }
        pieces
    } else {
        vec![fragment.clone()]
    }
}

// -------------------------------------------------------------------
// Line boundary whitespace trimming (CSS 2.1 §16.6.1)
// -------------------------------------------------------------------

/// Strip leading whitespace from the first fragment and trailing
/// whitespace from the last fragment on a line. This implements the
/// CSS rule that spaces at line boundaries are removed.
fn trim_line_boundary_spaces(line: &mut LineBox, measurer: &dyn TextMeasurer) {
    // Trim leading space from first text fragment.
    if let Some(InlineFragment::Text {
        text, width, style, ..
    }) = line.fragments.first_mut()
        && text.starts_with(' ')
    {
        *text = text[1..].to_string();
        let sw = measure_space(
            style.font_size,
            style.word_spacing,
            super::text::web_font_of(style),
            measurer,
        );
        *width = (*width - sw).max(0.0);
    }

    // Trim trailing space from last text fragment.
    if let Some(InlineFragment::Text {
        text, width, style, ..
    }) = line.fragments.last_mut()
        && text.ends_with(' ')
    {
        text.pop();
        let sw = measure_space(
            style.font_size,
            style.word_spacing,
            super::text::web_font_of(style),
            measurer,
        );
        *width = (*width - sw).max(0.0);
    }
}

// -------------------------------------------------------------------
// Line positioning
// -------------------------------------------------------------------

/// Resolve text-align for a given direction context.
///
/// When the direction is RTL and text-align is Left (the CSS initial
/// value), the effective alignment flips to Right (and vice versa).
/// This implements the CSS `start`/`end` mapping without adding new
/// TextAlign variants.
fn resolve_text_align(text_align: TextAlign, direction: TextDirection) -> TextAlign {
    if direction.is_rtl() {
        match text_align {
            TextAlign::Left => TextAlign::Right,
            TextAlign::Right => TextAlign::Left,
            other => other,
        }
    } else {
        text_align
    }
}

/// Position fragments on a line according to the `text-align` property
/// and text `direction`.
fn position_fragments_on_line(
    line: &mut LineBox,
    available_width: f32,
    text_align: TextAlign,
    is_last_line: bool,
    content_x: f32,
    direction: TextDirection,
) {
    let used = line.used_width();
    let extra = (available_width - used).max(0.0);

    // When direction is RTL, reverse the visual order of fragments
    // so they flow right-to-left.
    if direction.is_rtl() {
        line.fragments.reverse();
    }

    let effective_align = resolve_text_align(text_align, direction);

    match effective_align {
        TextAlign::Left => {
            let mut x = content_x;
            for frag in &mut line.fragments {
                set_fragment_x(frag, x);
                x += frag.width();
            }
        },
        TextAlign::Right => {
            let mut x = content_x + extra;
            for frag in &mut line.fragments {
                set_fragment_x(frag, x);
                x += frag.width();
            }
        },
        TextAlign::Center => {
            let mut x = content_x + extra / 2.0;
            for frag in &mut line.fragments {
                set_fragment_x(frag, x);
                x += frag.width();
            }
        },
        TextAlign::Justify => {
            // For RTL justify, the last line is right-aligned.
            let fallback = if direction.is_rtl() {
                TextAlign::Right
            } else {
                TextAlign::Left
            };
            if is_last_line || line.fragments.len() <= 1 {
                let start_x = if fallback == TextAlign::Right {
                    content_x + extra
                } else {
                    content_x
                };
                let mut x = start_x;
                for frag in &mut line.fragments {
                    set_fragment_x(frag, x);
                    x += frag.width();
                }
            } else {
                let gaps = line.fragments.len() - 1;
                let gap_extra = extra / gaps as f32;
                let mut x = content_x;
                for (i, frag) in line.fragments.iter_mut().enumerate() {
                    set_fragment_x(frag, x);
                    x += frag.width();
                    if i < gaps {
                        x += gap_extra;
                    }
                }
            }
        },
    }
}

/// Set the x position on a fragment.
fn set_fragment_x(frag: &mut InlineFragment, x: f32) {
    match frag {
        InlineFragment::Text { x: fx, .. } => *fx = x,
        InlineFragment::InlineBox { layout_box } => {
            // x is the start of the margin box on the line.
            // Content.x must account for margin + border + padding.
            let content_x = x
                + layout_box.dimensions.margin.left
                + layout_box.dimensions.border.left
                + layout_box.dimensions.padding.left;
            let old_x = layout_box.dimensions.content.x;
            let dx = content_x - old_x;
            layout_box.dimensions.content.x = content_x;
            // Offset all descendants by the delta so they stay
            // positioned correctly relative to the InlineBlock.
            if dx.abs() > 0.001 {
                for child in &mut layout_box.children {
                    offset_subtree_x(child, dx);
                }
            }
        },
        InlineFragment::ReplacedInline { x: fx, .. } => *fx = x,
        InlineFragment::OutOfFlow { .. } => {},
    }
}

/// Recursively offset a layout box and all descendants in the x axis.
fn offset_subtree_x(lb: &mut LayoutBox, dx: f32) {
    lb.dimensions.content.x += dx;
    for child in &mut lb.children {
        offset_subtree_x(child, dx);
    }
}

/// Recursively offset a layout box and all descendants in the y axis.
fn offset_subtree_y(lb: &mut LayoutBox, dy: f32) {
    lb.dimensions.content.y += dy;
    for child in &mut lb.children {
        offset_subtree_y(child, dy);
    }
}

// -------------------------------------------------------------------
// Convert lines back to children
// -------------------------------------------------------------------

/// Flatten line box fragments into layout box children for storage.
///
/// Converts all fragments (text, inline boxes, replaced) into
/// positioned `LayoutBox` children so the paint pass can render
/// text and record link hit regions.
/// Compute the vertical offset for a fragment based on `vertical-align`.
fn align_vertically(va: VerticalAlign, frag_height: f32, line_height: f32) -> f32 {
    match va {
        VerticalAlign::Top | VerticalAlign::TextTop | VerticalAlign::Baseline => 0.0,
        VerticalAlign::Middle => (line_height - frag_height) / 2.0,
        VerticalAlign::Bottom | VerticalAlign::TextBottom => line_height - frag_height,
        VerticalAlign::Sub => line_height * 0.3,
        VerticalAlign::Super => -(line_height * 0.3),
        VerticalAlign::Length(offset) => -offset,
    }
}

fn lines_to_children(lines: Vec<LineBox>, line_positions: &[f32]) -> Vec<LayoutBox> {
    let total_frags: usize = lines.iter().map(|l| l.fragments.len()).sum();
    let mut children = Vec::with_capacity(total_frags);
    for (line, &line_y) in lines.into_iter().zip(line_positions.iter()) {
        let line_height = line.height;
        for frag in line.fragments {
            match frag {
                InlineFragment::Text {
                    text,
                    x,
                    width,
                    style,
                    node,
                    link,
                    style_node,
                    ..
                } => {
                    let mut lb = LayoutBox::new(BoxType::Inline, style, node);
                    lb.link = link;
                    lb.style_node = style_node;
                    lb.text = Some(text);
                    lb.dimensions.content.x = x;
                    lb.dimensions.content.y = line_y;
                    lb.dimensions.content.width = width;
                    lb.dimensions.content.height = line_height;
                    children.push(lb);
                },
                InlineFragment::InlineBox { mut layout_box } => {
                    let va = layout_box.style.vertical_align;
                    let frag_h = layout_box.dimensions.margin_box().height;
                    let va_offset = align_vertically(va, frag_h, line_height);
                    // Offset the entire InlineBlock subtree to its
                    // final line position. The block was laid out at
                    // y=0; the x was set by position_fragments_on_line.
                    let old_y = layout_box.dimensions.content.y;
                    let dy = line_y + va_offset - old_y;
                    if dy.abs() > 0.001 {
                        offset_subtree_y(&mut layout_box, dy);
                    }
                    children.push(*layout_box);
                },
                InlineFragment::ReplacedInline {
                    replaced,
                    x,
                    width,
                    height,
                    style,
                    node,
                    link,
                } => {
                    let margin = inline_margins(&style);
                    let outer_h = height + margin.vertical();
                    let va_offset = align_vertically(style.vertical_align, outer_h, line_height);
                    let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, node);
                    lb.link = link;
                    lb.dimensions.margin = margin;
                    lb.dimensions.content.x = x + margin.left;
                    lb.dimensions.content.y = line_y + va_offset + margin.top;
                    lb.dimensions.content.width = width;
                    lb.dimensions.content.height = height;
                    children.push(lb);
                },
                // (Not on lines.)
                InlineFragment::OutOfFlow { layout_box } => children.push(*layout_box),
            }
        }
    }
    children
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::WhiteSpace;

    /// Fixed-width text measurer: each character is 8 pixels wide.
    struct FixedMeasurer;

    impl TextMeasurer for FixedMeasurer {
        fn measure_text(&self, text: &str, font_size: u16) -> u32 {
            oasis_types::backend::bitmap_measure_text(text, font_size)
        }
    }

    fn inline_style() -> ComputedStyle {
        ComputedStyle {
            display: Display::Inline,
            font_size: 16.0,
            line_height: 20.0,
            ..Default::default()
        }
    }

    fn anon_parent(width: f32) -> LayoutBox {
        let s = ComputedStyle {
            display: Display::Block,
            ..Default::default()
        };
        let mut lb = LayoutBox::new(BoxType::Anonymous, s, None);
        lb.dimensions.content.width = width;
        lb.dimensions.content.x = 0.0;
        lb.dimensions.content.y = 0.0;
        lb
    }

    /// Regression: breaking a word re-measured every prefix (O(L^2)); a
    /// long word whose glyphs measure 0 px never breaks, so it took
    /// ~1e10 steps. Pieces still fit the width.
    #[test]
    fn break_word_fragment_is_linear() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        let frag = |text: String, style: &ComputedStyle| InlineFragment::Text {
            text,
            x: 0.0,
            width: 0.0,
            style: style.clone().into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
        };
        let pieces = break_word_fragment(&frag("abcdefghij".repeat(4), &style), 100.0, &m);
        assert!(pieces.len() > 1);
        for p in &pieces {
            if let InlineFragment::Text { width, .. } = p {
                assert!(*width <= 100.0, "{width}");
            }
        }

        style.letter_spacing = -50.0;
        let start = std::time::Instant::now();
        let pieces = break_word_fragment(&frag("x".repeat(100_000), &style), 100.0, &m);
        assert_eq!(pieces.len(), 1);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    // -- single line fitting in width ---------------------------------

    #[test]
    fn single_line_text_fits() {
        let m = FixedMeasurer;
        let style = inline_style();
        // "hello world" = 11 chars (with space) * 8 = 88px
        let frags = make_text_fragments("hello world", &style.clone().into(), None, &m);

        let mut parent = anon_parent(480.0);
        // Simulate inline layout by creating line boxes manually.
        let mut line = LineBox::new(480.0);
        for f in &frags {
            assert!(
                line.fits(f, || (0.0, 0.0)),
                "all fragments should fit on one line",
            );
            line.push(f.clone());
        }
        assert_eq!(line.fragments.len(), 2); // "hello " + "world"

        // Also test through the full layout path.
        parent.children = frags
            .into_iter()
            .map(|f| match f {
                InlineFragment::Text {
                    text: _,
                    style,
                    node,
                    ..
                } => {
                    let mut lb = LayoutBox::new(BoxType::Inline, style, node);
                    lb.children = Vec::new();
                    lb
                },
                _ => unreachable!(),
            })
            .collect();

        // The parent should have some height after inline layout.
        layout_inline(&mut parent, &mut FloatContext::new(), &m);
        assert!(parent.dimensions.content.height > 0.0);
    }

    // -- line break when text exceeds width ----------------------------

    #[test]
    fn line_break_when_exceeds_width() {
        let m = FixedMeasurer;
        let style = inline_style();

        // Create fragments that exceed 100px width.
        // "hello " = 6*8=48, "world" = 5*8=40 => total 88
        // "more" = 4*8=32 => 88+32=120 > 100
        let frags = make_text_fragments("hello world more", &style.clone().into(), None, &m);

        let mut line1 = LineBox::new(100.0);
        let mut line2 = LineBox::new(100.0);
        let mut current = &mut line1;
        let mut lines_used = 1;

        for f in &frags {
            if !current.fits(f, || (0.0, 0.0)) {
                current = &mut line2;
                lines_used += 1;
            }
            current.push(f.clone());
        }

        assert!(
            lines_used >= 2,
            "should need at least 2 lines, got {lines_used}",
        );
    }

    // -- text alignment ------------------------------------------------

    #[test]
    fn text_align_left() {
        let m = FixedMeasurer;
        let style = inline_style();
        let frags = make_text_fragments("hello", &style.clone().into(), None, &m);

        let mut line = LineBox::new(200.0);
        for f in &frags {
            line.push(f.clone());
        }

        position_fragments_on_line(
            &mut line,
            200.0,
            TextAlign::Left,
            false,
            0.0,
            TextDirection::Ltr,
        );

        if let InlineFragment::Text { x, .. } = &line.fragments[0] {
            assert_eq!(*x, 0.0);
        }
    }

    #[test]
    fn text_align_right() {
        let m = FixedMeasurer;
        let style = inline_style();
        // "hello" = 5*8 = 40px
        let frags = make_text_fragments("hello", &style.clone().into(), None, &m);

        let mut line = LineBox::new(200.0);
        for f in &frags {
            line.push(f.clone());
        }

        position_fragments_on_line(
            &mut line,
            200.0,
            TextAlign::Right,
            false,
            0.0,
            TextDirection::Ltr,
        );

        if let InlineFragment::Text { x, .. } = &line.fragments[0] {
            // Right-aligned: x = 200 - 62 = 138 (proportional "hello"@16 = 31*2 = 62)
            assert_eq!(*x, 138.0);
        }
    }

    #[test]
    fn text_align_center() {
        let m = FixedMeasurer;
        let style = inline_style();
        // Proportional "hello"@16 = 31*2 = 62px
        let frags = make_text_fragments("hello", &style.clone().into(), None, &m);

        let mut line = LineBox::new(200.0);
        for f in &frags {
            line.push(f.clone());
        }

        position_fragments_on_line(
            &mut line,
            200.0,
            TextAlign::Center,
            false,
            0.0,
            TextDirection::Ltr,
        );

        if let InlineFragment::Text { x, .. } = &line.fragments[0] {
            // Centered: x = (200 - 62) / 2 = 69
            assert_eq!(*x, 69.0);
        }
    }

    // -- white-space: nowrap prevents breaks --------------------------

    #[test]
    fn nowrap_prevents_breaks() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.white_space = WhiteSpace::NoWrap;

        // Create a long text that would normally wrap.
        let frags = make_text_fragments(
            "this is a very long line that should not wrap",
            &style.clone().into(),
            None,
            &m,
        );

        // With nowrap, words still get split but the entire text is
        // measured. The key behavior is that *all* words are split
        // normally by split_into_words (NoWrap still collapses
        // whitespace and splits on spaces), but the layout should be
        // told not to break. In practice, the caller checks
        // white_space == NoWrap and does not break lines.
        //
        // For this test, verify that the collapsed text is one line's
        // worth: all fragments should fit on one LineBox even if they
        // exceed the width (the first fragment always fits, and NoWrap
        // semantics means we keep adding).

        let total_width: f32 = frags.iter().map(|f| f.width()).sum();
        // The full text is 46 chars * 8 = 368 px (with spaces).
        assert!(total_width > 100.0, "text should exceed a narrow container",);

        // Verify words were produced (whitespace still collapses).
        assert!(frags.len() > 1, "should have multiple word fragments",);
    }

    // -- nowrap via layout_inline -------------------------------------

    #[test]
    fn nowrap_layout_produces_single_line() {
        let m = FixedMeasurer;
        let style = ComputedStyle {
            display: Display::Block,
            white_space: WhiteSpace::NoWrap,
            font_size: 16.0,
            line_height: 20.0,
            ..Default::default()
        };

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 50.0; // very narrow
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        // Create inline children with text that exceeds 50px.
        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("hello world test".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // With nowrap, content height should be a single line height.
        assert!(
            parent.dimensions.content.height <= 20.0 + 0.01,
            "nowrap should produce single line, got height {}",
            parent.dimensions.content.height,
        );
    }

    // -- <br> causes line break ---------------------------------------

    #[test]
    fn br_causes_line_break() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 480.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        // "hello" inline, then <br>, then "world" inline.
        let mut hello = LayoutBox::new(BoxType::Inline, style.clone(), None);
        hello.text = Some("hello".to_string());

        let br = LayoutBox::new(
            BoxType::Replaced(ReplacedContent::LineBreak),
            style.clone(),
            None,
        );

        let mut world = LayoutBox::new(BoxType::Inline, style, None);
        world.text = Some("world".to_string());

        parent.children = vec![hello, br, world];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // Should produce 2 lines worth of height.
        assert!(
            parent.dimensions.content.height > 20.0,
            "br should cause two lines, got height {}",
            parent.dimensions.content.height,
        );
    }

    // -- text-indent on first line ------------------------------------

    #[test]
    fn text_indent_applied_to_first_line() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.text_indent = 20.0;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 480.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("hello".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // The first (and only) text child should be indented by 20px.
        assert!(!parent.children.is_empty());
        let first_x = parent.children[0].dimensions.content.x;
        assert!(
            (first_x - 20.0).abs() < 0.01,
            "first line should be indented by 20, got {first_x}",
        );
    }

    // -- emergency break includes letter_spacing ----------------------

    #[test]
    fn test_emergency_break_includes_letter_spacing() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.letter_spacing = 4.0;

        // "ab" without letter_spacing: measure_word gives bitmap width.
        // With letter_spacing=4, measure_word adds 4*(2-1) = 4 extra px.
        let frag = InlineFragment::Text {
            text: "abcd".to_string(),
            x: 0.0,
            width: 999.0, // will be recomputed by break_word_fragment
            style: style.clone().into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
        };

        // Break into pieces at a narrow width that forces splitting.
        let pieces = break_word_fragment(&frag, 30.0, &m);
        assert!(pieces.len() > 1, "should have broken word into pieces");

        // Each piece width should include letter_spacing via measure_word.
        for piece in &pieces {
            if let InlineFragment::Text { text, width, .. } = piece {
                let expected = super::super::text::measure_word(
                    text,
                    style.font_size,
                    style.letter_spacing,
                    None,
                    &m,
                );
                assert!(
                    (*width - expected).abs() < 0.01,
                    "piece '{text}' width {width} should match measure_word {expected}",
                );
            }
        }
    }

    // -- replaced element CSS dimensions override intrinsic -----------

    #[test]
    fn test_image_css_dimensions_override_intrinsic() {
        use crate::css::values::Dimension;

        let m = FixedMeasurer;
        let mut style = inline_style();
        style.width = Dimension::Px(50.0);
        style.height = Dimension::Px(30.0);

        let replaced = ReplacedContent::Image {
            width: 100,
            height: 80,
            texture: None,
            alt: String::new(),
            atlas_region: None,
        };

        let child = LayoutBox::new(BoxType::Replaced(replaced), style, None);
        let frags = collect_inline_fragments(&[child], 480.0, &m);

        assert_eq!(frags.len(), 1);
        assert!(
            matches!(&&frags[0], InlineFragment::ReplacedInline { .. }),
            "expected ReplacedInline fragment"
        );
        let InlineFragment::ReplacedInline { width, height, .. } = &&frags[0] else {
            unreachable!()
        };
        assert!(
            (*width - 50.0).abs() < 0.01,
            "CSS width should override intrinsic, got {width}",
        );
        assert!(
            (*height - 30.0).abs() < 0.01,
            "CSS height should override intrinsic, got {height}",
        );
    }

    #[test]
    fn test_image_css_width_preserves_aspect_ratio() {
        use crate::css::values::Dimension;

        let m = FixedMeasurer;
        let mut style = inline_style();
        style.width = Dimension::Px(50.0);
        // height stays Auto

        let replaced = ReplacedContent::Image {
            width: 100,
            height: 80,
            texture: None,
            alt: String::new(),
            atlas_region: None,
        };

        let child = LayoutBox::new(BoxType::Replaced(replaced), style, None);
        let frags = collect_inline_fragments(&[child], 480.0, &m);

        if let InlineFragment::ReplacedInline { width, height, .. } = &frags[0] {
            assert!((*width - 50.0).abs() < 0.01);
            // 50 * (80/100) = 40
            assert!(
                (*height - 40.0).abs() < 0.01,
                "height should preserve aspect ratio: expected 40, got {height}",
            );
        }
    }

    // ---------------------------------------------------------------
    // word-break: break-all
    // ---------------------------------------------------------------

    #[test]
    fn word_break_break_all_splits_long_word() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.word_break = WordBreak::BreakAll;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 40.0; // very narrow
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("abcdefghijklmnop".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // With break-all, the long word should break into multiple lines.
        // At ~8px per char with 40px width, ~5 chars per line.
        // 16 chars -> at least 2 lines.
        assert!(
            parent.dimensions.content.height > 20.0,
            "break-all should produce multiple lines, got height {}",
            parent.dimensions.content.height,
        );
    }

    // ---------------------------------------------------------------
    // overflow-wrap: break-word
    // ---------------------------------------------------------------

    #[test]
    fn overflow_wrap_break_word() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.overflow_wrap = OverflowWrap::BreakWord;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        // 80px wide -- enough for "ab " but not "ab " + the long word.
        parent.dimensions.content.width = 80.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        // "ab superlongwordthatdoesnotfit" -- the first word fits,
        // but the second doesn't and must be broken with break-word.
        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("ab superlongwordthatdoesnotfit".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // overflow-wrap: break-word should break the long word across
        // lines, producing more than one line of height.
        assert!(
            parent.dimensions.content.height > 20.0,
            "break-word should produce multiple lines, got height {}",
            parent.dimensions.content.height,
        );
    }

    // ---------------------------------------------------------------
    // white-space: pre (preserve whitespace and newlines)
    // ---------------------------------------------------------------

    #[test]
    fn whitespace_pre_preserves_spaces() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.white_space = WhiteSpace::Pre;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 480.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        // Pre mode should preserve the two spaces and the newline.
        child.text = Some("hello  world\nnext line".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // The newline in pre mode should create at least 2 lines.
        assert!(
            parent.dimensions.content.height > 20.0,
            "white-space:pre should produce multiple lines for \\n, \
             got height {}",
            parent.dimensions.content.height,
        );
    }

    // ---------------------------------------------------------------
    // white-space: nowrap (no wrapping) -- already tested above,
    // but add a more specific test
    // ---------------------------------------------------------------

    #[test]
    fn whitespace_nowrap_single_line_even_when_overflow() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.white_space = WhiteSpace::NoWrap;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 30.0; // extremely narrow
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("this text is way too long".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // With nowrap, should remain a single line height.
        assert!(
            parent.dimensions.content.height <= 20.0 + 0.01,
            "nowrap should produce single line, got height {}",
            parent.dimensions.content.height,
        );
    }

    // ---------------------------------------------------------------
    // Mixed inline elements (bold + normal)
    // ---------------------------------------------------------------

    #[test]
    fn mixed_inline_elements() {
        let m = FixedMeasurer;
        let style = inline_style();

        let mut parent = anon_parent(480.0);

        // Two inline children with different font sizes (simulating
        // bold vs normal -- different line heights).
        let mut normal = LayoutBox::new(BoxType::Inline, style.clone(), None);
        normal.text = Some("hello ".to_string());

        let mut bold_style = style.clone();
        bold_style.font_size = 20.0;
        bold_style.line_height = 24.0;
        let mut bold = LayoutBox::new(BoxType::Inline, bold_style, None);
        bold.text = Some("world".to_string());

        parent.children = vec![normal, bold];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // Both fragments should contribute to the line height.
        assert!(
            parent.dimensions.content.height > 0.0,
            "mixed inline elements should produce positive height"
        );
    }

    // ---------------------------------------------------------------
    // text-align: center and right via layout_inline
    // ---------------------------------------------------------------

    #[test]
    fn text_align_center_via_layout() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.text_align = TextAlign::Center;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 200.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("hi".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // The text fragment should be offset toward center.
        if !parent.children.is_empty() {
            let x = parent.children[0].dimensions.content.x;
            // "hi" at font_size 16 ~ 16px wide. center of 200 = 92.
            assert!(x > 0.0, "center-aligned text should have x > 0, got {x}");
        }
    }

    #[test]
    fn text_align_right_via_layout() {
        let m = FixedMeasurer;
        let mut style = inline_style();
        style.display = Display::Block;
        style.text_align = TextAlign::Right;

        let mut parent = LayoutBox::new(BoxType::Anonymous, style.clone(), None);
        parent.dimensions.content.width = 200.0;
        parent.dimensions.content.x = 0.0;
        parent.dimensions.content.y = 0.0;

        let mut child = LayoutBox::new(BoxType::Inline, style, None);
        child.text = Some("hi".to_string());
        parent.children = vec![child];

        layout_inline(&mut parent, &mut FloatContext::new(), &m);

        // The text fragment should be offset to the right.
        if !parent.children.is_empty() {
            let x = parent.children[0].dimensions.content.x;
            assert!(x > 100.0, "right-aligned text should have x > 100, got {x}");
        }
    }
}
