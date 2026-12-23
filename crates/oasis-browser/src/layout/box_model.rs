//! Box model types for the layout engine.
//!
//! Defines rectangles, edge sizes, dimensions, box types, and the layout
//! tree data structures used by block and inline layout algorithms.

use super::block::{clamp_size, content_limit, is_out_of_flow};
use super::float::FIT_EPSILON;
use super::sticky::{ScrollView, StickyFrame};
use crate::css::values::types::{PointerEvents, TransformStyle, WhiteSpace};
use crate::css::values::{
    BorderStyle, ComputedStyle, Dimension, Display, Float, Overflow, Position, SharedStyle,
    Visibility,
};
use crate::html::dom::NodeId;
use crate::image::DecodedImage;
use crate::paint::{Level, Step, region};
use oasis_types::backend::{Color, TextureId};
use std::sync::Arc;

/// A rectangle with position and size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Create a new rectangle.
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Check if a point is inside this rectangle.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    /// The rectangle `by` larger on each side.
    pub(crate) fn inflate(&self, by: f32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            (self.width + 2.0 * by).max(0.0),
            (self.height + 2.0 * by).max(0.0),
        )
    }

    /// Expand this rect to include another rect.
    ///
    /// Returns the smallest rectangle that contains both `self` and
    /// `other`. If either rect has zero area, the other is returned
    /// (with adjustments for position).
    pub fn union(&self, other: &Rect) -> Rect {
        let x1 = self.x.min(other.x);
        let y1 = self.y.min(other.y);
        let x2 = (self.x + self.width).max(other.x + other.width);
        let y2 = (self.y + self.height).max(other.y + other.height);
        Rect {
            x: x1,
            y: y1,
            width: x2 - x1,
            height: y2 - y1,
        }
    }
}

/// Edge sizes (top, right, bottom, left) used for margin, padding, border.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeSizes {
    /// Create edge sizes with all four values.
    pub fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    /// Create edge sizes with the same value on all sides.
    pub fn uniform(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    /// Total horizontal size (left + right).
    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    /// Total vertical size (top + bottom).
    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

/// Full dimensions of a layout box.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dimensions {
    pub content: Rect,
    pub padding: EdgeSizes,
    pub border: EdgeSizes,
    pub margin: EdgeSizes,
}

impl Dimensions {
    /// The padding box rect (content + padding).
    pub fn padding_box(&self) -> Rect {
        Rect {
            x: self.content.x - self.padding.left,
            y: self.content.y - self.padding.top,
            width: self.content.width + self.padding.left + self.padding.right,
            height: self.content.height + self.padding.top + self.padding.bottom,
        }
    }

    /// The border box rect (content + padding + border).
    pub fn border_box(&self) -> Rect {
        let pb = self.padding_box();
        Rect {
            x: pb.x - self.border.left,
            y: pb.y - self.border.top,
            width: pb.width + self.border.left + self.border.right,
            height: pb.height + self.border.top + self.border.bottom,
        }
    }

    /// The margin box rect (content + padding + border + margin).
    pub fn margin_box(&self) -> Rect {
        let bb = self.border_box();
        Rect {
            x: bb.x - self.margin.left,
            y: bb.y - self.margin.top,
            width: bb.width + self.margin.left + self.margin.right,
            height: bb.height + self.margin.top + self.margin.bottom,
        }
    }
}

/// Largest coordinate or size (in CSS px) a laid-out box keeps; see
/// [`LayoutBox::clamp_geometry`]. 2^25 px, about 33.5 million, matches
/// Chrome's `LayoutUnit` range and leaves `i32` headroom for paint to
/// add dozens of such values.
pub const MAX_LAYOUT_PX: f32 = 33_554_432.0;

/// Largest `colspan` honoured (HTML: values above 1000 are clamped).
pub const MAX_COLSPAN: u16 = 1000;

/// Largest `rowspan` honoured (HTML: values above 65534 are clamped).
/// Table layout further clamps a span to the rows that actually exist.
pub const MAX_ROWSPAN: u16 = 65534;

/// The HTML `colspan` / `rowspan` of a table cell box.
///
/// Every other box carries the default `1 x 1`. `rows == 0` is HTML's
/// "span to the end of the row group" (`rowspan="0"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSpan {
    /// Columns spanned, `1..=MAX_COLSPAN`.
    pub cols: u16,
    /// Rows spanned, `0..=MAX_ROWSPAN` (`0` = to the row group's last).
    pub rows: u16,
}

impl Default for CellSpan {
    fn default() -> Self {
        Self { cols: 1, rows: 1 }
    }
}

impl CellSpan {
    /// The span of a caption, which is as wide as its table.
    pub const CAPTION: Self = Self {
        cols: u16::MAX,
        rows: 1,
    };

    /// Parse `colspan` / `rowspan` attribute values with HTML's rules
    /// for non-negative integers (leading whitespace, optional `+`,
    /// digits; trailing junk ignored), clamped to the HTML limits. A
    /// missing, invalid or zero `colspan` is 1; a missing or invalid
    /// `rowspan` is 1.
    pub fn from_attrs(colspan: Option<&str>, rowspan: Option<&str>) -> Self {
        let cols = colspan
            .and_then(parse_non_negative)
            .filter(|&n| n > 0)
            .map_or(1, |n| n.min(u64::from(MAX_COLSPAN)) as u16);
        let rows = rowspan
            .and_then(parse_non_negative)
            .map_or(1, |n| n.min(u64::from(MAX_ROWSPAN)) as u16);
        Self { cols, rows }
    }
}

/// HTML "rules for parsing non-negative integers", saturating instead of
/// failing on overflow (so a 30-digit span clamps like a large one).
fn parse_non_negative(s: &str) -> Option<u64> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0C', '\r']);
    let s = s.strip_prefix('+').unwrap_or(s);
    let mut any = false;
    let mut n: u64 = 0;
    for d in s.bytes().take_while(u8::is_ascii_digit) {
        any = true;
        n = n.saturating_mul(10).saturating_add(u64::from(d - b'0'));
    }
    any.then_some(n)
}

/// The type of a layout box.
#[derive(Debug, Clone)]
pub enum BoxType {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    TableWrapper,
    /// `<thead>`, `<tbody>`, `<tfoot>`.
    TableRowGroup,
    TableRow,
    TableCell,
    ListItem {
        marker: ListMarker,
    },
    Replaced(ReplacedContent),
    Anonymous,
}

/// List item marker type.
#[derive(Debug, Clone)]
pub enum ListMarker {
    Disc,
    Circle,
    Square,
    /// Ordered counter with the style type and current value.
    Ordered(ListMarkerStyle, usize),
    None,
}

/// The formatting style for an ordered list marker.
#[derive(Debug, Clone)]
pub enum ListMarkerStyle {
    Decimal,
    DecimalLeadingZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    /// `@counter-style` name — resolved at paint time.
    Custom(String),
}

