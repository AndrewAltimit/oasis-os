//! `position: sticky` geometry.
//!
//! Layout leaves a sticky box where normal flow puts it. Where it shows
//! depends on the scroll position: it is shifted to stay `top` / `left` /
//! ... away from the edges of its scrollport (the page's viewport, or the
//! nearest scroll container around it), but no further than its
//! containing block reaches. The recorder and hit testing both walk the
//! box tree with a [`StickyFrame`] to know the two rectangles.

use std::collections::HashMap;

use super::box_model::{BoxType, LayoutBox, Rect};
use crate::css::values::{Dimension, Position};
use crate::html::dom::NodeId;

/// The page's viewport and the scroll offsets inside it.
#[derive(Clone, Copy)]
pub(crate) struct ScrollView<'a> {
    /// Scroll position of the page.
    pub scroll: (f32, f32),
    /// Visible width and height.
    pub size: (f32, f32),
    /// `(scroll_x, scroll_y)` of the scroll containers in the page.
    pub nested: &'a HashMap<NodeId, (f32, f32)>,
}

impl ScrollView<'_> {
    /// How far the content of `b` is scrolled inside it.
    pub(crate) fn offset_of(&self, b: &LayoutBox) -> (f32, f32) {
        match b.node {
            Some(node) if b.clips_overflow() => self.nested.get(&node).copied().unwrap_or_default(),
            _ => (0.0, 0.0),
        }
    }
}

/// One axis of a sticky box, in pixels from the start of its scrollport's
/// content.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StickyAxis {
    /// Border box of the box in normal flow.
    pos: f32,
    size: f32,
    /// Size of the scrollport, and the distances to keep from its edges.
    port: f32,
    start: Option<f32>,
    end: Option<f32>,
    /// How far the containing block lets the box move back and forward.
    min: f32,
    max: f32,
}

impl StickyAxis {
    /// The shift with the scrollport scrolled to `scroll`.
    fn shift(&self, scroll: f32) -> f32 {
        let pos = self.pos - scroll;
        let mut shift = 0.0f32;
        if let Some(end) = self.end {
            shift = shift.min(self.port - end - self.size - pos);
        }
        // (The start edge wins when both cannot be kept.)
        if let Some(start) = self.start {
            shift = shift.max(start - pos);
        }
        shift.min(self.max).max(self.min)
    }
}

/// A sticky box as recorded: enough to place it at any page scroll.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StickyBox {
    x: StickyAxis,
    y: StickyAxis,
    /// The scroll offset of the scroll container it sticks in; `None` for
    /// the page.
    scroll: Option<(f32, f32)>,
    /// Index of the sticky box around it, and whether that one sticks in
    /// the same scrollport.
    parent: Option<usize>,
    same_port: bool,
}

impl StickyBox {
    /// Shift of `boxes[index]` on screen, with that of the sticky boxes
    /// around it, at the page scroll `page`.
    pub(crate) fn total_shift(boxes: &[Self], index: usize, page: (f32, f32)) -> (i32, i32) {
        let (_, total) = Self::shifts(boxes, index, page);
        (total.0.round() as i32, total.1.round() as i32)
    }

    /// Shift of `boxes[index]` within its scrollport, and on screen.
    fn shifts(boxes: &[Self], index: usize, page: (f32, f32)) -> ((f32, f32), (f32, f32)) {
        let b = &boxes[index];
        let (in_port, total) = match b.parent {
            Some(parent) => Self::shifts(boxes, parent, page),
            None => Default::default(),
        };
        let base = if b.same_port { in_port } else { (0.0, 0.0) };
        let own = own_shift(&b.x, &b.y, b.scroll.unwrap_or(page), base);
        (
            (base.0 + own.0, base.1 + own.1),
            (total.0 + own.0, total.1 + own.1),
        )
    }
}

/// The shift of a box that a sticky box around it already moved by
/// `base`.
fn own_shift(x: &StickyAxis, y: &StickyAxis, scroll: (f32, f32), base: (f32, f32)) -> (f32, f32) {
    (x.shift(scroll.0 - base.0), y.shift(scroll.1 - base.1))
}

/// Where a walk down the box tree is: the containing block and the
/// scrollport of the boxes there.
#[derive(Clone, Copy)]
pub(crate) struct StickyFrame {
    containing: Rect,
    /// Layout position the scrollport shows at scroll offset 0.
    origin: (f32, f32),
    size: (f32, f32),
    /// Offset of the scroll container; `None` for the page.
    nested: Option<(f32, f32)>,
    page: (f32, f32),
    /// Shift of the sticky boxes around, inside the scrollport.
    base: (f32, f32),
    /// Whether there is one.
    in_sticky: bool,
}

