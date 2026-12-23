//! CSS value type definitions (enums and structs).

use std::sync::Arc;

use oasis_types::backend::Color;

/// Default root font size in pixels. Standard CSS uses 16px but the
/// OASIS native resolution is 480x272 so we use 8px (the bitmap glyph
/// size) to keep text readable.
///
/// Pages that set `html { font-size: X }` override this via
/// [`current_root_font_size`] during the cascade — this constant is the
/// value used before the html element has been styled and the initial
/// value of `ROOT_FONT_SIZE_PX`.
pub const ROOT_FONT_SIZE: f32 = 8.0;

// Current root font size in pixels, stored per-thread.
//
// Updated by the cascade once the `<html>` element has been styled, so
// that pages using the `html { font-size: 62.5% }` pattern (Wikipedia,
// most modern CSS design systems) resolve `rem` correctly. `1rem` on
// those pages means 10px of whatever the author designed against, not
// the engine-default 8px.
//
// The storage is thread-local so parallel test runners don't stomp on
// each other (desktop-viewport and PSP-viewport visual regressions
// cascade concurrent pages with different html font-sizes) and so
// backends that style multiple pages on different threads don't
// observe each other's roots.
//
// Using thread-local state is the pragmatic choice: `rem` resolution
// happens inside `parse_length`-family string helpers that sit well
// below the cascade pass, so threading a `root_font_size` parameter
// through dozens of call sites would be high-touch with no semantic
// change.
std::thread_local! {
    static ROOT_FONT_SIZE_PX: std::cell::Cell<f32> =
        const { std::cell::Cell::new(ROOT_FONT_SIZE) };
}

/// Store the resolved root font-size for subsequent `rem` unit resolution.
///
/// Called by the cascade immediately after the `<html>` element's
/// `font-size` has been computed.
pub fn set_root_font_size(px: f32) {
    ROOT_FONT_SIZE_PX.with(|cell| cell.set(px));
}

/// Read the current root font-size used for `rem` unit resolution.
///
/// Returns the html element's computed font-size (as set by
/// [`set_root_font_size`]), or [`ROOT_FONT_SIZE`] (8px) before the html
/// element has been styled.
pub fn current_root_font_size() -> f32 {
    ROOT_FONT_SIZE_PX.with(|cell| cell.get())
}

// -----------------------------------------------------------------------
// Enums
// -----------------------------------------------------------------------

/// CSS `display` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    /// A block that contains its floats and margins.
    FlowRoot,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    ListItem,
    Table,
    TableRow,
    TableRowGroup,
    TableCaption,
    TableCell,
    None,
}

/// CSS `flex-direction` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

/// CSS `justify-content` property (main axis alignment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// CSS `align-items` property (cross axis alignment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    FlexStart,
    FlexEnd,
    Center,
    Stretch,
    Baseline,
}

/// CSS `align-content` property (cross-axis line distribution in multi-line flex).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
}

/// CSS `align-self` property (per-item cross-axis override).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignSelf {
    Auto,
    FlexStart,
    FlexEnd,
    Center,
    Stretch,
    Baseline,
}

/// CSS `flex-wrap` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

/// CSS `visibility` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
}

/// A dimension that may be `auto`, a pixel length, or a percentage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dimension {
    Auto,
    Px(f32),
    Percent(f32),
    MinContent,
    MaxContent,
    FitContent,
}

/// CSS `border-style` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// CSS `font-weight` property.
///
/// Stores the numeric weight (100–900). The `Normal` and `Bold` constants
/// map to 400 and 700 respectively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontWeight(pub u16);

impl FontWeight {
    /// Normal weight (400).
    pub const NORMAL: Self = Self(400);
    /// Bold weight (700).
    pub const BOLD: Self = Self(700);

    /// Returns `true` when the weight is bold (≥ 600).
    pub fn is_bold(self) -> bool {
        self.0 >= 600
    }

    /// CSS Fonts Level 4 §4.5: relative `bolder` stepping.
    pub fn bolder(self) -> Self {
        if self.0 < 350 {
            Self(400)
        } else if self.0 < 550 {
            Self(700)
        } else {
            Self(900)
        }
    }

    /// CSS Fonts Level 4 §4.5: relative `lighter` stepping.
    pub fn lighter(self) -> Self {
        if self.0 < 550 {
            Self(100)
        } else if self.0 < 750 {
            Self(400)
        } else {
            Self(700)
        }
    }
}

impl Default for FontWeight {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// CSS `font-style` property (subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
}