/// Content for replaced elements (img, hr, br, input, button, select).
#[derive(Debug, Clone)]
pub enum ReplacedContent {
    Image {
        width: u32,
        height: u32,
        texture: Option<TextureId>,
        alt: String,
        /// Sub-region within an atlas texture. When `Some`, the texture
        /// is a shared atlas and rendering should use `blit_sub` with
        /// these source coordinates instead of blitting the full texture.
        atlas_region: Option<crate::image_atlas::AtlasRegion>,
    },
    HorizontalRule,
    LineBreak,
    /// A text input field.
    TextInput {
        value: String,
        placeholder: String,
        size: u32,
        is_password: bool,
    },
    /// A checkbox input.
    Checkbox {
        checked: bool,
    },
    /// A radio button input.
    RadioButton {
        checked: bool,
    },
    /// A multi-line text area.
    TextArea {
        value: String,
        placeholder: String,
        rows: u32,
        cols: u32,
    },
    /// A submit/button input.
    SubmitButton {
        label: String,
    },
    /// A `<select>` dropdown box.
    SelectBox {
        /// What is selected.
        label: String,
        /// The widest option.
        widest: String,
    },
    /// A slider, `0.0..=1.0` along.
    Range {
        fraction: f32,
    },
    /// An inline `<svg>` element. Shared (`Rc`) so the display list
    /// can reference it without a deep copy.
    Svg {
        element: std::rc::Rc<crate::svg::SvgElement>,
    },
    /// A `<canvas>` element with a shared drawing state.
    Canvas {
        state: std::rc::Rc<std::cell::RefCell<crate::canvas::CanvasState>>,
    },
}

/// What is at a point of the page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hit {
    /// The deepest element or text.
    pub node: NodeId,
    /// The [`link`](LayoutBox::link) it is content of.
    pub link: Option<NodeId>,
}

/// The state of a hit test.
struct HitWalk<'v> {
    view: &'v ScrollView<'v>,
    /// The topmost hit so far in the current stacking context, with its
    /// `z-index` and place in tree order. (The walk goes from the last box
    /// to the first, so equals stay below.)
    best: Option<((Level, u32), Hit)>,
    /// Whether the point is where the current box is clipped away, and
    /// only what is fixed to the page or [`Layering::escapes`] can show.
    clipped: bool,
    /// The point, frame and `clipped` in the containing block of absolutely
    /// positioned boxes.
    containing: ((f32, f32), Option<StickyFrame>, bool),
}

impl HitWalk<'_> {
    fn offer(&mut self, level: (Level, u32), hit: Hit) {
        if self.best.is_none_or(|(best, _)| level > best) {
            self.best = Some((level, hit));
        }
    }
}

/// A single box in the layout tree.
#[derive(Debug)]
pub struct LayoutBox {
    pub box_type: BoxType,
    pub dimensions: Dimensions,
    pub children: Vec<LayoutBox>,
    pub node: Option<NodeId>,
    /// The element or text node `style` is from, where the box has the
    /// whole of it. Not always `node`: that of a text fragment is the
    /// outermost inline element around it, whatever is in between, and
    /// anonymous boxes have none.
    pub style_node: Option<NodeId>,
    pub style: SharedStyle,
    /// Text content for inline leaf boxes representing DOM text nodes.
    pub text: Option<String>,
    /// Whether this box or any descendant needs relayout.
    pub dirty: bool,
    /// GPU texture and natural (intrinsic) size of the image in each
    /// layer of the CSS background, assigned during the texture
    /// resolution pass. Empty without any.
    pub background_textures: Vec<Option<(TextureId, (u32, u32))>>,
    /// Decoded RGBA pixel data for CSS `mask-image: url(...)`. Shared
    /// via `Arc` so repeated layout rebuilds don't clone the bytes.
    /// Assigned during the texture resolution pass alongside
    /// `background_textures`. None when the style's `mask-image` is
    /// `none` / a gradient / an unresolved URL.
    pub mask_image_data: Option<Arc<DecodedImage>>,
    /// `colspan` / `rowspan` of a table cell (`1 x 1` for other boxes).
    pub cell_span: CellSpan,
    /// Sizes a flex / grid container imposes on this box, and its
    /// cached intrinsic width (see `SizingState`).
    pub sizing: SizingState,
    /// The inline content `children` were built from, for a box that
    /// established an inline formatting context: inline layout replaces
    /// `children` with positioned line fragments (words with the spaces
    /// at line ends trimmed, `<pre>` newlines consumed), and lays out
    /// from this copy again, so a second layout of the same tree (a
    /// column flex item at its flexed height, a relayout after images
    /// load) matches the first instead of gluing words together.
    pub inline_source: Option<Box<Vec<LayoutBox>>>,
    /// The `<a>` this box is content of, when that is an inline one:
    /// inline boxes leave no box behind, only what is on their lines.
    pub link: Option<NodeId>,
    /// Where the box is in its page (see `Layering`).
    pub layering: Layering,
    /// The borders of a table cell in the collapsing model, in place of
    /// those of its style: top, right, bottom, left.
    pub collapsed_borders: Option<Box<[BorderEdge; 4]>>,
    /// Whether the left and the right side of an inline box are cut off,
    /// because it goes on from the line before or on the next one. They
    /// have no border and no round corners.
    pub cut: [bool; 2],
    /// On the root box, which is `<body>`: the box of `<html>`, for the
    /// background of the canvas. It has no children.
    pub html: Option<Box<LayoutBox>>,
}

/// The look of a box's border on one side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderEdge {
    pub width: f32,
    pub style: BorderStyle,
    pub color: Color,
}

impl BorderEdge {
    pub const NONE: Self = Self {
        width: 0.0,
        style: BorderStyle::None,
        color: Color::rgba(0, 0, 0, 0),
    };

    /// The borders of a style: top, right, bottom, left.
    pub fn of(s: &ComputedStyle) -> [Self; 4] {
        [
            (s.border_top_width, s.border_top_style, s.border_top_color),
            (
                s.border_right_width,
                s.border_right_style,
                s.border_right_color,
            ),
            (
                s.border_bottom_width,
                s.border_bottom_style,
                s.border_bottom_color,
            ),
            (
                s.border_left_width,
                s.border_left_style,
                s.border_left_color,
            ),
        ]
        .map(|(width, style, color)| {
            if style == BorderStyle::None {
                Self::NONE
            } else {
                Self {
                    width,
                    style,
                    color,
                }
            }
        })
    }
}

/// What painting in stacking order needs to know of a box, found by the
/// positioning pass of layout (`layout::positioning`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Layering {
    /// Position in tree order.
    pub order: u32,
    /// Whether the box or one in it is painted by its stacking context
    /// and not by its parent. (Hanging floats are, too.)
    pub positioned: bool,
    /// Whether the box or one in it is `position: fixed` in the page, and
    /// may show where the boxes around it do not.
    pub fixed: bool,
    /// The rows of the page the box and all in it show in, from the first
    /// up to the last. `None` when that takes more than layout to know
    /// (transforms, sticky and fixed boxes, absolutely positioned ones that
    /// scroll with a box further out), or was not looked at
    /// ([`LayoutBox::measure_rows`]).
    pub rows: Option<(f32, f32)>,
    /// The columns, the same way; only of meaning when `rows` is known.
    pub columns: (f32, f32),
    /// Whether an absolutely positioned box in it has its containing block
    /// outside, and may show where this box clips.
    pub escapes: bool,
    /// Whether it is a float that reaches below its parent, beside the
    /// blocks after that: their backgrounds are under it.
    pub hangs: bool,
}

/// Inline layout clones each inline-block with its subtree, so this must
/// get to the DOM depth cap on the UI thread's stack. A derived `clone`
/// keeps several boxes (some KB) per level on it; here the recursion only
/// goes through [`clone_boxes`], which holds none.
impl Clone for LayoutBox {
    fn clone(&self) -> Self {
        let mut b = self.clone_childless();
        clone_descendants(self, &mut b);
        b
    }
}

/// Give `to`, a childless clone of `from`, clones of its descendants.
fn clone_descendants(from: &LayoutBox, to: &mut LayoutBox) {
    to.children = clone_boxes(&from.children);
    if let Some(source) = &from.inline_source {
        to.inline_source = Some(Box::new(clone_boxes(source)));
    }
    to.html.clone_from(&from.html);
}