impl StickyFrame {
    /// The frame of the children of `root`. The root scrolls with the
    /// page whatever its own `overflow`.
    pub(crate) fn new(root: &LayoutBox, view: &ScrollView<'_>) -> Self {
        Self {
            containing: root.dimensions.content,
            origin: (0.0, 0.0),
            size: view.size,
            nested: None,
            page: view.scroll,
            base: (0.0, 0.0),
            in_sticky: false,
        }
    }

    /// The shift of `b` itself (zero unless it is sticky).
    pub(crate) fn shift(&self, b: &LayoutBox) -> (f32, f32) {
        if b.style.position != Position::Sticky {
            return (0.0, 0.0);
        }
        let (x, y) = self.axes(b);
        own_shift(&x, &y, self.nested.unwrap_or(self.page), self.base)
    }

    /// `b` for the display list, below the recorded sticky box `parent`.
    pub(crate) fn sticky_box(&self, b: &LayoutBox, parent: Option<usize>) -> StickyBox {
        let (x, y) = self.axes(b);
        StickyBox {
            x,
            y,
            scroll: self.nested,
            parent,
            same_port: self.in_sticky,
        }
    }

    /// The frame of the children of `b`, itself in this frame.
    pub(crate) fn enter(&self, b: &LayoutBox, view: &ScrollView<'_>) -> Self {
        let mut inner = *self;
        // Rows and inline boxes are not containing blocks: a sticky header
        // cell stays in its table. (An item's grid area is not known here;
        // it gets the whole grid.)
        if !matches!(
            b.box_type,
            BoxType::TableRow | BoxType::Inline | BoxType::Anonymous
        ) {
            inner.containing = b.dimensions.content;
        }
        if b.style.position == Position::Sticky {
            let own = self.shift(b);
            inner.base = (self.base.0 + own.0, self.base.1 + own.1);
            inner.in_sticky = true;
        }
        if b.clips_overflow() {
            let port = b.dimensions.content;
            inner.origin = (port.x, port.y);
            inner.size = (port.width, port.height);
            inner.nested = Some(view.offset_of(b));
            inner.base = (0.0, 0.0);
            inner.in_sticky = false;
            // A scroll container holds its boxes in all it scrolls over.
            for c in &b.children {
                inner.containing = inner.containing.union(&c.dimensions.margin_box());
            }
        }
        inner
    }

    fn axes(&self, b: &LayoutBox) -> (StickyAxis, StickyAxis) {
        let (s, d) = (&b.style, &b.dimensions);
        let border = d.border_box();
        let cb = &self.containing;
        // Not the used right margin: an over-constrained block's holds
        // all the space beside the box.
        let margin_right = match s.margin_right_pct {
            Some(_) => d.margin.right,
            None => s.margin_right,
        };
        let axis = |pos, size, origin, port, insets: (Dimension, Dimension), limits: (f32, f32)| {
            let inset = |d| match d {
                Dimension::Px(v) => Some(v),
                Dimension::Percent(p) => Some(port * p / 100.0),
                _ => None,
            };
            StickyAxis {
                pos: pos - origin,
                size,
                port,
                start: inset(insets.0),
                end: inset(insets.1),
                min: limits.0.min(0.0),
                max: limits.1.max(0.0),
            }
        };
        (
            axis(
                border.x,
                border.width,
                self.origin.0,
                self.size.0,
                (s.left, s.right),
                (
                    cb.x - (border.x - d.margin.left),
                    cb.x + cb.width - (border.x + border.width + margin_right),
                ),
            ),
            axis(
                border.y,
                border.height,
                self.origin.1,
                self.size.1,
                (s.top, s.bottom),
                (
                    cb.y - (border.y - d.margin.top),
                    cb.y + cb.height - (border.y + border.height + d.margin.bottom),
                ),
            ),
        )
    }
}

/// Border box of `node` where it shows in the page, below `root`: with
/// the shifts of sticky boxes and the scrolling of the containers around
/// it.
pub(crate) fn shown_rect(root: &LayoutBox, node: NodeId, view: &ScrollView<'_>) -> Option<Rect> {
    fn find(
        b: &LayoutBox,
        node: NodeId,
        frame: Option<&StickyFrame>,
        view: &ScrollView<'_>,
        moved: (f32, f32),
    ) -> Option<Rect> {
        let shift = frame.map_or((0.0, 0.0), |f| f.shift(b));
        let moved = (moved.0 + shift.0, moved.1 + shift.1);
        if b.node == Some(node) {
            let r = b.dimensions.border_box();
            return Some(Rect::new(r.x + moved.0, r.y + moved.1, r.width, r.height));
        }
        let inner = match frame {
            Some(frame) => frame.enter(b, view),
            None => StickyFrame::new(b, view),
        };
        let scrolled = view.offset_of(b);
        let moved = (moved.0 - scrolled.0, moved.1 - scrolled.1);
        b.children
            .iter()
            .find_map(|c| find(c, node, Some(&inner), view, moved))
    }
    find(root, node, None, view, (0.0, 0.0))
}