/// A single entry in a `font-family` stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontFamilyName {
    /// A named font (e.g. `"Open Sans"`, `Roboto`).
    Named(String),
    /// `sans-serif` generic family.
    SansSerif,
    /// `serif` generic family.
    Serif,
    /// `monospace` generic family.
    Monospace,
    /// `cursive` generic family.
    Cursive,
    /// `fantasy` generic family.
    Fantasy,
    /// `system-ui` generic family.
    SystemUi,
}

impl FontFamilyName {
    /// Returns `true` if this is a generic family (sans-serif, etc.).
    pub fn is_generic(&self) -> bool {
        !matches!(self, FontFamilyName::Named(_))
    }
}

/// CSS `font-family` property — an ordered list of family names with
/// generic fallbacks. The browser tries each entry in order until it
/// finds one that can render the requested glyphs.
///
/// For backward compatibility, the `SansSerif`, `Serif`, and `Monospace`
/// associated constants provide quick access to single-family stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFamily {
    /// Ordered list of font family names, tried left to right.
    pub families: Vec<FontFamilyName>,
}

impl FontFamily {
    /// `sans-serif` (the default).
    pub const SANS_SERIF: FontFamily = FontFamily {
        // `const` context cannot heap-allocate, so `families` is empty.
        // `generic_fallback()` treats empty as SansSerif.
        // NOTE: `SANS_SERIF != FontFamily::default()` because `default()`
        // allocates `vec![SansSerif]`. Prefer `FontFamily::default()` at
        // runtime when equality semantics matter.
        families: Vec::new(),
    };

    /// Create a font family from a single generic name.
    pub fn generic(name: FontFamilyName) -> Self {
        FontFamily {
            families: vec![name],
        }
    }

    /// Create a font family stack from an ordered list.
    pub fn stack(names: Vec<FontFamilyName>) -> Self {
        FontFamily { families: names }
    }

    /// Resolve the effective generic fallback — the last generic entry
    /// in the stack, or `SansSerif` if none.
    pub fn generic_fallback(&self) -> &FontFamilyName {
        self.families
            .iter()
            .rev()
            .find(|f| f.is_generic())
            .unwrap_or(&FontFamilyName::SansSerif)
    }

    /// Iterate over all named (non-generic) families in order.
    pub fn named_families(&self) -> impl Iterator<Item = &str> {
        self.families.iter().filter_map(|f| match f {
            FontFamilyName::Named(n) => Some(n.as_str()),
            _ => None,
        })
    }

    /// Returns `true` if this is the monospace generic.
    pub fn is_monospace(&self) -> bool {
        self.families
            .iter()
            .any(|f| matches!(f, FontFamilyName::Monospace))
    }

    /// `SansSerif` convenience (backward compat).
    pub fn sans_serif() -> Self {
        FontFamily::generic(FontFamilyName::SansSerif)
    }

    /// `Serif` convenience.
    pub fn serif() -> Self {
        FontFamily::generic(FontFamilyName::Serif)
    }

    /// `Monospace` convenience.
    pub fn monospace() -> Self {
        FontFamily::generic(FontFamilyName::Monospace)
    }
}

impl Default for FontFamily {
    fn default() -> Self {
        FontFamily::sans_serif()
    }
}

/// CSS `text-align` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
    Justify,
}

/// CSS `text-decoration-line` as bitflags (supports `underline line-through`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextDecorationLine(pub u8);

impl TextDecorationLine {
    pub const NONE: Self = Self(0);
    pub const UNDERLINE: Self = Self(1);
    pub const LINE_THROUGH: Self = Self(2);
    pub const OVERLINE: Self = Self(4);

    pub fn has_underline(self) -> bool {
        self.0 & Self::UNDERLINE.0 != 0
    }

    pub fn has_line_through(self) -> bool {
        self.0 & Self::LINE_THROUGH.0 != 0
    }

    pub fn has_overline(self) -> bool {
        self.0 & Self::OVERLINE.0 != 0
    }

    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOrAssign for TextDecorationLine {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// CSS `text-decoration-style` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDecorationStyle {
    Solid,
    Dashed,
    Dotted,
    Double,
    Wavy,
}

/// Combined CSS text-decoration properties.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextDecoration {
    pub line: TextDecorationLine,
    pub style: TextDecorationStyle,
    pub color: Option<Color>,
}

impl TextDecoration {
    pub const NONE: Self = Self {
        line: TextDecorationLine::NONE,
        style: TextDecorationStyle::Solid,
        color: None,
    };
}