fn clone_boxes(from: &[LayoutBox]) -> Vec<LayoutBox> {
    #[inline(never)]
    fn push_childless(out: &mut Vec<LayoutBox>, b: &LayoutBox) {
        out.push(b.clone_childless());
    }
    let mut out = Vec::with_capacity(from.len());
    for b in from {
        push_childless(&mut out, b);
        if let Some(to) = out.last_mut() {
            clone_descendants(b, to);
        }
    }
    out
}

/// Layout-time sizing state of a box that is not part of its style.
///
/// A flex container resolves an item's main size and a grid container
/// stretches an item to its cell; both hand the result to the item's
/// layout here instead of rewriting the item's `style.width` /
/// `style.height`, so a later layout of the same tree (a relayout after
/// images load, the item's own measuring pass) still sees the author's
/// sizes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SizingState {
    /// Content-box width the box must take, overriding `width`.
    pub forced_width: Option<f32>,
    /// Content-box height the box must take, overriding `height`.
    pub forced_height: Option<f32>,
    /// Cached intrinsic widths of the box's content and the layout pass
    /// they were measured in (`layout::intrinsic`); stale in any other
    /// pass.
    pub intrinsic: Option<(u32, IntrinsicWidths)>,
    /// Cached content-sized height of a flex item; see [`AutoHeight`].
    pub auto_height: Option<AutoHeight>,
    /// What the box was last laid out for as a flex / grid item, so an
    /// identical layout can be skipped (the pass and [`ItemConstraint`]).
    pub laid_out: Option<(u32, ItemConstraint)>,
}

/// Min-content and max-content width of a box's content, in CSS px.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IntrinsicWidths {
    /// Narrowest the content gets without overflowing: its widest
    /// unbreakable run.
    pub min: f32,
    /// Width at which nothing wraps.
    pub max: f32,
}

/// The sizes a flex / grid container lays an item out for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemConstraint {
    /// Width percentages resolve against.
    pub containing_width: f32,
    /// Content-box width.
    pub width: f32,
    /// Content-box height, when stretched or flexed.
    pub height: Option<f32>,
}

/// An item's content-box height when nothing forces one, valid for one
/// layout pass and one [`ItemConstraint`] (with no height).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoHeight {
    pub pass: u32,
    pub constraint: ItemConstraint,
    /// Used height (`height`, `min-height` and `max-height` applied).
    pub used: f32,
    /// Height of the content itself.
    pub content: f32,
}

impl LayoutBox {
    /// This box without its descendants.
    pub(crate) fn clone_childless(&self) -> Self {
        Self {
            box_type: self.box_type.clone(),
            dimensions: self.dimensions.clone(),
            children: Vec::new(),
            node: self.node,
            style_node: self.style_node,
            link: self.link,
            layering: self.layering,
            style: self.style.clone(),
            text: self.text.clone(),
            dirty: self.dirty,
            background_textures: self.background_textures.clone(),
            mask_image_data: self.mask_image_data.as_ref().map(Arc::clone),
            cell_span: self.cell_span,
            sizing: self.sizing,
            inline_source: None,
            collapsed_borders: self.collapsed_borders.clone(),
            cut: self.cut,
            html: None,
        }
    }

    /// The box's borders, as they are drawn: top, right, bottom, left.
    pub fn border_edges(&self) -> [BorderEdge; 4] {
        match &self.collapsed_borders {
            Some(edges) => **edges,
            None => BorderEdge::of(&self.style),
        }
    }

    /// Create a new layout box with the given type, style, and DOM node.
    pub fn new(box_type: BoxType, style: impl Into<SharedStyle>, node: Option<NodeId>) -> Self {
        Self {
            box_type,
            dimensions: Dimensions::default(),
            children: Vec::new(),
            node,
            style_node: node,
            style: style.into(),
            text: None,
            dirty: true,
            background_textures: Vec::new(),
            mask_image_data: None,
            cell_span: CellSpan::default(),
            sizing: SizingState::default(),
            inline_source: None,
            link: None,
            layering: Layering::default(),
            collapsed_borders: None,
            cut: [false; 2],
            html: None,
        }
    }

    /// The box's definite content-box height, if it has one: a size its
    /// flex or grid container forced on it, or an explicit `px` height
    /// (within its limits, resolved for `box-sizing`; `dimensions` must already hold its edges).
    pub(crate) fn definite_content_height(&self) -> Option<f32> {
        if let Some(h) = self.sizing.forced_height {
            return Some(h);
        }
        let d = &self.dimensions;
        let edges = d.padding.vertical() + d.border.vertical();
        let px = |size| match size {
            Dimension::Px(_) => content_limit(size, None, edges, &self.style),
            _ => None,
        };
        let height = px(self.style.height)?;
        Some(clamp_size(
            height,
            px(self.style.min_height),
            px(self.style.max_height),
        ))
    }

    /// Whether the box's height is `auto` and not forced by its
    /// container.
    pub(crate) fn has_auto_height(&self) -> bool {
        self.sizing.forced_height.is_none() && matches!(self.style.height, Dimension::Auto)
    }

    /// Saturate every box's geometry to `±MAX_LAYOUT_PX` (and `NaN` to
    /// 0) once layout is done.
    ///
    /// Layout runs in `f32` and tolerates `width: 1e30px`, but paint
    /// converts to `i32` and adds a few coordinates together; without a
    /// bound those sums overflow. This is the same saturation Chrome's
    /// fixed-point `LayoutUnit` applies. Iterative, so DOM depth does not
    /// grow the stack.
    pub fn clamp_geometry(&mut self) {
        fn c(v: &mut f32) {
            *v = if v.is_nan() {
                0.0
            } else {
                v.clamp(-MAX_LAYOUT_PX, MAX_LAYOUT_PX)
            };
        }
        fn edges(e: &mut EdgeSizes) {
            for v in [&mut e.top, &mut e.right, &mut e.bottom, &mut e.left] {
                c(v);
            }
        }
        let mut stack: Vec<&mut LayoutBox> = vec![self];
        while let Some(b) = stack.pop() {
            let d = &mut b.dimensions;
            for v in [
                &mut d.content.x,
                &mut d.content.y,
                &mut d.content.width,
                &mut d.content.height,
            ] {
                c(v);
            }
            edges(&mut d.padding);
            edges(&mut d.border);
            edges(&mut d.margin);
            stack.extend(b.children.iter_mut());
        }
    }

    /// Note the [`Layering::rows`] of this box and those in it, for the
    /// recorder to pass over what is not in view, and hit testing what is
    /// not at the point. Like the rest of
    /// [`Layering`] this depends on styles that do not affect layout, so a
    /// restyle has to call it too.
    pub(crate) fn measure_rows(&mut self) {
        let style = &self.style;
        let stays = !matches!(style.position, Position::Sticky | Position::Fixed)
            && !self.layering.escapes
            && style.transforms.is_empty()
            && style.perspective.is_none()
            && style.transform_style == TransformStyle::Flat;
        let clips = self.clips_overflow() && !self.layering.fixed;
        let own = self.painted_box();
        let mut rows = stays.then_some((own.y, own.y + own.height));
        let mut columns = (own.x, own.x + own.width);
        for child in &mut self.children {
            child.measure_rows();
            if clips {
                continue;
            }
            rows = match (rows, child.layering.rows) {
                (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
                _ => None,
            };
            let c = child.layering.columns;
            columns = (columns.0.min(c.0), columns.1.max(c.1));
        }
        let blur = crate::paint::filter_chain::blur_reach(&self.style.filters) as f32;
        self.layering.rows = rows.map(|(top, bottom)| (top - blur, bottom + blur));
        self.layering.columns = (columns.0 - blur, columns.1 + blur);
    }

    /// What the box itself paints on, without its content: its border box,
    /// shadows and outline. (Text and markers stay in as much space as
    /// the margins take.)
    pub(crate) fn painted_box(&self) -> Rect {
        let (d, style) = (&self.dimensions, &self.style);
        let border = d.border_box();
        let margin = d.margin_box();
        let text = Rect::new(
            d.content.x,
            d.content.y,
            margin.width.max(0.0),
            margin.height.max(0.0),
        );
        let mut all = border.union(&text);
        let mut add = |dx: f32, dy: f32, reach: f32| {
            let moved = Rect::new(border.x + dx, border.y + dy, border.width, border.height);
            all = all.union(&moved.inflate(reach));
        };
        for s in style.box_shadow.iter().filter(|s| !s.inset) {
            add(
                s.offset_x,
                s.offset_y,
                s.blur.clamp(0.0, crate::paint::shadow::MAX_BLUR) + s.spread,
            );
        }
        if style.outline_width > 0.0 && style.outline_style != BorderStyle::None {
            add(0.0, 0.0, style.outline_offset + style.outline_width);
        }
        all
    }

    /// [`painted_box`](Self::painted_box) and the content that overflows
    /// it; `None` when some of that may be anywhere.
    pub(crate) fn painted_extent(&self) -> Option<Rect> {
        let mut all = self.painted_box();
        if self.layering.fixed || self.layering.escapes {
            return None;
        }
        if self.clips_overflow() {
            return Some(all);
        }
        for child in &self.children {
            let (top, bottom) = child.layering.rows?;
            let (left, right) = child.layering.columns;
            all = all.union(&Rect::new(left, top, right - left, bottom - top));
        }
        Some(all)
    }

    /// Returns true if this box is a block-level box.
    pub fn is_block_level(&self) -> bool {
        if let BoxType::Replaced(content) = &self.box_type {
            // (`<br>` breaks a line whatever its `display`.)
            return match content {
                ReplacedContent::HorizontalRule => true,
                ReplacedContent::LineBreak => false,
                // (Absolute positioning blockifies, CSS 2.1 §9.7.)
                _ if is_out_of_flow(self) => true,
                _ => matches!(
                    self.style.display,
                    Display::Block
                        | Display::FlowRoot
                        | Display::ListItem
                        | Display::Flex
                        | Display::Grid
                        | Display::Table
                ),
            };
        }
        if self.is_inline_container() {
            return false;
        }
        matches!(
            self.box_type,
            BoxType::Block
                | BoxType::Flex
                | BoxType::Grid
                | BoxType::ListItem { .. }
                | BoxType::TableWrapper
                | BoxType::Anonymous
        )
    }

    /// Whether this is an `inline-flex` or `inline-grid` box, which sits on
    /// a line like an inline-block.
    pub(crate) fn is_inline_container(&self) -> bool {
        matches!(
            self.style.display,
            Display::InlineFlex | Display::InlineGrid
        ) && matches!(self.box_type, BoxType::Flex | BoxType::Grid)
            && !self.takes_no_space()
    }

    /// Whether the box lays its children out in lines. The tree builder
    /// does not mix the two kinds: beside a block, inline content is
    /// wrapped in an anonymous box, with the floats in the middle of it.
    pub(crate) fn holds_inline_content(&self) -> bool {
        // (After a layout the children are line fragments, or nothing.)
        self.inline_source.is_some()
            || self
                .children
                .iter()
                .any(|c| !c.is_block_level() && c.style.float == Float::None)
    }

    /// Whether the box is a block that takes part in normal flow: neither
    /// a float nor absolutely positioned.
    pub(crate) fn is_in_flow_block(&self) -> bool {
        self.is_block_level() && !self.takes_no_space()
    }

    /// Whether the box takes no height in its parent: floats and
    /// absolutely positioned blocks.
    pub(crate) fn takes_no_space(&self) -> bool {
        self.style.float != Float::None || is_out_of_flow(self)
    }

    /// Returns true if this box is inline-level.
    pub fn is_inline_level(&self) -> bool {
        matches!(self.box_type, BoxType::Inline | BoxType::InlineBlock)
    }

    /// Mark this box and all descendants as clean (layout complete).
    pub fn mark_clean(&mut self) {
        self.dirty = false;
        for child in &mut self.children {
            child.mark_clean();
        }
    }

    /// Mark this box as needing relayout.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Recursively clear the dirty flag on this box and all descendants.
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
        for child in &mut self.children {
            child.clear_dirty();
        }
    }

    /// Check whether this box or any descendant is dirty.
    pub fn any_dirty(&self) -> bool {
        if self.dirty {
            return true;
        }
        self.children.iter().any(|c| c.any_dirty())
    }

    /// Whether this box clips its contents (`overflow` other than
    /// `visible`), so no descendant can paint or be hit outside it.
    ///
    /// Otherwise descendants may overflow the box: a `height: 100%`
    /// `<body>` holding a whole article, negative margins, positioned
    /// children. Culling and hit testing must not stop at such a box's
    /// own bounds.
    pub fn clips_overflow(&self) -> bool {
        self.style.overflow != Overflow::Visible
    }

    /// Height of the scrollable document laid out under this (root) box:
    /// from the root's margin-box top down to the lowest margin-box edge
    /// of the root or of any descendant that overflows visibly.
    ///
    /// The root's own height isn't enough: pages like Wikipedia set
    /// `html, body { height: 100% }`, which pins the root box to the
    /// viewport while the article overflows it, and the document must
    /// still scroll to the end of that overflow. Like the viewport, the
    /// root scrolls its overflow even when it clips it. Fixed-position
    /// boxes are anchored to the viewport and never extend the document.
    pub fn scrollable_height(&self) -> f32 {
        fn overflow_bottom(b: &LayoutBox) -> f32 {
            let mb = b.dimensions.margin_box();
            let own = mb.y + mb.height;
            if b.clips_overflow() {
                return own;
            }
            b.children
                .iter()
                .filter(|c| c.style.position != Position::Fixed)
                .map(overflow_bottom)
                .fold(own, f32::max)
        }
        let mb = self.dimensions.margin_box();
        let bottom = self
            .children
            .iter()
            .filter(|c| c.style.position != Position::Fixed)
            .map(overflow_bottom)
            .fold(mb.y + mb.height, f32::max);
        bottom - mb.y
    }