/// CSS `text-transform` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

/// CSS `white-space` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

/// CSS `text-wrap` property. Controls how text flows to new lines.
/// `balance` and `pretty` are recognised as hints but not yet
/// implemented in layout — they fall through to `wrap` behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextWrap {
    /// Default. Lines wrap on soft line-break opportunities.
    Wrap,
    /// No line wrapping. Equivalent to `white-space: nowrap`.
    Nowrap,
    /// Layout should minimise the difference in line widths.
    /// Currently parsed and stored but not applied.
    Balance,
    /// Layout should avoid orphans / short last lines.
    /// Currently parsed and stored but not applied.
    Pretty,
    /// Like `wrap` but line breaks remain stable as the element
    /// resizes. Currently parsed and stored but not applied.
    Stable,
}

/// CSS `container-type` property — declares whether an element
/// establishes a query container, and along which axes its size can
/// be queried by descendant `@container` rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerType {
    /// Default. Element is not a query container.
    Normal,
    /// Element is a query container for inline-axis size queries
    /// (`inline-size`, `width` in horizontal-LTR writing modes).
    InlineSize,
    /// Element is a query container for both inline- and block-axis
    /// size queries.
    Size,
}

/// CSS `field-sizing` property. Default `Fixed` keeps form controls
/// at their declared / `size`-attribute width. `Content` lets the
/// control track its own value (or placeholder) width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSizing {
    Fixed,
    Content,
}

/// CSS `object-fit` property for replaced elements (images, video).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFit {
    /// Scale the content to fill the box, distorting aspect ratio.
    Fill,
    /// Scale to fit within the box, preserving aspect ratio (letterbox).
    Contain,
    /// Scale to cover the box, preserving aspect ratio (crop).
    Cover,
    /// No scaling, use intrinsic size.
    None,
    /// Like `none` or `contain`, whichever is smaller.
    ScaleDown,
}

/// CSS `list-style-type` property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListStyleType {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    DecimalLeadingZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    /// Reference to a `@counter-style` rule by name.
    Custom(String),
}

impl ListStyleType {
    /// The style a `list-style-type` or `counter()` keyword names.
    pub(crate) fn from_keyword(kw: &str) -> Self {
        match kw {
            "none" => Self::None,
            "disc" => Self::Disc,
            "circle" => Self::Circle,
            "square" => Self::Square,
            "decimal" => Self::Decimal,
            "decimal-leading-zero" => Self::DecimalLeadingZero,
            "lower-alpha" | "lower-latin" => Self::LowerAlpha,
            "upper-alpha" | "upper-latin" => Self::UpperAlpha,
            "lower-roman" => Self::LowerRoman,
            "upper-roman" => Self::UpperRoman,
            other => Self::Custom(other.to_string()),
        }
    }
}

/// CSS `list-style-position` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    Outside,
    Inside,
}

/// CSS `border-collapse` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderCollapse {
    Separate,
    Collapse,
}

/// CSS `float` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

/// CSS `clear` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

/// CSS `position` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// CSS `overflow` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
}

/// CSS `word-break` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    BreakAll,
}

/// CSS `overflow-wrap` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    Anywhere,
}

/// CSS `text-overflow` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOverflow {
    Clip,
    Ellipsis,
}

/// CSS `box-sizing` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

/// CSS `vertical-align` property (subset for inline replaced elements).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Sub,
    Super,
    Length(f32),
}

/// A color stop in a CSS gradient.
#[derive(Debug, Clone, PartialEq)]
pub struct GradientStop {
    pub color: Color,
    /// Position as a fraction of the gradient line.
    pub position: f32,
    /// How many px further along the line than that it is.
    pub px: f32,
    /// ... and how many times the element's font size. Zero in a computed
    /// style, where it is part of `px`.
    pub em: f32,
    /// ... and how many times the root element's. As `em`.
    pub rem: f32,
}

/// A `<length-percentage>` in a gradient: a fraction of some size, and
/// lengths on top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GradientLength {
    pub fraction: f32,
    pub px: f32,
    /// Times the element's font size (zero in a computed style).
    pub em: f32,
    /// Times the root element's font size (zero in a computed style).
    pub rem: f32,
}

impl GradientLength {
    /// A fraction of the size, nothing else.
    pub const fn fraction(fraction: f32) -> Self {
        Self {
            fraction,
            px: 0.0,
            em: 0.0,
            rem: 0.0,
        }
    }