    /// Find the deepest DOM node at the given point. Returns `None`
    /// if the point is outside the layout tree or no box with a DOM
    /// node ID contains it.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_test_in(
            x,
            y,
            &ScrollView {
                scroll: (0.0, 0.0),
                size: (f32::INFINITY, f32::INFINITY),
                nested: &std::collections::HashMap::new(),
            },
        )
    }

    /// [`hit_test`](Self::hit_test) in a page scrolled as `view` says:
    /// sticky and fixed boxes are found where they show, and the content
    /// of scroll containers where it is scrolled to. `(x, y)` counts from
    /// the top left of the page, not of the viewport.
    pub(crate) fn hit_test_in(&self, x: f32, y: f32, view: &ScrollView<'_>) -> Option<NodeId> {
        self.hit_in(x, y, view).map(|hit| hit.node)
    }

    /// The topmost thing at a point; see
    /// [`hit_test_in`](Self::hit_test_in).
    pub(crate) fn hit_in(&self, x: f32, y: f32, view: &ScrollView<'_>) -> Option<Hit> {
        let mut walk = HitWalk {
            view,
            best: None,
            clipped: false,
            containing: ((x, y), None, false),
        };
        self.hit_box((x, y), None, None, true, &mut walk)
    }

    /// The hit in this box, at `point` in the coordinates of its parent
    /// (`parent` is what a hit there gives). With `isolated` that is the
    /// topmost one of the whole stacking context; else boxes that its
    /// stacking context paints are offered to `walk` instead.
    fn hit_box(
        &self,
        point: (f32, f32),
        frame: Option<&StickyFrame>,
        parent: Option<Hit>,
        isolated: bool,
        walk: &mut HitWalk<'_>,
    ) -> Option<Hit> {
        let clipped = walk.clipped;
        let containing = walk.containing;
        let (mut point, mut frame) = (point, frame);
        if self.style.position == Position::Absolute {
            point = containing.0;
            frame = containing.1.as_ref().or(frame);
            walk.clipped = containing.2;
        }
        if frame.is_some_and(|f| f.fixes_to_page(self)) {
            walk.clipped = false;
        }
        let outer = isolated.then(|| walk.best.take());
        let mut hit = self.hit_contents(point, frame, parent, isolated, walk);
        if let Some(outer) = outer {
            hit = std::mem::replace(&mut walk.best, outer).map(|(_, hit)| hit);
        }
        walk.clipped = clipped;
        walk.containing = containing;
        hit
    }

    fn hit_contents(
        &self,
        (x, y): (f32, f32),
        frame: Option<&StickyFrame>,
        parent: Option<Hit>,
        isolated: bool,
        walk: &mut HitWalk<'_>,
    ) -> Option<Hit> {
        let escapes = self.layering.fixed || self.layering.escapes;
        if walk.clipped && !escapes {
            return None;
        }
        let shift = frame.map_or((0.0, 0.0), |f| f.shift(self));
        let (x, y) = (x - shift.0, y - shift.1);
        // If this box has CSS transforms, apply the inverse transform
        // to the test point so AABB check works in local coordinates.
        let border = self.dimensions.border_box();
        let (x, y) = match crate::paint::element_matrix(self, &border) {
            Some(m) => crate::paint::projected::Projection::new(&m).point_under(x, y)?,
            None => (x, y),
        };
        // (`clip-path` cuts off everything in the box.)
        if let Some(shape) = &self.style.clip_path
            && !region::contains(&region::clip_path(shape, &border), x, y)
        {
            return None;
        }
        let inside = x >= border.x
            && x < border.x + border.width
            && y >= border.y
            && y < border.y + border.height
            && region::inside_corners(&border, &self.style.border_radius, x, y);
        // A point outside this box can still land on a descendant that
        // overflows it, unless the box clips (or has nothing to overflow).
        if !inside {
            if self.children.is_empty() {
                return None;
            }
            if self.clips_overflow() {
                if !escapes {
                    return None;
                }
                walk.clipped = true;
            }
        }

        // (Generated and anonymous boxes stand for the element they are
        // in. The `node` of a text is the outermost inline element, and
        // the box of an inline element in a line has none.)
        let own = Hit {
            node: self.style_node.or(self.node).or(parent.map(|p| p.node))?,
            link: self.link.or(parent.and_then(|p| p.link)),
        };
        let scrolled = walk.view.offset_of(self);
        let point = (x + scrolled.0, y + scrolled.1);
        let inner = match frame {
            Some(frame) => frame.enter(self, walk.view),
            None => StickyFrame::new(self, walk.view),
        };
        if super::positioning::contains_absolute_boxes(self) {
            walk.containing = (point, Some(inner), walk.clipped);
        }
        // In reverse paint order: floats (in-flow blocks beside a float
        // extend under it), then the other in-flow boxes, later siblings
        // first.
        let items = crate::paint::sorts_items(self);
        let mut content = None;
        for floats in [true, false] {
            for child in self.children.iter().rev() {
                // (A pixel more: the rows of boxes in it are sums, too.)
                let y = match child.style.position {
                    Position::Absolute => walk.containing.0.1,
                    _ => point.1,
                };
                let elsewhere = |(top, bottom)| y < top - 1.0 || y > bottom + 1.0;
                if child.layering.rows.is_some_and(elsewhere)
                    || (child.style.float != Float::None) != floats
                    || (content.is_some() && !child.layering.positioned)
                {
                    continue;
                }
                let Some((level, isolated)) = crate::paint::stack_level(child, items) else {
                    let hit = child.hit_box(point, Some(&inner), Some(own), false, walk);
                    content = content.or(hit);
                    continue;
                };
                if let Some(hit) = child.hit_box(point, Some(&inner), Some(own), isolated, walk) {
                    walk.offer((level, child.layering.order), hit);
                }
            }
        }
        // (Clipped here means that the point is not inside.)
        let shows = inside
            && !walk.clipped
            && self.style.visibility == Visibility::Visible
            && self.style.pointer_events != PointerEvents::None;
        let own = shows.then_some(own);
        if !isolated {
            return content.or(own);
        }
        // Negative levels are between the box and its content.
        if let Some(hit) = content {
            walk.offer((Level(0, Step::Flow), self.layering.order), hit);
        }
        if let Some(hit) = own {
            walk.offer((Level(i32::MIN, Step::Flow), 0), hit);
        }
        None
    }

    /// Mark a specific node and its ancestors as dirty.
    pub fn mark_node_dirty(&mut self, target_node: NodeId) -> bool {
        if self.node == Some(target_node) {
            self.dirty = true;
            return true;
        }
        for child in &mut self.children {
            if child.mark_node_dirty(target_node) {
                self.dirty = true;
                return true;
            }
        }
        false
    }
}

/// How far a fragment reaches above and below the baseline of its line.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Extent {
    pub above: f32,
    pub below: f32,
    pub snap: Snap,
}

/// Which edge of the line a fragment is aligned to instead of the baseline
/// (`vertical-align: top | bottom`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Snap {
    #[default]
    None,
    Top,
    Bottom,
}

/// A line box containing inline fragments.
#[derive(Debug, Clone)]
pub struct LineBox {
    pub fragments: Vec<InlineFragment>,
    pub width: f32,
    /// Distance of the line's start from the content box's left edge
    /// (`text-indent`, left floats).
    pub offset: f32,
    /// Lowest y the line may start at: below the floats it did not fit
    /// beside or a `<br clear>` cleared.
    pub min_y: f32,
    /// Reach of the baseline-aligned content, strut included.
    pub above: f32,
    pub below: f32,
    /// Height of the tallest fragment aligned to the top and to the bottom
    /// of the line.
    snapped: (f32, f32),
    /// Whether anything is on the line besides the places of absolutely
    /// positioned boxes.
    has_content: bool,
    /// Whether the line may end before the next fragment: there is more on
    /// it than starts of elements and the space removed from its start.
    may_break: bool,
    /// Leading space of the first fragment, removed when the line is
    /// positioned, so it does not count against the width.
    lead: f32,
    /// Total width of the fragments as they were added (summing them for
    /// every fragment that joins made long lines quadratic).
    filled: f32,
}

impl LineBox {
    /// Create a new empty line box with the given available width, as
    /// tall as `strut`.
    pub fn new(available_width: f32, strut: Extent) -> Self {
        Self {
            fragments: Vec::new(),
            width: available_width,
            offset: 0.0,
            min_y: f32::MIN,
            above: strut.above,
            below: strut.below,
            snapped: (0.0, 0.0),
            has_content: false,
            may_break: false,
            lead: 0.0,
            filled: 0.0,
        }
    }

    /// The line's height (CSS 2.1 §10.8).
    pub fn height(&self) -> f32 {
        (self.baseline() + self.below).max(self.snapped.0).max(0.0)
    }

    /// The baseline's distance from the top. (A tall fragment at the bottom
    /// makes room above the others, one at the top below them.)
    fn baseline(&self) -> f32 {
        self.above.max(self.snapped.1 - self.below)
    }

    /// The height with something that reaches as far as `extent` on it.
    pub fn height_with(&self, extent: Extent) -> f32 {
        let mut line = Self::new(0.0, Extent::default());
        (line.above, line.below, line.snapped) = (self.above, self.below, self.snapped);
        line.reach(extent);
        line.height()
    }

    fn reach(&mut self, extent: Extent) {
        let height = extent.above + extent.below;
        match extent.snap {
            Snap::None => {
                self.above = self.above.max(extent.above);
                self.below = self.below.max(extent.below);
            },
            Snap::Top => self.snapped.0 = self.snapped.0.max(height),
            Snap::Bottom => self.snapped.1 = self.snapped.1.max(height),
        }
    }

    /// Top of a fragment from the top of the line.
    pub fn top_of(&self, extent: Extent) -> f32 {
        match extent.snap {
            Snap::None => self.baseline() - extent.above,
            Snap::Top => 0.0,
            Snap::Bottom => self.height() - extent.above - extent.below,
        }
    }

    /// The current used width of this line (sum of fragment widths).
    pub fn used_width(&self) -> f32 {
        self.fragments.iter().map(InlineFragment::width).sum()
    }

    /// Keep the line although nothing is on it: a forced break ended it.
    pub(super) fn mark_used(&mut self) {
        self.has_content = true;
    }

    /// Returns true if nothing is on this line.
    pub fn is_empty(&self) -> bool {
        !self.has_content
    }

    /// Whether the line takes the next fragment however wide that is.
    pub(super) fn takes_anything(&self) -> bool {
        !self.may_break
    }

    /// Whether something `width` wide fits on this line, `false` if the
    /// line is full and a new line should be started. (One without content
    /// takes anything.) `spaces` gives its leading and trailing collapsible
    /// space: one at either end of the line is removed and takes no
    /// room, so a line exactly as wide as its text holds it. (Asked for
    /// only when that decides.)
    pub fn fits(&mut self, width: f32, spaces: impl FnOnce() -> (f32, f32)) -> bool {
        let end = self.filled - self.lead + width;
        // (Slack for a width that went through a few f32 roundings since
        // it was measured from the same fragments: shrink-to-fit.)
        let limit = self.width + FIT_EPSILON;
        if self.takes_anything() {
            self.lead = self.lead.max(spaces().0);
        } else if end > limit {
            // (Nothing but such a space, or nothing at all, always fits.)
            let trail = spaces().1;
            return end - trail <= limit || width <= trail;
        }
        true
    }

    /// Whether a float `width` wide fits beside what the line holds, less
    /// the collapsible space `trail` it ends in.
    pub(super) fn has_room(&self, width: f32, trail: f32) -> bool {
        self.filled - self.lead - trail + width <= self.width + FIT_EPSILON
    }

    /// Add a fragment at the end of the line.
    pub fn push(&mut self, fragment: InlineFragment) {
        if let Some(extent) = fragment.extent() {
            self.reach(extent);
            self.has_content = true;
        }
        self.may_break |= !fragment.is_edge()
            && !matches!(fragment, InlineFragment::OutOfFlow { .. })
            && !fragment.is_collapsible_space();
        self.filled += fragment.width();
        self.fragments.push(fragment);
    }
}

/// A fragment of inline content within a line box.
// (Nearly all of them are words of text, the largest variant: a box around
// its style would only add an allocation per word.)
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum InlineFragment {
    Text {
        text: String,
        x: f32,
        width: f32,
        style: SharedStyle,
        node: Option<NodeId>,
        /// [`LayoutBox::link`] of the text.
        link: Option<NodeId>,
        /// See [`LayoutBox::style_node`].
        style_node: Option<NodeId>,
        /// When true, this fragment originated from a soft-hyphen split
        /// and a visible "-" should be appended when it ends a line.
        soft_hyphen: bool,
        /// Whether it is the first of its text node: the line can only
        /// break before it if the text on both sides allows.
        run_start: bool,
        extent: Extent,
    },
    InlineBox {
        layout_box: Box<LayoutBox>,
        extent: Extent,
    },
    ReplacedInline {
        x: f32,
        /// Without content of its own; as `width` x `height` says.
        layout_box: Box<LayoutBox>,
        extent: Extent,
    },
    /// Where an inline element with a background, borders, padding, ...
    /// starts.
    Open {
        x: f32,
        /// The element's box, with its edges.
        layout_box: Box<LayoutBox>,
        extent: Extent,
    },
    /// Where it ends.
    Close {
        x: f32,
        /// Right margin.
        margin: f32,
        /// Right border and padding.
        edges: f32,
    },
    /// A float or an absolutely positioned block among the inline
    /// content. Line breaking places it. Only one that would be on a line
    /// itself stays in one, for its static position.
    OutOfFlow {
        x: f32,
        /// Whether an inline element around it is its containing block.
        in_relative: bool,
        layout_box: Box<LayoutBox>,
    },
}