    /// The length in px, for a size of `full` px.
    pub fn resolve(&self, full: f32) -> f32 {
        self.fraction * full + self.px
    }

    fn compute(&mut self, font_size: f32) {
        self.px += self.em * font_size + self.rem * current_root_font_size();
        (self.em, self.rem) = (0.0, 0.0);
    }
}

impl GradientStop {
    /// `color` at a fraction of the gradient line.
    pub const fn new(color: Color, position: f32) -> Self {
        Self {
            color,
            position,
            px: 0.0,
            em: 0.0,
            rem: 0.0,
        }
    }
}

fn compute_stops(stops: &mut [GradientStop], font_size: f32) {
    for stop in stops {
        stop.px += stop.em * font_size + stop.rem * current_root_font_size();
        (stop.em, stop.rem) = (0.0, 0.0);
    }
}

/// CSS linear-gradient direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientDirection {
    /// Angle in degrees (0 = to top, 90 = to right).
    Angle(f32),
    ToTop,
    ToRight,
    ToBottom,
    ToLeft,
    /// To a corner: the colour half way is the one of the two corners
    /// beside it, so the angle depends on the shape of the box.
    ToCorner {
        right: bool,
        bottom: bool,
    },
}

/// A parsed CSS `linear-gradient(...)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    pub direction: GradientDirection,
    pub stops: Vec<GradientStop>,
    /// When `true`, gradient stops repeat (tiled) for
    /// `repeating-linear-gradient()`.
    pub repeating: bool,
}

/// How far a radial gradient reaches.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum RadialSize {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    #[default]
    FarthestCorner,
    /// The horizontal and the vertical radius.
    Explicit(GradientLength, GradientLength),
}

/// A parsed CSS `radial-gradient(...)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    /// `true` = circle, `false` = ellipse (default).
    pub shape_circle: bool,
    pub size: RadialSize,
    /// The middle, measured from the top left corner.
    pub center: (GradientLength, GradientLength),
    pub stops: Vec<GradientStop>,
    /// Whether this is a `repeating-radial-gradient()`.
    pub repeating: bool,
}

/// A parsed CSS `conic-gradient(...)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct ConicGradient {
    /// Where the first colour is, in degrees clockwise from the top.
    pub from: f32,
    /// The middle, measured from the top left corner.
    pub center: (GradientLength, GradientLength),
    /// Positions are fractions of the whole turn.
    pub stops: Vec<GradientStop>,
    /// Whether this is a `repeating-conic-gradient()`.
    pub repeating: bool,
}

/// CSS `background-size` property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackgroundSize {
    /// `auto` — intrinsic size.
    Auto,
    /// `cover` — scale to cover the entire area.
    Cover,
    /// `contain` — scale to fit within the area.
    Contain,
    /// Explicit width and height (pixels). `None` means `auto` for that axis.
    Explicit(Option<f32>, Option<f32>),
}

/// CSS `background-position` property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackgroundPosition {
    /// Horizontal offset as fraction (0.0 = left, 0.5 = center, 1.0 = right)
    /// or pixel value stored via `x_is_px`.
    pub x: f32,
    /// Vertical offset as fraction (0.0 = top, 0.5 = center, 1.0 = bottom)
    /// or pixel value stored via `y_is_px`.
    pub y: f32,
    /// When `true`, `x` is in pixels rather than fraction of (container - image).
    pub x_is_px: bool,
    /// When `true`, `y` is in pixels rather than fraction of (container - image).
    pub y_is_px: bool,
    /// Pixels to move it by from there (`right 10px`, `calc(50% + 4px)`).
    pub offset: (f32, f32),
}

impl Default for BackgroundPosition {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            x_is_px: false,
            y_is_px: false,
            offset: (0.0, 0.0),
        }
    }
}

/// CSS `background-repeat` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundRepeat {
    Repeat,
    NoRepeat,
    RepeatX,
    RepeatY,
}

/// CSS `background-image` property.
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundImage {
    None,
    Url(String),
    Gradient(LinearGradient),
    // (Boxed: every computed style has room for two of these.)
    RadialGradient(Box<RadialGradient>),
    ConicGradient(Box<ConicGradient>),
}

impl BackgroundImage {
    /// Whether it is painted from colours, and has no size of its own.
    pub fn is_gradient(&self) -> bool {
        matches!(
            self,
            Self::Gradient(_) | Self::RadialGradient(_) | Self::ConicGradient(_)
        )
    }