impl InlineFragment {
    /// Whether this is only space that is dropped at the start of a line.
    fn is_collapsible_space(&self) -> bool {
        matches!(self, InlineFragment::Text { text, style, .. }
            if text.bytes().all(|b| b == b' ')
                && !matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap))
    }

    /// The width of this fragment.
    pub fn width(&self) -> f32 {
        match self {
            InlineFragment::Text { width, .. } => *width,
            InlineFragment::InlineBox { layout_box, .. }
            | InlineFragment::ReplacedInline { layout_box, .. } => {
                layout_box.dimensions.margin_box().width
            },
            InlineFragment::Open { layout_box, .. } => {
                let d = &layout_box.dimensions;
                d.margin.left + d.border.left + d.padding.left
            },
            InlineFragment::Close { margin, edges, .. } => margin + edges,
            InlineFragment::OutOfFlow { .. } => 0.0,
        }
    }

    /// Its reach on the line; `None` when it is not on it.
    pub fn extent(&self) -> Option<Extent> {
        match self {
            InlineFragment::Text { extent, .. }
            | InlineFragment::InlineBox { extent, .. }
            | InlineFragment::ReplacedInline { extent, .. }
            | InlineFragment::Open { extent, .. } => Some(*extent),
            InlineFragment::Close { .. } => Some(Extent {
                above: f32::MIN,
                below: f32::MIN,
                snap: Snap::None,
            }),
            InlineFragment::OutOfFlow { .. } => None,
        }
    }

    /// Whether this is the start or end of an element.
    pub fn is_edge(&self) -> bool {
        matches!(
            self,
            InlineFragment::Open { .. } | InlineFragment::Close { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::ComputedStyle;

    #[test]
    fn rect_contains_point() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        // Inside
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(50.0, 40.0));
        assert!(r.contains(109.9, 69.9));
        // Outside
        assert!(!r.contains(9.9, 20.0));
        assert!(!r.contains(10.0, 19.9));
        assert!(!r.contains(110.0, 20.0));
        assert!(!r.contains(10.0, 70.0));
    }

    #[test]
    fn rect_contains_zero_size() {
        let r = Rect::new(5.0, 5.0, 0.0, 0.0);
        assert!(!r.contains(5.0, 5.0));
    }

    #[test]
    fn dimensions_padding_box() {
        let d = Dimensions {
            content: Rect::new(20.0, 30.0, 100.0, 50.0),
            padding: EdgeSizes::new(5.0, 10.0, 5.0, 10.0),
            border: EdgeSizes::default(),
            margin: EdgeSizes::default(),
        };
        let pb = d.padding_box();
        assert_eq!(pb.x, 10.0); // 20 - 10
        assert_eq!(pb.y, 25.0); // 30 - 5
        assert_eq!(pb.width, 120.0); // 100 + 10 + 10
        assert_eq!(pb.height, 60.0); // 50 + 5 + 5
    }

    #[test]
    fn dimensions_border_box() {
        let d = Dimensions {
            content: Rect::new(30.0, 30.0, 100.0, 50.0),
            padding: EdgeSizes::new(5.0, 5.0, 5.0, 5.0),
            border: EdgeSizes::new(2.0, 2.0, 2.0, 2.0),
            margin: EdgeSizes::default(),
        };
        let bb = d.border_box();
        assert_eq!(bb.x, 23.0); // 30 - 5 - 2
        assert_eq!(bb.y, 23.0); // 30 - 5 - 2
        assert_eq!(bb.width, 114.0); // 100 + 10 + 4
        assert_eq!(bb.height, 64.0); // 50 + 10 + 4
    }

    #[test]
    fn dimensions_margin_box() {
        let d = Dimensions {
            content: Rect::new(50.0, 50.0, 100.0, 40.0),
            padding: EdgeSizes::new(5.0, 5.0, 5.0, 5.0),
            border: EdgeSizes::new(1.0, 1.0, 1.0, 1.0),
            margin: EdgeSizes::new(10.0, 10.0, 10.0, 10.0),
        };
        let mb = d.margin_box();
        // padding_box.x = 50 - 5 = 45
        // border_box.x  = 45 - 1 = 44
        // margin_box.x  = 44 - 10 = 34
        assert_eq!(mb.x, 34.0);
        assert_eq!(mb.y, 34.0);
        // padding_box.width = 100 + 5 + 5 = 110
        // border_box.width  = 110 + 1 + 1 = 112
        // margin_box.width  = 112 + 10 + 10 = 132
        assert_eq!(mb.width, 132.0);
        // padding_box.height = 40 + 5 + 5 = 50
        // border_box.height  = 50 + 1 + 1 = 52
        // margin_box.height  = 52 + 10 + 10 = 72
        assert_eq!(mb.height, 72.0);
    }

    #[test]
    fn edge_sizes_default_is_zero() {
        let e = EdgeSizes::default();
        assert_eq!(e.top, 0.0);
        assert_eq!(e.right, 0.0);
        assert_eq!(e.bottom, 0.0);
        assert_eq!(e.left, 0.0);
    }

    #[test]
    fn edge_sizes_horizontal_vertical() {
        let e = EdgeSizes::new(3.0, 7.0, 4.0, 6.0);
        assert_eq!(e.horizontal(), 13.0);
        assert_eq!(e.vertical(), 7.0);
    }

    #[test]
    fn rect_union() {
        let a = Rect::new(10.0, 20.0, 30.0, 40.0);
        let b = Rect::new(5.0, 25.0, 50.0, 10.0);
        let u = a.union(&b);
        assert_eq!(u.x, 5.0);
        assert_eq!(u.y, 20.0);
        // right edge: max(10+30=40, 5+50=55) = 55; width = 55 - 5 = 50
        assert_eq!(u.width, 50.0);
        // bottom edge: max(20+40=60, 25+10=35) = 60; height = 60 - 20 = 40
        assert_eq!(u.height, 40.0);
    }

    #[test]
    fn rect_union_same_rect() {
        let r = Rect::new(10.0, 10.0, 50.0, 50.0);
        let u = r.union(&r);
        assert_eq!(u, r);
    }

    #[test]
    fn layout_box_constructor() {
        let style = ComputedStyle::default();
        let lb = LayoutBox::new(BoxType::Block, style.clone(), Some(42));
        assert!(lb.is_block_level());
        assert!(!lb.is_inline_level());
        assert!(lb.children.is_empty());
        assert_eq!(lb.node, Some(42));
    }

    #[test]
    fn line_box_try_add() {
        let style = ComputedStyle::default();
        let mut line = LineBox::new(100.0, Extent::default());
        assert!(line.is_empty());

        let frag1 = InlineFragment::Text {
            text: "Hello".into(),
            x: 0.0,
            width: 40.0,
            style: style.clone().into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
            run_start: true,
            extent: Extent::default(),
        };
        assert!(line.fits(frag1.width(), || (0.0, 0.0)));
        line.push(frag1);
        assert_eq!(line.used_width(), 40.0);

        let frag2 = InlineFragment::Text {
            text: "World".into(),
            x: 0.0,
            width: 40.0,
            style: style.clone().into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
            run_start: true,
            extent: Extent::default(),
        };
        assert!(line.fits(frag2.width(), || (0.0, 0.0)));
        line.push(frag2);
        assert_eq!(line.used_width(), 80.0);

        // This one should not fit (80 + 30 > 100).
        let frag3 = InlineFragment::Text {
            text: "!".into(),
            x: 0.0,
            width: 30.0,
            style: style.into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
            run_start: true,
            extent: Extent::default(),
        };
        assert!(!line.fits(frag3.width(), || (0.0, 0.0)));
    }

    #[test]
    fn line_box_first_fragment_always_fits() {
        let style = ComputedStyle::default();
        let mut line = LineBox::new(50.0, Extent::default());
        // Even if wider than the line, the first fragment always fits
        // to avoid infinite loops.
        let frag = InlineFragment::Text {
            text: "VeryLongWord".into(),
            x: 0.0,
            width: 200.0,
            style: style.into(),
            node: None,
            link: None,
            style_node: None,
            soft_hyphen: false,
            run_start: true,
            extent: Extent::default(),
        };
        assert!(line.fits(frag.width(), || (0.0, 0.0)));
        line.push(frag);
    }

    mod prop {
        use super::*;
        use proptest::prelude::*;

        fn arb_edge() -> impl Strategy<Value = EdgeSizes> {
            (0.0f32..100.0, 0.0f32..100.0, 0.0f32..100.0, 0.0f32..100.0)
                .prop_map(|(t, r, b, l)| EdgeSizes::new(t, r, b, l))
        }

        fn arb_rect() -> impl Strategy<Value = Rect> {
            (
                -500.0f32..500.0,
                -500.0f32..500.0,
                0.0f32..500.0,
                0.0f32..500.0,
            )
                .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
        }

        fn arb_dimensions() -> impl Strategy<Value = Dimensions> {
            (arb_rect(), arb_edge(), arb_edge(), arb_edge()).prop_map(
                |(content, padding, border, margin)| Dimensions {
                    content,
                    padding,
                    border,
                    margin,
                },
            )
        }

        proptest! {
            #[test]
            fn padding_box_width_equals_content_plus_padding(d in arb_dimensions()) {
                let pb = d.padding_box();
                let expected_w = d.content.width + d.padding.left + d.padding.right;
                prop_assert!(
                    (pb.width - expected_w).abs() < 0.001,
                    "padding_box width: got {}, expected {expected_w}", pb.width
                );
            }

            #[test]
            fn border_box_width_equals_content_plus_padding_plus_border(d in arb_dimensions()) {
                let bb = d.border_box();
                let expected_w = d.content.width
                    + d.padding.left + d.padding.right
                    + d.border.left + d.border.right;
                prop_assert!(
                    (bb.width - expected_w).abs() < 0.01,
                    "border_box width: got {}, expected {expected_w}", bb.width
                );
            }

            #[test]
            fn margin_box_width_equals_total(d in arb_dimensions()) {
                let mb = d.margin_box();
                let expected_w = d.content.width
                    + d.padding.horizontal()
                    + d.border.horizontal()
                    + d.margin.horizontal();
                prop_assert!(
                    (mb.width - expected_w).abs() < 0.01,
                    "margin_box width: got {}, expected {expected_w}", mb.width
                );
            }

            #[test]
            fn margin_box_height_equals_total(d in arb_dimensions()) {
                let mb = d.margin_box();
                let expected_h = d.content.height
                    + d.padding.vertical()
                    + d.border.vertical()
                    + d.margin.vertical();
                prop_assert!(
                    (mb.height - expected_h).abs() < 0.01,
                    "margin_box height: got {}, expected {expected_h}", mb.height
                );
            }

            #[test]
            fn boxes_nest_correctly(d in arb_dimensions()) {
                let pb = d.padding_box();
                let bb = d.border_box();
                let mb = d.margin_box();
                // Each layer's width >= the inner layer's width.
                prop_assert!(pb.width >= d.content.width - 0.001);
                prop_assert!(bb.width >= pb.width - 0.001);
                prop_assert!(mb.width >= bb.width - 0.001);
                prop_assert!(pb.height >= d.content.height - 0.001);
                prop_assert!(bb.height >= pb.height - 0.001);
                prop_assert!(mb.height >= bb.height - 0.001);
            }

            #[test]
            fn edge_sizes_horizontal_is_left_plus_right(
                t in 0.0f32..100.0, r in 0.0f32..100.0,
                b in 0.0f32..100.0, l in 0.0f32..100.0,
            ) {
                let e = EdgeSizes::new(t, r, b, l);
                prop_assert!((e.horizontal() - (l + r)).abs() < 0.001);
                prop_assert!((e.vertical() - (t + b)).abs() < 0.001);
            }

            #[test]
            fn uniform_edge_all_equal(v in 0.0f32..100.0) {
                let e = EdgeSizes::uniform(v);
                prop_assert!((e.top - v).abs() < 0.001);
                prop_assert!((e.right - v).abs() < 0.001);
                prop_assert!((e.bottom - v).abs() < 0.001);
                prop_assert!((e.left - v).abs() < 0.001);
            }

            #[test]
            fn rect_union_is_commutative(a in arb_rect(), b in arb_rect()) {
                let u1 = a.union(&b);
                let u2 = b.union(&a);
                prop_assert!((u1.x - u2.x).abs() < 0.001);
                prop_assert!((u1.y - u2.y).abs() < 0.001);
                prop_assert!((u1.width - u2.width).abs() < 0.001);
                prop_assert!((u1.height - u2.height).abs() < 0.001);
            }

            #[test]
            fn rect_union_contains_both(a in arb_rect(), b in arb_rect()) {
                let u = a.union(&b);
                // Union x,y should be <= both inputs' x,y.
                prop_assert!(u.x <= a.x + 0.001);
                prop_assert!(u.x <= b.x + 0.001);
                prop_assert!(u.y <= a.y + 0.001);
                prop_assert!(u.y <= b.y + 0.001);
                // Union right/bottom edge should be >= both inputs'.
                prop_assert!(u.x + u.width >= a.x + a.width - 0.001);
                prop_assert!(u.x + u.width >= b.x + b.width - 0.001);
                prop_assert!(u.y + u.height >= a.y + a.height - 0.001);
                prop_assert!(u.y + u.height >= b.y + b.height - 0.001);
            }

            #[test]
            fn rect_union_with_self_is_identity(r in arb_rect()) {
                let u = r.union(&r);
                prop_assert!((u.x - r.x).abs() < 0.001);
                prop_assert!((u.y - r.y).abs() < 0.001);
                prop_assert!((u.width - r.width).abs() < 0.001);
                prop_assert!((u.height - r.height).abs() < 0.001);
            }

            #[test]
            fn rect_contains_interior_point(
                x in -500.0f32..500.0, y in -500.0f32..500.0,
                w in 1.0f32..500.0, h in 1.0f32..500.0,
            ) {
                let r = Rect::new(x, y, w, h);
                // Midpoint should always be contained.
                let mid_x = x + w / 2.0;
                let mid_y = y + h / 2.0;
                prop_assert!(r.contains(mid_x, mid_y));
            }

            /// Content width clamped between min and max produces
            /// a valid box where min_w <= content.width <= max_w.
            #[test]
            fn content_width_clamped_by_min_max(
                raw_w in 0.0f32..500.0,
                min_w in 0.0f32..250.0,
                max_w in 250.0f32..500.0,
            ) {
                let clamped = raw_w.clamp(min_w, max_w);
                prop_assert!(clamped >= min_w - 0.001,
                    "clamped {} < min {}", clamped, min_w);
                prop_assert!(clamped <= max_w + 0.001,
                    "clamped {} > max {}", clamped, max_w);
            }

            /// margin + padding + border + content == margin_box total
            /// (verifying the additive property of all box layers).
            #[test]
            fn all_layers_add_up(d in arb_dimensions()) {
                let mb = d.margin_box();
                let total_w = d.content.width
                    + d.padding.horizontal()
                    + d.border.horizontal()
                    + d.margin.horizontal();
                let total_h = d.content.height
                    + d.padding.vertical()
                    + d.border.vertical()
                    + d.margin.vertical();
                prop_assert!(
                    (mb.width - total_w).abs() < 0.01,
                    "width: margin_box={}, sum={total_w}", mb.width
                );
                prop_assert!(
                    (mb.height - total_h).abs() < 0.01,
                    "height: margin_box={}, sum={total_h}", mb.height
                );
            }

            /// padding_box position is offset from content by padding.
            #[test]
            fn padding_box_position_offset(d in arb_dimensions()) {
                let pb = d.padding_box();
                prop_assert!(
                    (pb.x - (d.content.x - d.padding.left)).abs() < 0.001,
                    "pb.x={}, expected={}",
                    pb.x, d.content.x - d.padding.left
                );
                prop_assert!(
                    (pb.y - (d.content.y - d.padding.top)).abs() < 0.001,
                    "pb.y={}, expected={}",
                    pb.y, d.content.y - d.padding.top
                );
            }

            /// Rect::contains returns false for points just outside
            /// each edge.
            #[test]
            fn rect_does_not_contain_outside_points(
                x in -500.0f32..500.0, y in -500.0f32..500.0,
                w in 1.0f32..500.0, h in 1.0f32..500.0,
            ) {
                let r = Rect::new(x, y, w, h);
                // Just left of the rect.
                prop_assert!(!r.contains(x - 0.01, y + h / 2.0));
                // Just above the rect.
                prop_assert!(!r.contains(x + w / 2.0, y - 0.01));
                // Just right of the rect (at x + w, exclusive).
                prop_assert!(!r.contains(x + w, y + h / 2.0));
                // Just below the rect (at y + h, exclusive).
                prop_assert!(!r.contains(x + w / 2.0, y + h));
            }
        }

        #[test]
        fn layout_box_dirty_tracking() {
            let style = ComputedStyle::default();
            let mut root = LayoutBox::new(BoxType::Block, style.clone(), Some(0));
            let mut child = LayoutBox::new(BoxType::Block, style.clone(), Some(1));
            child.dirty = false;
            root.children.push(child);

            // Root is dirty, so any_dirty returns true.
            assert!(root.any_dirty());

            // Clear all dirty flags.
            root.clear_dirty();
            assert!(!root.any_dirty());
            assert!(!root.dirty);
            assert!(!root.children[0].dirty);

            // Mark a specific node dirty.
            root.mark_node_dirty(1);
            assert!(root.dirty);
            assert!(root.children[0].dirty);
        }

        #[test]
        fn mark_node_dirty_missing_node() {
            let style = ComputedStyle::default();
            let mut root = LayoutBox::new(BoxType::Block, style, Some(0));
            root.dirty = false;
            // Marking a non-existent node returns false.
            assert!(!root.mark_node_dirty(99));
            assert!(!root.dirty);
        }
    }
}