    /// Turn the font-relative lengths of a gradient into px.
    pub(super) fn compute_lengths(&mut self, font_size: f32) {
        match self {
            Self::None | Self::Url(_) => {},
            Self::Gradient(g) => compute_stops(&mut g.stops, font_size),
            Self::RadialGradient(g) => {
                compute_stops(&mut g.stops, font_size);
                g.center.0.compute(font_size);
                g.center.1.compute(font_size);
                if let RadialSize::Explicit(x, y) = &mut g.size {
                    x.compute(font_size);
                    y.compute(font_size);
                }
            },
            Self::ConicGradient(g) => {
                g.center.0.compute(font_size);
                g.center.1.compute(font_size);
            },
        }
    }
}

/// The values of the `background-*` lists after the first ones, which are
/// in [`ComputedStyle`](super::ComputedStyle) itself: most backgrounds
/// have one layer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoreBackgrounds {
    pub images: Vec<BackgroundImage>,
    pub sizes: Vec<BackgroundSize>,
    pub positions: Vec<BackgroundPosition>,
    pub repeats: Vec<BackgroundRepeat>,
    pub clips: Vec<BackgroundBox>,
    pub origins: Vec<BackgroundBox>,
}

/// One layer of a background.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackgroundLayer<'a> {
    pub image: &'a BackgroundImage,
    pub size: BackgroundSize,
    pub position: BackgroundPosition,
    pub repeat: BackgroundRepeat,
    pub clip: BackgroundBox,
    pub origin: BackgroundBox,
}

/// Most layers of one background that are painted.
pub const MAX_BACKGROUND_LAYERS: usize = 32;

/// CSS `border-radius` with per-corner values: px, or a percentage of the
/// box as a negative number (see [`BorderRadius::corners`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderRadius {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl BorderRadius {
    pub const ZERO: Self = Self {
        top_left: 0.0,
        top_right: 0.0,
        bottom_right: 0.0,
        bottom_left: 0.0,
    };

    /// Create a uniform border-radius.
    pub fn uniform(r: f32) -> Self {
        Self {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
        }
    }

    /// Returns `true` if all corners are zero.
    pub fn is_zero(&self) -> bool {
        self.top_left == 0.0
            && self.top_right == 0.0
            && self.bottom_right == 0.0
            && self.bottom_left == 0.0
    }

    /// Returns `true` if all corners are the same value.
    pub fn is_uniform(&self) -> bool {
        self.top_left == self.top_right
            && self.top_right == self.bottom_right
            && self.bottom_right == self.bottom_left
    }

    /// The horizontal and vertical radius of each corner, clockwise from
    /// the top left one, on a border box of `w` x `h`. Radii that would
    /// overlap shrink together (CSS Backgrounds 3, 4.5).
    pub fn corners(&self, w: f32, h: f32) -> [(f32, f32); 4] {
        let radii = [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ];
        let mut r = radii.map(|r| {
            if r < 0.0 {
                (w * -r / 100.0, h * -r / 100.0)
            } else {
                (r, r)
            }
        });
        let fits = |side: f32, a: f32, b: f32| {
            if a + b > side { side / (a + b) } else { 1.0 }
        };
        let shrink = fits(w, r[0].0, r[1].0)
            .min(fits(w, r[3].0, r[2].0))
            .min(fits(h, r[0].1, r[3].1))
            .min(fits(h, r[1].1, r[2].1));
        for corner in &mut r {
            corner.0 *= shrink;
            corner.1 *= shrink;
        }
        r
    }

    /// Returns the maximum corner radius in px (used for single-value
    /// fallback).
    pub fn max_radius(&self) -> f32 {
        self.top_left
            .max(self.top_right)
            .max(self.bottom_right)
            .max(self.bottom_left)
            .max(0.0)
    }

    /// Whether a corner depends on the size of the box.
    pub fn has_percentage(&self) -> bool {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
        .iter()
        .any(|r| *r < 0.0)
    }
}

impl Default for BorderRadius {
    fn default() -> Self {
        Self::ZERO
    }
}

/// CSS `text-shadow` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub color: Color,
}

/// CSS `box-shadow` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

/// One side of a `minmax()` track sizing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackBreadth {
    /// Absolute length in px (em/rem/pt are resolved at parse time).
    Px(f32),
    /// Percentage of the grid container's content box in that axis.
    Percent(f32),
    /// Flexible `fr` factor (only valid as the max side).
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
}

/// A single CSS Grid track size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrackSize {
    Px(f32),
    /// Percentage of the grid container's content box in that axis.
    Percent(f32),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
    /// `fit-content(<length>)` — the limit in px.
    FitContent(f32),
    /// `minmax(min, max)`.
    Minmax(TrackBreadth, TrackBreadth),
}

/// The `repeat(auto-fill | auto-fit, ...)` part of a track list. The
/// repetition count depends on the container size, so it is resolved at
/// layout time (CSS Grid §7.2.3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct GridAutoRepeat {
    /// Index into [`GridTemplate::tracks`] where the repeated tracks go.
    pub insert_at: usize,
    /// The repeated track list (one repetition).
    pub tracks: Vec<GridTrackSize>,
    /// `[name]`s inside one repetition, as `(line, name)` with lines
    /// counted from the repetition's first line.
    pub line_names: Vec<(usize, String)>,
    /// How many of [`GridTemplate::line_names`] were written before the
    /// repeat. (A name on its first line and one on its last line both
    /// have line `insert_at`; only the later ones move with the
    /// repetitions.)
    pub names_before: usize,
    /// `auto-fit` (empty repeated tracks collapse) vs `auto-fill`.
    pub fit: bool,
}

/// A computed `grid-template-columns` / `grid-template-rows` value.
///
/// Derefs to the fixed (non-auto-repeat) track list so simple templates
/// read like a plain slice.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GridTemplate {
    /// Explicit tracks, with any integer `repeat()` already expanded.
    pub tracks: Vec<GridTrackSize>,
    /// `[name]`s of the lines between the explicit tracks, as `(0-based
    /// line, name)` in source order.
    pub line_names: Vec<(usize, String)>,
    /// At most one `repeat(auto-fill | auto-fit, ...)` block.
    pub auto_repeat: Option<GridAutoRepeat>,
}

impl From<Vec<GridTrackSize>> for GridTemplate {
    fn from(tracks: Vec<GridTrackSize>) -> Self {
        Self {
            tracks,
            line_names: Vec::new(),
            auto_repeat: None,
        }
    }
}

impl std::ops::Deref for GridTemplate {
    type Target = [GridTrackSize];

    fn deref(&self) -> &[GridTrackSize] {
        &self.tracks
    }
}

/// A grid placement line (`grid-column-start` etc.).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum GridLine {
    #[default]
    Auto,
    /// 1-based line number; negative values count back from the end of
    /// the explicit grid (`-1` is the last explicit line).
    Line(i32),
    /// `span <n>`.
    Span(u32),
    /// A custom ident: the `<name>-start` / `<name>-end` line of that
    /// `grid-template-areas` area (or explicitly so named), else the
    /// first `[name]` line.
    Named(String),
    /// `<integer> <name>`: the nth `[name]` line, counting from the end
    /// of the explicit grid when negative.
    NthNamed(String, i32),
    /// `span <n> <name>`: up to the nth `[name]` line from the other
    /// edge.
    SpanNamed(String, u32),
}

/// A CSS transform function.
#[derive(Debug, Clone, PartialEq)]
pub enum TransformFunction {
    /// `translate(x, y)` in pixels.
    Translate(f32, f32),
    /// The percentages of a `translate(x, y)`, as fractions of the
    /// element's border box.
    TranslatePercent(f32, f32),
    /// `scale(sx, sy)`.
    Scale(f32, f32),
    /// `rotate(angle)` in degrees.
    Rotate(f32),
    /// `skew(ax, ay)` in degrees.
    Skew(f32, f32),
    /// `matrix(a, b, c, d, e, f)` — 2D affine transform.
    Matrix(f32, f32, f32, f32, f32, f32),
    /// `translate3d(tx, ty, tz)` in pixels.
    Translate3d(f32, f32, f32),
    /// `translateZ(tz)` in pixels.
    TranslateZ(f32),
    /// `scale3d(sx, sy, sz)`.
    Scale3d(f32, f32, f32),
    /// `scaleZ(sz)`.
    ScaleZ(f32),
    /// `rotateX(angle)` in degrees.
    RotateX(f32),
    /// `rotateY(angle)` in degrees.
    RotateY(f32),
    /// `rotateZ(angle)` in degrees. Equivalent to 2D `rotate()`.
    RotateZ(f32),
    /// `rotate3d(x, y, z, angle_deg)` — rotation around axis `(x, y, z)`.
    Rotate3d(f32, f32, f32, f32),
    /// `matrix3d(...)` — 16 column-major values of a 4×4 matrix.
    Matrix3d([f32; 16]),
    /// `perspective(d)` in pixels. Applies a perspective projection with
    /// the viewer at distance `d` along +Z.
    Perspective(f32),
}

/// CSS `transform-origin` value.
///
/// `*_pct` fields, when set, are fractions of the element's border
/// box (0.0..=1.0). Otherwise the bare `x`/`y`/`z` field is used as a
/// pixel offset. The Z component has no percentage form per spec.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformOrigin {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub x_pct: Option<f32>,
    pub y_pct: Option<f32>,
}

/// CSS `perspective-origin` value. Same shape as the 2D portion of
/// [`TransformOrigin`] — perspective-origin has no Z component.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerspectiveOrigin {
    pub x: f32,
    pub y: f32,
    pub x_pct: Option<f32>,
    pub y_pct: Option<f32>,
}

/// CSS `filter` function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilterFunction {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    HueRotate(f32),
}

/// CSS `clip-path` basic shape.
///
/// Values are resolved to pixel offsets relative to the element's border
/// box at style-apply time. Percentage inputs are stored as pre-resolved
/// fractions (0.0..=1.0) and multiplied by the border box at paint time.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipPath {
    /// `inset(top right bottom left round radius)` -- insets from the
    /// border box edges.
    /// Each component is either a pixel length or a fraction (0..=1).
    Inset {
        top: ClipLength,
        right: ClipLength,
        bottom: ClipLength,
        left: ClipLength,
        radius: BorderRadius,
    },
    /// `rect(top, right, bottom, left)` -- legacy rect form, pixel values
    /// measured from the border box top-left.  `None` = `auto` (use the
    /// border-box edge), resolved at paint time.
    Rect {
        top: Option<f32>,
        right: Option<f32>,
        bottom: Option<f32>,
        left: Option<f32>,
    },
    /// `circle(r at cx cy)`.
    Circle {
        cx: ClipLength,
        cy: ClipLength,
        r: ClipRadius,
    },
    /// `ellipse(rx ry at cx cy)`.
    Ellipse {
        cx: ClipLength,
        cy: ClipLength,
        rx: ClipRadius,
        ry: ClipRadius,
    },
    /// `polygon(x y, ...)`, at most [`MAX_CLIP_POINTS`] points.
    Polygon {
        points: Arc<[(ClipLength, ClipLength)]>,
        even_odd: bool,
    },
}

/// Most points of a `clip-path: polygon()`.
pub const MAX_CLIP_POINTS: usize = 256;

/// The radius of a `circle()` or `ellipse()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipRadius {
    Length(ClipLength),
    /// As far as the nearest side.
    ClosestSide,
    /// As far as the farthest side.
    FarthestSide,
}

/// A length that is either an absolute pixel value or a fraction of the
/// reference box (used for percentage inputs to `clip-path`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipLength {
    Px(f32),
    /// 0.0..=1.0 fraction of the reference dimension.
    Frac(f32),
    /// A fraction of the reference dimension and px on top.
    Sum(f32, f32),
}

impl ClipLength {
    /// Resolve against a reference length (e.g. border-box width or height).
    pub fn resolve(self, reference: f32) -> f32 {
        match self {
            ClipLength::Px(v) => v,
            ClipLength::Frac(f) => f * reference,
            ClipLength::Sum(f, px) => f * reference + px,
        }
    }
}

/// A CSS easing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingFunction {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
}

/// A single CSS transition declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub property: String,
    pub duration_ms: f32,
    pub timing: TimingFunction,
    pub delay_ms: f32,
}

/// CSS animation fill mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationFillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

/// CSS animation direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// CSS animation play state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationPlayState {
    Running,
    Paused,
}

/// A single CSS animation declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub name: String,
    pub duration_ms: f32,
    pub timing: TimingFunction,
    pub delay_ms: f32,
    /// Iteration count. Use `f32::INFINITY` for infinite.
    pub iteration_count: f32,
    pub direction: AnimationDirection,
    pub fill_mode: AnimationFillMode,
    pub play_state: AnimationPlayState,
}

/// CSS `cursor` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Auto,
    Default,
    Pointer,
    Text,
    Move,
    NotAllowed,
    Crosshair,
    Wait,
    Help,
    Grab,
    Grabbing,
    ColResize,
    RowResize,
    NResize,
    EResize,
    SResize,
    WResize,
    NeResize,
    NwResize,
    SeResize,
    SwResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ZoomIn,
    ZoomOut,
    None,
}

/// CSS `pointer-events` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEvents {
    Auto,
    None,
}

/// CSS `user-select` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSelect {
    Auto,
    None,
    Text,
    All,
}

/// CSS `object-position` property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectPosition {
    /// Horizontal position as fraction (0.0 = left, 0.5 = center, 1.0 = right)
    /// or pixel value when `x_is_px` is true.
    pub x: f32,
    /// Vertical position as fraction (0.0 = top, 0.5 = center, 1.0 = bottom)
    /// or pixel value when `y_is_px` is true.
    pub y: f32,
    pub x_is_px: bool,
    pub y_is_px: bool,
}

impl Default for ObjectPosition {
    fn default() -> Self {
        // CSS default: 50% 50% (centered)
        Self {
            x: 0.5,
            y: 0.5,
            x_is_px: false,
            y_is_px: false,
        }
    }
}

/// CSS `appearance` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Auto,
    None,
}

/// CSS `color-scheme` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    Normal,
    Light,
    Dark,
    LightDark,
}

/// CSS `isolation` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Auto,
    Isolate,
}

/// CSS `resize` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    None,
    Both,
    Horizontal,
    Vertical,
}

/// CSS `touch-action` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Auto,
    None,
    Manipulation,
    PanX,
    PanY,
}

/// Re-export `TextDirection` from `oasis-types` for CSS `direction` property.
pub use oasis_types::text_direction::TextDirection;

// -----------------------------------------------------------------------
// Extended property types (CSS coverage expansion)
// -----------------------------------------------------------------------

/// CSS `scroll-behavior` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollBehavior {
    Auto,
    Smooth,
}

/// CSS `mix-blend-mode` / `background-blend-mode` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendMode {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

/// CSS `background-clip` / `background-origin` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundBox {
    BorderBox,
    PaddingBox,
    ContentBox,
    /// `background-clip: text` only — clips to text glyphs.
    Text,
}

/// CSS `mask-mode` — how the mask image's channel is interpreted.
///
/// Added for compositor overhaul PR6. Parsed today; the actual
/// destination-in composite path wires up in a follow-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaskMode {
    /// Use alpha channel on images with alpha, luminance otherwise.
    #[default]
    MatchSource,
    /// Use luminance channel.
    Luminance,
    /// Use alpha channel.
    Alpha,
}

/// CSS `mask-composite` — how multiple mask layers combine.
///
/// Only single-layer masks are currently wired up; the multi-layer
/// composite operations are parsed but reduce to `Add` at paint time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaskComposite {
    /// `source-over` semantics — default single-layer behavior.
    #[default]
    Add,
    /// `xor` of the two mask layers.
    Subtract,
    /// `in` — intersect the two layers.
    Intersect,
    /// `xor` — symmetric difference.
    Exclude,
}

/// CSS `image-rendering` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageRendering {
    Auto,
    CrispEdges,
    Pixelated,
}

/// CSS `font-variant` (subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontVariant {
    Normal,
    SmallCaps,
}

/// CSS `font-stretch` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

/// CSS `font-kerning` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKerning {
    Auto,
    Normal,
    None,
}

/// CSS `hyphens` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hyphens {
    None,
    Manual,
    Auto,
}

/// CSS `backface-visibility` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackfaceVisibility {
    Visible,
    Hidden,
}

/// CSS `transform-style` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformStyle {
    Flat,
    Preserve3d,
}

/// CSS `text-align-last` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignLast {
    Auto,
    Left,
    Right,
    Center,
    Justify,
    Start,
    End,
}

/// CSS `text-justify` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextJustify {
    Auto,
    InterWord,
    InterCharacter,
    None,
}

/// CSS `text-underline-position` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextUnderlinePosition {
    Auto,
    Under,
    Left,
    Right,
}

/// CSS `text-rendering` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRendering {
    Auto,
    OptimizeSpeed,
    OptimizeLegibility,
    GeometricPrecision,
}

/// CSS `scroll-snap-align` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSnapAlign {
    None,
    Start,
    End,
    Center,
}

/// CSS `scroll-snap-stop` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSnapStop {
    Normal,
    Always,
}

/// CSS `overscroll-behavior` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverscrollBehavior {
    Auto,
    Contain,
    None,
}

/// CSS `content-visibility` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentVisibility {
    Visible,
    Auto,
    Hidden,
}

/// CSS `justify-self` / `justify-items` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifySelf {
    Auto,
    Start,
    End,
    Center,
    Stretch,
    FlexStart,
    FlexEnd,
}
