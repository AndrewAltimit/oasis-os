//! `ComputedStyle` struct definition, `Default` impl, and inheritance.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use oasis_types::backend::Color;

use super::types::{
    AlignContent, AlignItems, AlignSelf, Animation, Appearance, BackfaceVisibility, BackgroundBox,
    BackgroundImage, BackgroundLayer, BackgroundPosition, BackgroundRepeat, BackgroundSize,
    BlendMode, BorderCollapse, BorderRadius, BorderStyle, BoxShadow, BoxSizing, Clear, ClipPath,
    ColorScheme, ContainerType, ContentVisibility, Cursor, Dimension, Display, FieldSizing,
    FilterFunction, FlexDirection, FlexWrap, Float, FontFamily, FontKerning, FontStretch,
    FontStyle, FontVariant, FontWeight, GridLine, GridTemplate, GridTrackSize, Hyphens,
    ImageRendering, Isolation, JustifyContent, JustifySelf, ListStylePosition, ListStyleType,
    MAX_BACKGROUND_LAYERS, MoreBackgrounds, ObjectFit, ObjectPosition, Overflow, OverflowWrap,
    OverscrollBehavior, PerspectiveOrigin, PointerEvents, Position, ROOT_FONT_SIZE, Resize,
    ScrollBehavior, ScrollSnapAlign, ScrollSnapStop, TextAlign, TextAlignLast, TextDecoration,
    TextDirection, TextJustify, TextOverflow, TextRendering, TextShadow, TextTransform,
    TextUnderlinePosition, TextWrap, TouchAction, TransformOrigin, TransformStyle, Transition,
    UserSelect, VerticalAlign, Visibility, WhiteSpace, WordBreak,
};

/// Largest computed `tab-size` (in spaces). Larger values are clamped:
/// layout expands tabs into spaces, so an unbounded value
/// (`tab-size: 2147483647`) would allocate gigabytes per tab.
pub const MAX_TAB_SIZE: u32 = 100;

/// Computed style for a DOM node after cascade resolution.
///
/// All lengths are resolved to absolute pixels. Relative units (em, %)
/// have been converted during property application. Inherited properties
/// that were not explicitly set carry the parent's computed value.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    // -- Display ----------------------------------------------------
    pub display: Display,
    pub visibility: Visibility,

    // -- Box model --------------------------------------------------
    pub margin_top: f32,
    pub margin_right: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub padding_top: f32,
    pub padding_right: f32,
    pub padding_bottom: f32,
    pub padding_left: f32,
    pub border_top_width: f32,
    pub border_right_width: f32,
    pub border_bottom_width: f32,
    pub border_left_width: f32,
    pub border_top_color: Color,
    pub border_right_color: Color,
    pub border_bottom_color: Color,
    pub border_left_color: Color,
    pub border_top_style: BorderStyle,
    pub border_right_style: BorderStyle,
    pub border_bottom_style: BorderStyle,
    pub border_left_style: BorderStyle,

    // -- Dimensions -------------------------------------------------
    pub width: Dimension,
    pub height: Dimension,
    pub max_width: Dimension,
    pub min_width: Dimension,
    pub max_height: Dimension,
    pub min_height: Dimension,

    // -- Text -------------------------------------------------------
    pub color: Color,
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub font_family: FontFamily,
    /// Resolved web font ID from the font registry, if a web font
    /// was matched for this element's font-family/weight/style combo.
    /// `None` means fall back to the bitmap font.
    #[cfg(feature = "web-fonts")]
    pub web_font_id: Option<u32>,
    pub text_align: TextAlign,
    pub direction: TextDirection,
    pub text_decoration: TextDecoration,
    pub text_indent: f32,
    pub text_transform: TextTransform,
    pub line_height: f32,
    /// Unitless line-height factor (e.g. 1.5 from `line-height: 1.5`).
    /// When present, inherited line-height is recomputed as
    /// `factor * child_font_size` rather than copying the parent's
    /// computed pixel value. Per CSS 2.1 §17.21.
    pub line_height_factor: Option<f32>,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub white_space: WhiteSpace,
    /// CSS `text-wrap` property. Stored but not yet applied during
    /// line breaking — `Balance` / `Pretty` / `Stable` currently fall
    /// through to the default `Wrap` behaviour.
    pub text_wrap: TextWrap,

    // -- Background -------------------------------------------------
    pub background_color: Color,

    // -- List -------------------------------------------------------
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,

    // -- Table ------------------------------------------------------
    pub border_collapse: BorderCollapse,
    pub border_spacing: f32,

    // -- Float ------------------------------------------------------
    pub float: Float,
    pub clear: Clear,

    // -- Overflow ---------------------------------------------------
    pub overflow: Overflow,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,

    // -- Positioning ------------------------------------------------
    pub position: Position,
    pub top: Dimension,
    pub right: Dimension,
    pub bottom: Dimension,
    pub left: Dimension,
    pub z_index: i32,
    /// True when `z-index` was not explicitly set (CSS initial value `auto`).
    /// `z-index: auto` does NOT create a stacking context for positioned
    /// elements, whereas `z-index: 0` (explicitly set) does.
    pub z_index_auto: bool,

    // -- Replaced element sizing ----------------------------------------
    pub object_fit: ObjectFit,
    pub object_position: ObjectPosition,

    // -- Interaction ---------------------------------------------------
    pub cursor: Cursor,
    pub pointer_events: PointerEvents,
    pub user_select: UserSelect,

    // -- Aspect ratio --------------------------------------------------
    pub aspect_ratio: Option<f32>,

    // -- Text underline offset -----------------------------------------
    pub text_underline_offset: f32,

    // -- Visual effects -----------------------------------------------
    pub border_radius: BorderRadius,
    pub box_shadow: Vec<BoxShadow>,
    pub text_shadow: Option<TextShadow>,
    pub opacity: f32,

    // -- Outline ----------------------------------------------------------
    pub outline_width: f32,
    pub outline_color: Color,
    pub outline_style: BorderStyle,
    pub outline_offset: f32,

    // -- Box sizing -----------------------------------------------------
    pub box_sizing: BoxSizing,

    // -- Text overflow --------------------------------------------------
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub text_overflow: TextOverflow,

    // -- Vertical alignment ---------------------------------------------
    pub vertical_align: VerticalAlign,

    // -- Background image -----------------------------------------------
    pub background_image: BackgroundImage,
    pub background_size: BackgroundSize,
    pub background_position: BackgroundPosition,
    pub background_repeat: BackgroundRepeat,
    /// The layers under the first one, when there are any (see
    /// [`Self::background_layers`]).
    pub more_backgrounds: Option<Arc<MoreBackgrounds>>,

    // -- Generated content (::before/::after) ---------------------------
    pub content: Option<String>,
    pub before_content: Option<String>,
    pub after_content: Option<String>,
    /// `counter-reset`, `-increment` and `-set`, and the counters in the
    /// content of a pseudo-element. (Shared: text boxes copy the style.)
    pub counters: Option<std::sync::Arc<crate::content::CounterProps>>,

    pub before_style: Option<Box<ComputedStyle>>,
    pub after_style: Option<Box<ComputedStyle>>,

    // -- Margin auto flags (for block centering) -------------------------
    pub margin_left_auto: bool,
    pub margin_right_auto: bool,
    pub margin_top_auto: bool,
    pub margin_bottom_auto: bool,

    // -- Flexbox properties --
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_content: AlignContent,
    pub align_self: AlignSelf,
    pub order: i32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Dimension,
    pub gap: f32,

    pub grid_template_columns: GridTemplate,
    pub grid_template_rows: GridTemplate,
    pub grid_column_start: GridLine,
    pub grid_column_end: GridLine,
    pub grid_row_start: GridLine,
    pub grid_row_end: GridLine,
    pub column_gap: f32,
    pub row_gap: f32,

    // -- Percentage padding/margin (resolved against containing width) ---
    /// When `Some(pct)`, padding-top was specified as a percentage.
    pub padding_top_pct: Option<f32>,
    pub padding_right_pct: Option<f32>,
    pub padding_bottom_pct: Option<f32>,
    pub padding_left_pct: Option<f32>,
    pub margin_top_pct: Option<f32>,
    pub margin_right_pct: Option<f32>,
    pub margin_bottom_pct: Option<f32>,
    pub margin_left_pct: Option<f32>,

    // -- Transforms ---------------------------------------------------
    pub transforms: Vec<super::types::TransformFunction>,
    pub transform_origin: Option<TransformOrigin>,

    // -- Filters -------------------------------------------------------
    pub filters: Vec<FilterFunction>,

    // -- Will-change ---------------------------------------------------
    /// `will-change` declared a hint that promotes this element to its
    /// own compositing layer (and thus its own stacking context). True
    /// for any of `transform`, `opacity`, `filter`, `scroll-position`,
    /// or `contents`. The compositor inspects this flag in
    /// `creates_compositing_layer` / `creates_stacking_context`.
    pub will_change_promotes_layer: bool,

    // -- Tab size (for preformatted text) --------------------------------
    /// `tab-size` in spaces, `1..=MAX_TAB_SIZE`.
    pub tab_size: u32,

    // -- Multi-column ---------------------------------------------------
    pub column_count: u32,
    pub column_width: f32,

    // -- Grid extensions ------------------------------------------------
    pub grid_auto_flow_column: bool,
    /// `grid-auto-flow: dense` — backfill holes during auto-placement.
    pub grid_auto_flow_dense: bool,
    pub grid_template_areas: Vec<Vec<String>>,
    pub grid_auto_rows: Vec<GridTrackSize>,
    pub grid_auto_columns: Vec<GridTrackSize>,

    // -- Table extensions -----------------------------------------------
    pub table_layout_fixed: bool,

    // -- Transitions ---------------------------------------------------
    pub transitions: Vec<Transition>,

    // -- Animations ---------------------------------------------------
    pub animations: Vec<Animation>,

    // -- Appearance ----------------------------------------------------
    pub appearance: Appearance,

    // -- Line clamp ----------------------------------------------------
    /// Number of lines to clamp to, or 0 for no clamping. Layout asks
    /// [`clamped_lines`](Self::clamped_lines).
    pub line_clamp: u32,
    /// Whether `line_clamp` came from `-webkit-line-clamp`, which only
    /// applies to a `display: -webkit-box`.
    pub line_clamp_prefixed: bool,
    /// Whether `display` is `-webkit-box` (laid out as a block).
    pub webkit_box: bool,

    // -- Accent / caret colors -----------------------------------------
    pub accent_color: Option<Color>,
    /// `-webkit-text-fill-color`; `None` for `currentcolor`. Inherited.
    pub text_fill_color: Option<Color>,
    pub caret_color: Option<Color>,

    // -- Color scheme --------------------------------------------------
    pub color_scheme: ColorScheme,

    // -- Isolation -----------------------------------------------------
    pub isolation: Isolation,

    // -- Resize --------------------------------------------------------
    pub resize: Resize,

    // -- Touch action --------------------------------------------------
    pub touch_action: TouchAction,

    // -- Scroll/snap/overscroll ----------------------------------------
    pub scroll_behavior: ScrollBehavior,
    pub scroll_snap_align: ScrollSnapAlign,
    pub scroll_snap_stop: ScrollSnapStop,
    /// Raw `scroll-snap-type` value (e.g. "x mandatory"). Stored opaque.
    pub scroll_snap_type: Option<String>,
    pub overscroll_behavior_x: OverscrollBehavior,
    pub overscroll_behavior_y: OverscrollBehavior,

    // -- Compositing ---------------------------------------------------
    pub mix_blend_mode: BlendMode,
    pub background_blend_mode: BlendMode,
    pub backdrop_filters: Vec<FilterFunction>,
    pub background_clip: BackgroundBox,
    pub background_origin: BackgroundBox,
    pub image_rendering: ImageRendering,
    pub content_visibility: ContentVisibility,

    // -- Mask properties (compositor overhaul PR6) ---------------------
    /// `mask-image` — reuses the `BackgroundImage` shape so URL forms
    /// (`url(...)`), linear gradients, and radial gradients can all flow
    /// through the same compositor path.
    ///
    /// `BackgroundImage::None` = no mask.
    pub mask_image: BackgroundImage,
    /// `mask-mode` — alpha / luminance / match-source.
    pub mask_mode: crate::values::types::MaskMode,
    /// `mask-composite` (single-layer). Multi-layer composition falls
    /// back to `Add` until the compositor grows multi-layer support.
    pub mask_composite: crate::values::types::MaskComposite,
    /// `mask-clip` — which box is the mask clipped to.
    pub mask_clip: BackgroundBox,
    /// `mask-origin` — which box is the mask positioned relative to.
    pub mask_origin: BackgroundBox,
    /// `mask-position` — reused from the background-position machinery.
    pub mask_position: BackgroundPosition,
    /// `mask-size` — reused from background-size.
    pub mask_size: BackgroundSize,
    /// `mask-repeat` — reused from background-repeat.
    pub mask_repeat: BackgroundRepeat,

    // -- Font extensions -----------------------------------------------
    pub font_variant: FontVariant,
    pub font_stretch: FontStretch,
    pub font_kerning: FontKerning,
    /// Raw `font-feature-settings` (e.g. `"liga" on, "kern" off`). Stored opaque.
    pub font_feature_settings: Option<String>,

    // -- Text extensions -----------------------------------------------
    pub hyphens: Hyphens,
    pub text_align_last: TextAlignLast,
    pub text_justify: TextJustify,
    pub text_underline_position: TextUnderlinePosition,
    /// `text-decoration-thickness`. `None` = `auto`.
    pub text_decoration_thickness: Option<f32>,
    pub text_rendering: TextRendering,

    // -- 3D / clipping -------------------------------------------------
    /// Structured `clip-path` value. `None` means `clip-path: none`.
    pub clip_path: Option<ClipPath>,
    pub perspective: Option<f32>,
    /// Resolved `perspective-origin`. `None` means the spec default
    /// (50% 50%).
    pub perspective_origin: Option<PerspectiveOrigin>,
    pub backface_visibility: BackfaceVisibility,
    pub transform_style: TransformStyle,

    // -- Grid alignment extensions -------------------------------------
    pub justify_self: JustifySelf,
    pub justify_items: JustifySelf,

    // -- CSS custom properties (--*) ------------------------------------
    /// Shared copy-on-write (`Arc::make_mut`): every element inherits
    /// its parent's map, and design-system pages declare hundreds of
    /// tokens on `:root` (Wikipedia: ~200), so a deep copy per inherited
    /// style (and per layout box / text fragment cloning it) dominated
    /// layout time.
    pub custom_properties: Arc<FxHashMap<String, String>>,

    // -- Container queries ----------------------------------------------
    /// `container-type`. Default `Normal`. When set to `InlineSize` or
    /// `Size`, this element establishes a query container that
    /// descendant `@container` rules can target.
    pub container_type: ContainerType,
    /// `container-name`. Zero or more identifiers; an `@container name (...)`
    /// rule must match one of these names on an ancestor for its rules
    /// to apply. Empty means the container is unnamed and only matches
    /// nameless `@container (...)` queries.
    pub container_name: Vec<String>,

    // -- Field sizing ---------------------------------------------------
    /// `field-sizing` property for form controls. Default `Fixed`
    /// keeps the input at its CSS / `size` attribute width;
    /// `Content` shrinks/grows to fit the current value.
    pub field_sizing: FieldSizing,
}

/// Standard browser defaults (CSS 2.1 initial values).
impl Default for ComputedStyle {
    fn default() -> Self {
        let base_font_size: f32 = ROOT_FONT_SIZE;
        Self {
            // Display
            display: Display::Inline,
            visibility: Visibility::Visible,

            // Box model -- all zero
            margin_top: 0.0,
            margin_right: 0.0,
            margin_bottom: 0.0,
            margin_left: 0.0,
            padding_top: 0.0,
            padding_right: 0.0,
            padding_bottom: 0.0,
            padding_left: 0.0,
            border_top_width: 0.0,
            border_right_width: 0.0,
            border_bottom_width: 0.0,
            border_left_width: 0.0,
            border_top_color: Color::BLACK,
            border_right_color: Color::BLACK,
            border_bottom_color: Color::BLACK,
            border_left_color: Color::BLACK,
            border_top_style: BorderStyle::None,
            border_right_style: BorderStyle::None,
            border_bottom_style: BorderStyle::None,
            border_left_style: BorderStyle::None,

            // Dimensions
            width: Dimension::Auto,
            height: Dimension::Auto,
            max_width: Dimension::Auto,
            min_width: Dimension::Auto,
            max_height: Dimension::Auto,
            min_height: Dimension::Auto,

            // Text
            color: Color::BLACK,
            font_size: base_font_size,
            font_weight: FontWeight::NORMAL,
            font_style: FontStyle::Normal,
            font_family: FontFamily::default(),
            #[cfg(feature = "web-fonts")]
            web_font_id: None,
            text_align: TextAlign::Left,
            direction: TextDirection::Ltr,
            text_decoration: TextDecoration::NONE,
            text_indent: 0.0,
            text_transform: TextTransform::None,
            line_height: base_font_size * 1.5,
            line_height_factor: Some(1.5),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            white_space: WhiteSpace::Normal,
            text_wrap: TextWrap::Wrap,

            // Background -- transparent
            background_color: Color::rgba(0, 0, 0, 0),

            // List
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,

            // Table
            border_collapse: BorderCollapse::Separate,
            border_spacing: 0.0,

            // Float
            float: Float::None,
            clear: Clear::None,

            // Overflow
            overflow: Overflow::Visible,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,

            // Positioning
            position: Position::Static,
            top: Dimension::Auto,
            right: Dimension::Auto,
            bottom: Dimension::Auto,
            left: Dimension::Auto,
            z_index: 0,
            z_index_auto: true,

            // Replaced element sizing
            object_fit: ObjectFit::Fill,
            object_position: ObjectPosition::default(),

            // Interaction
            cursor: Cursor::Auto,
            pointer_events: PointerEvents::Auto,
            user_select: UserSelect::Auto,

            // Aspect ratio
            aspect_ratio: None,

            // Text underline offset
            text_underline_offset: 0.0,

            // Visual effects
            border_radius: BorderRadius::ZERO,
            box_shadow: Vec::new(),
            text_shadow: None,
            opacity: 1.0,

            // Outline
            outline_width: 0.0,
            outline_color: Color::BLACK,
            outline_style: BorderStyle::None,
            outline_offset: 0.0,

            // Box sizing
            box_sizing: BoxSizing::ContentBox,

            // Text overflow
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            text_overflow: TextOverflow::Clip,

            // Vertical alignment
            vertical_align: VerticalAlign::Baseline,

            // Background image
            background_image: BackgroundImage::None,
            background_size: BackgroundSize::Auto,
            background_position: BackgroundPosition::default(),
            background_repeat: BackgroundRepeat::Repeat,
            more_backgrounds: None,

            // Generated content
            content: None,
            before_content: None,
            after_content: None,
            counters: None,

            before_style: None,
            after_style: None,

            margin_left_auto: false,
            margin_right_auto: false,
            margin_top_auto: false,
            margin_bottom_auto: false,

            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_content: AlignContent::Stretch,
            align_self: AlignSelf::Auto,
            order: 0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Dimension::Auto,
            gap: 0.0,

            grid_template_columns: GridTemplate::default(),
            grid_template_rows: GridTemplate::default(),
            grid_column_start: GridLine::Auto,
            grid_column_end: GridLine::Auto,
            grid_row_start: GridLine::Auto,
            grid_row_end: GridLine::Auto,
            column_gap: 0.0,
            row_gap: 0.0,

            padding_top_pct: None,
            padding_right_pct: None,
            padding_bottom_pct: None,
            padding_left_pct: None,
            margin_top_pct: None,
            margin_right_pct: None,
            margin_bottom_pct: None,
            margin_left_pct: None,

            transforms: Vec::new(),
            transform_origin: None,

            filters: Vec::new(),

            will_change_promotes_layer: false,

            tab_size: 8,

            column_count: 0,
            column_width: 0.0,

            grid_auto_flow_column: false,
            grid_auto_flow_dense: false,
            grid_template_areas: Vec::new(),
            grid_auto_rows: Vec::new(),
            grid_auto_columns: Vec::new(),

            table_layout_fixed: false,

            transitions: Vec::new(),

            animations: Vec::new(),

            appearance: Appearance::Auto,
            line_clamp: 0,
            line_clamp_prefixed: false,
            webkit_box: false,
            accent_color: None,
            text_fill_color: None,
            caret_color: None,
            color_scheme: ColorScheme::Normal,
            isolation: Isolation::Auto,
            resize: Resize::None,
            touch_action: TouchAction::Auto,

            scroll_behavior: ScrollBehavior::Auto,
            scroll_snap_align: ScrollSnapAlign::None,
            scroll_snap_stop: ScrollSnapStop::Normal,
            scroll_snap_type: None,
            overscroll_behavior_x: OverscrollBehavior::Auto,
            overscroll_behavior_y: OverscrollBehavior::Auto,

            mix_blend_mode: BlendMode::Normal,
            background_blend_mode: BlendMode::Normal,
            backdrop_filters: Vec::new(),
            background_clip: BackgroundBox::BorderBox,
            background_origin: BackgroundBox::PaddingBox,
            image_rendering: ImageRendering::Auto,
            content_visibility: ContentVisibility::Visible,

            mask_image: BackgroundImage::None,
            mask_mode: crate::values::types::MaskMode::MatchSource,
            mask_composite: crate::values::types::MaskComposite::Add,
            mask_clip: BackgroundBox::BorderBox,
            mask_origin: BackgroundBox::BorderBox,
            mask_position: BackgroundPosition::default(),
            mask_size: BackgroundSize::Auto,
            mask_repeat: BackgroundRepeat::Repeat,

            font_variant: FontVariant::Normal,
            font_stretch: FontStretch::Normal,
            font_kerning: FontKerning::Auto,
            font_feature_settings: None,

            hyphens: Hyphens::Manual,
            text_align_last: TextAlignLast::Auto,
            text_justify: TextJustify::Auto,
            text_underline_position: TextUnderlinePosition::Auto,
            text_decoration_thickness: None,
            text_rendering: TextRendering::Auto,

            clip_path: None,
            perspective: None,
            perspective_origin: None,
            backface_visibility: BackfaceVisibility::Visible,
            transform_style: TransformStyle::Flat,

            justify_self: JustifySelf::Auto,
            justify_items: JustifySelf::Stretch,

            custom_properties: Arc::default(),

            container_type: ContainerType::Normal,
            container_name: Vec::new(),

            field_sizing: FieldSizing::Fixed,
        }
    }
}

impl ComputedStyle {
    /// Set the values after the first of one `background-*` list.
    pub(super) fn set_more_backgrounds<T>(
        &mut self,
        list: impl Fn(&mut MoreBackgrounds) -> &mut Vec<T>,
        values: Vec<T>,
    ) {
        // (Nearly always there are none, and were none.)
        if values.is_empty() && self.more_backgrounds.is_none() {
            return;
        }
        let more = self.more_backgrounds.get_or_insert_default();
        *list(Arc::make_mut(more)) = values;
    }

    /// Whether any layer of the background has an image.
    pub fn has_background_image(&self) -> bool {
        let is_image = |image: &BackgroundImage| !matches!(image, BackgroundImage::None);
        is_image(&self.background_image)
            || (self.more_backgrounds.is_some() && self.background_images().any(is_image))
    }

    /// The images of the background, the topmost one first.
    pub fn background_images(&self) -> impl Iterator<Item = &BackgroundImage> {
        let more = self.more_backgrounds.as_ref();
        std::iter::once(&self.background_image)
            .chain(more.into_iter().flat_map(|m| &m.images))
            .take(MAX_BACKGROUND_LAYERS)
    }

    /// The layers of the background, the topmost one first: one for each
    /// image. A list with fewer values starts again.
    pub fn background_layers(
        &self,
    ) -> impl DoubleEndedIterator<Item = BackgroundLayer<'_>> + ExactSizeIterator {
        fn nth<T: Copy>(first: T, more: Option<&Vec<T>>, i: usize) -> T {
            match (more, more.map_or(0, |m| i % (m.len() + 1))) {
                (Some(more), n) if n > 0 => more[n - 1],
                _ => first,
            }
        }
        let more = self.more_backgrounds.as_deref();
        let images = more.map_or(&[][..], |m| &m.images);
        (0..(images.len() + 1).min(MAX_BACKGROUND_LAYERS)).map(move |i| BackgroundLayer {
            image: if i == 0 {
                &self.background_image
            } else {
                &images[i - 1]
            },
            size: nth(self.background_size, more.map(|m| &m.sizes), i),
            position: nth(self.background_position, more.map(|m| &m.positions), i),
            repeat: nth(self.background_repeat, more.map(|m| &m.repeats), i),
            clip: nth(self.background_clip, more.map(|m| &m.clips), i),
            origin: nth(self.background_origin, more.map(|m| &m.origins), i),
        })
    }

    /// How many lines of its content the box shows (`line-clamp`), if it
    /// is limited.
    pub fn clamped_lines(&self) -> Option<u32> {
        let applies = self.webkit_box || !self.line_clamp_prefixed;
        (self.line_clamp > 0 && applies).then_some(self.line_clamp)
    }

    /// Whether this element's `color-scheme` resolves to dark mode.
    /// Used by `light-dark()` to pick the dark argument.
    pub fn is_dark_scheme(&self) -> bool {
        matches!(self.color_scheme, ColorScheme::Dark)
    }

    /// Return the serialized CSS value for a given property name.
    ///
    /// Handles the ~20 most common properties queried via
    /// `getComputedStyle().getPropertyValue()`.
    pub fn get_property_value(&self, property: &str) -> String {
        fn color_to_css(c: Color) -> String {
            if c.a == 255 {
                format!("rgb({}, {}, {})", c.r, c.g, c.b)
            } else {
                let a = f64::from(c.a) / 255.0;
                format!("rgba({}, {}, {}, {a:.2})", c.r, c.g, c.b)
            }
        }
        fn dim_to_css(d: Dimension) -> String {
            match d {
                Dimension::Auto => "auto".into(),
                Dimension::Px(v) => format!("{v}px"),
                Dimension::Percent(v) => format!("{v}%"),
                Dimension::MinContent => "min-content".into(),
                Dimension::MaxContent => "max-content".into(),
                Dimension::FitContent => "fit-content".into(),
            }
        }
        match property {
            "color" => color_to_css(self.color),
            "background-color" => color_to_css(self.background_color),
            "display" => match self.display {
                Display::Block => "block",
                Display::FlowRoot => "flow-root",
                Display::Inline => "inline",
                Display::InlineBlock => "inline-block",
                Display::Flex => "flex",
                Display::InlineFlex => "inline-flex",
                Display::Grid => "grid",
                Display::InlineGrid => "inline-grid",
                Display::ListItem => "list-item",
                Display::Table => "table",
                Display::TableRow => "table-row",
                Display::TableRowGroup => "table-row-group",
                Display::TableCaption => "table-caption",
                Display::TableCell => "table-cell",
                Display::None => "none",
            }
            .into(),
            "position" => match self.position {
                Position::Static => "static",
                Position::Relative => "relative",
                Position::Absolute => "absolute",
                Position::Fixed => "fixed",
                Position::Sticky => "sticky",
            }
            .into(),
            "visibility" => match self.visibility {
                Visibility::Visible => "visible",
                Visibility::Hidden => "hidden",
            }
            .into(),
            "font-size" => format!("{}px", self.font_size),
            "font-weight" => format!("{}", self.font_weight.0),
            "line-height" => format!("{}px", self.line_height),
            "width" => dim_to_css(self.width),
            "height" => dim_to_css(self.height),
            "margin-top" => format!("{}px", self.margin_top),
            "margin-right" => format!("{}px", self.margin_right),
            "margin-bottom" => format!("{}px", self.margin_bottom),
            "margin-left" => format!("{}px", self.margin_left),
            "padding-top" => format!("{}px", self.padding_top),
            "padding-right" => format!("{}px", self.padding_right),
            "padding-bottom" => format!("{}px", self.padding_bottom),
            "padding-left" => format!("{}px", self.padding_left),
            "border-top-width" => format!("{}px", self.border_top_width),
            "border-right-width" => format!("{}px", self.border_right_width),
            "border-bottom-width" => format!("{}px", self.border_bottom_width),
            "border-left-width" => format!("{}px", self.border_left_width),
            "opacity" => format!("{}", self.opacity),
            "z-index" => {
                if self.z_index_auto {
                    "auto".into()
                } else {
                    format!("{}", self.z_index)
                }
            },
            "overflow" => match self.overflow {
                Overflow::Visible => "visible",
                Overflow::Hidden => "hidden",
                Overflow::Scroll => "scroll",
                Overflow::Auto => "auto",
            }
            .into(),
            "text-align" => match self.text_align {
                TextAlign::Left => "left",
                TextAlign::Right => "right",
                TextAlign::Center => "center",
                TextAlign::Justify => "justify",
            }
            .into(),
            "border-radius" => {
                // (Percentages are stored as negative numbers.)
                let text = |r: f32| {
                    if r < 0.0 {
                        format!("{}%", -r)
                    } else {
                        format!("{r}px")
                    }
                };
                let r = &self.border_radius;
                if r.is_uniform() {
                    text(r.top_left)
                } else {
                    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
                        .map(text)
                        .join(" ")
                }
            },
            "float" => match self.float {
                Float::None => "none",
                Float::Left => "left",
                Float::Right => "right",
            }
            .into(),
            "max-width" => dim_to_css(self.max_width),
            "max-height" => dim_to_css(self.max_height),
            "min-width" => dim_to_css(self.min_width),
            "min-height" => dim_to_css(self.min_height),
            "top" => dim_to_css(self.top),
            "right" => dim_to_css(self.right),
            "bottom" => dim_to_css(self.bottom),
            "left" => dim_to_css(self.left),
            "cursor" => match self.cursor {
                Cursor::Auto => "auto",
                Cursor::Default => "default",
                Cursor::Pointer => "pointer",
                Cursor::Text => "text",
                Cursor::Move => "move",
                Cursor::NotAllowed => "not-allowed",
                Cursor::Crosshair => "crosshair",
                Cursor::Wait => "wait",
                Cursor::Help => "help",
                Cursor::Grab => "grab",
                Cursor::Grabbing => "grabbing",
                Cursor::None => "none",
                _ => "auto",
            }
            .into(),
            "pointer-events" => match self.pointer_events {
                PointerEvents::Auto => "auto",
                PointerEvents::None => "none",
            }
            .into(),
            "user-select" => match self.user_select {
                UserSelect::Auto => "auto",
                UserSelect::None => "none",
                UserSelect::Text => "text",
                UserSelect::All => "all",
            }
            .into(),
            "aspect-ratio" => match self.aspect_ratio {
                Some(r) => format!("{r}"),
                None => "auto".into(),
            },
            "direction" => match self.direction {
                TextDirection::Ltr | TextDirection::Auto => "ltr",
                TextDirection::Rtl => "rtl",
            }
            .into(),
            _ => String::new(),
        }
    }

    /// Create an initial style that inherits inheritable properties from
    /// the given parent style. Non-inheritable properties keep their
    /// CSS initial values.
    pub fn inherit(parent: &ComputedStyle) -> Self {
        ComputedStyle {
            // Inherited text properties.
            color: parent.color,
            font_size: parent.font_size,
            font_weight: parent.font_weight,
            font_style: parent.font_style,
            font_family: parent.font_family.clone(),
            #[cfg(feature = "web-fonts")]
            web_font_id: parent.web_font_id,
            text_align: parent.text_align,
            direction: parent.direction,
            text_decoration: parent.text_decoration,
            text_indent: parent.text_indent,
            text_transform: parent.text_transform,
            line_height: parent.line_height,
            line_height_factor: parent.line_height_factor,
            letter_spacing: parent.letter_spacing,
            text_fill_color: parent.text_fill_color,
            word_spacing: parent.word_spacing,
            white_space: parent.white_space,
            text_wrap: parent.text_wrap,
            // Inherited text shadow.
            text_shadow: parent.text_shadow,
            // Inherited visibility.
            visibility: parent.visibility,
            // Inherited list properties.
            list_style_type: parent.list_style_type.clone(),
            list_style_position: parent.list_style_position,
            // Inherited table properties.
            border_collapse: parent.border_collapse,
            border_spacing: parent.border_spacing,
            // Inherited interaction properties.
            cursor: parent.cursor,
            pointer_events: parent.pointer_events,
            user_select: parent.user_select,
            // Inherited font extensions.
            font_variant: parent.font_variant,
            font_stretch: parent.font_stretch,
            font_kerning: parent.font_kerning,
            font_feature_settings: parent.font_feature_settings.clone(),
            // Inherited text extensions.
            hyphens: parent.hyphens,
            text_align_last: parent.text_align_last,
            text_justify: parent.text_justify,
            text_underline_position: parent.text_underline_position,
            text_rendering: parent.text_rendering,
            image_rendering: parent.image_rendering,
            // CSS custom properties always inherit.
            custom_properties: Arc::clone(&parent.custom_properties),
            // Non-inherited properties keep CSS initial values.
            ..ComputedStyle::default()
        }
    }

    /// Copy one *inherited* property's value from `parent` (the CSS-wide
    /// `inherit` / `unset` keywords). Returns `false` — and changes
    /// nothing — for properties that are not inherited; mirrors the field
    /// list of [`ComputedStyle::inherit`].
    pub(crate) fn inherit_property_from(&mut self, property: &str, parent: &ComputedStyle) -> bool {
        match property {
            "color" => self.color = parent.color,
            "font-size" => self.font_size = parent.font_size,
            "font-weight" => self.font_weight = parent.font_weight,
            "font-style" => self.font_style = parent.font_style,
            "font-family" => {
                self.font_family = parent.font_family.clone();
                #[cfg(feature = "web-fonts")]
                {
                    self.web_font_id = parent.web_font_id;
                }
            },
            "text-align" => self.text_align = parent.text_align,
            "direction" => self.direction = parent.direction,
            "text-decoration" => self.text_decoration = parent.text_decoration,
            "text-indent" => self.text_indent = parent.text_indent,
            "text-transform" => self.text_transform = parent.text_transform,
            "line-height" => {
                self.line_height = parent.line_height;
                self.line_height_factor = parent.line_height_factor;
            },
            "letter-spacing" => self.letter_spacing = parent.letter_spacing,
            "-webkit-text-fill-color" => self.text_fill_color = parent.text_fill_color,
            "word-spacing" => self.word_spacing = parent.word_spacing,
            "white-space" => self.white_space = parent.white_space,
            "text-wrap" => self.text_wrap = parent.text_wrap,
            "text-shadow" => self.text_shadow = parent.text_shadow,
            "visibility" => self.visibility = parent.visibility,
            "list-style-type" => self.list_style_type = parent.list_style_type.clone(),
            "list-style-position" => self.list_style_position = parent.list_style_position,
            "border-collapse" => self.border_collapse = parent.border_collapse,
            "border-spacing" => self.border_spacing = parent.border_spacing,
            "cursor" => self.cursor = parent.cursor,
            "pointer-events" => self.pointer_events = parent.pointer_events,
            "user-select" => self.user_select = parent.user_select,
            "font-variant" => self.font_variant = parent.font_variant,
            "font-stretch" => self.font_stretch = parent.font_stretch,
            "font-kerning" => self.font_kerning = parent.font_kerning,
            "font-feature-settings" => {
                self.font_feature_settings = parent.font_feature_settings.clone();
            },
            "hyphens" => self.hyphens = parent.hyphens,
            "text-align-last" => self.text_align_last = parent.text_align_last,
            "text-justify" => self.text_justify = parent.text_justify,
            "text-underline-position" => {
                self.text_underline_position = parent.text_underline_position;
            },
            "text-rendering" => self.text_rendering = parent.text_rendering,
            "image-rendering" => self.image_rendering = parent.image_rendering,
            _ => return false,
        }
        true
    }

    /// Copy one *non-inherited* longhand's computed value from `parent`,
    /// for an explicit `inherit` (which, unlike `unset`, takes the parent
    /// value for every property). Returns `false` for properties this
    /// table does not cover (and inherited ones, see
    /// [`ComputedStyle::inherit_property_from`]).
    pub(crate) fn inherit_non_inherited_from(
        &mut self,
        property: &str,
        parent: &ComputedStyle,
    ) -> bool {
        match property {
            "display" => self.display = parent.display,
            "position" => self.position = parent.position,
            "top" => self.top = parent.top,
            "right" => self.right = parent.right,
            "bottom" => self.bottom = parent.bottom,
            "left" => self.left = parent.left,
            "z-index" => {
                self.z_index = parent.z_index;
                self.z_index_auto = parent.z_index_auto;
            },
            "width" => self.width = parent.width,
            "height" => self.height = parent.height,
            "min-width" => self.min_width = parent.min_width,
            "max-width" => self.max_width = parent.max_width,
            "min-height" => self.min_height = parent.min_height,
            "max-height" => self.max_height = parent.max_height,
            "margin-top" => {
                self.margin_top = parent.margin_top;
                self.margin_top_auto = parent.margin_top_auto;
                self.margin_top_pct = parent.margin_top_pct;
            },
            "margin-right" => {
                self.margin_right = parent.margin_right;
                self.margin_right_auto = parent.margin_right_auto;
                self.margin_right_pct = parent.margin_right_pct;
            },
            "margin-bottom" => {
                self.margin_bottom = parent.margin_bottom;
                self.margin_bottom_auto = parent.margin_bottom_auto;
                self.margin_bottom_pct = parent.margin_bottom_pct;
            },
            "margin-left" => {
                self.margin_left = parent.margin_left;
                self.margin_left_auto = parent.margin_left_auto;
                self.margin_left_pct = parent.margin_left_pct;
            },
            "padding-top" => {
                self.padding_top = parent.padding_top;
                self.padding_top_pct = parent.padding_top_pct;
            },
            "padding-right" => {
                self.padding_right = parent.padding_right;
                self.padding_right_pct = parent.padding_right_pct;
            },
            "padding-bottom" => {
                self.padding_bottom = parent.padding_bottom;
                self.padding_bottom_pct = parent.padding_bottom_pct;
            },
            "padding-left" => {
                self.padding_left = parent.padding_left;
                self.padding_left_pct = parent.padding_left_pct;
            },
            "border-top-width" => self.border_top_width = parent.border_top_width,
            "border-right-width" => self.border_right_width = parent.border_right_width,
            "border-bottom-width" => self.border_bottom_width = parent.border_bottom_width,
            "border-left-width" => self.border_left_width = parent.border_left_width,
            "border-top-color" => self.border_top_color = parent.border_top_color,
            "border-right-color" => self.border_right_color = parent.border_right_color,
            "border-bottom-color" => self.border_bottom_color = parent.border_bottom_color,
            "border-left-color" => self.border_left_color = parent.border_left_color,
            "border-top-style" => self.border_top_style = parent.border_top_style,
            "border-right-style" => self.border_right_style = parent.border_right_style,
            "border-bottom-style" => self.border_bottom_style = parent.border_bottom_style,
            "border-left-style" => self.border_left_style = parent.border_left_style,
            "border-radius" => self.border_radius = parent.border_radius,
            "border-top-left-radius" => {
                self.border_radius.top_left = parent.border_radius.top_left;
            },
            "border-top-right-radius" => {
                self.border_radius.top_right = parent.border_radius.top_right;
            },
            "border-bottom-right-radius" => {
                self.border_radius.bottom_right = parent.border_radius.bottom_right;
            },
            "border-bottom-left-radius" => {
                self.border_radius.bottom_left = parent.border_radius.bottom_left;
            },
            "background-color" => self.background_color = parent.background_color,
            "background-image" => {
                self.background_image = parent.background_image.clone();
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.images,
                    more.map(|m| m.images.clone()).unwrap_or_default(),
                );
            },
            "background-size" => {
                self.background_size = parent.background_size;
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.sizes,
                    more.map(|m| m.sizes.clone()).unwrap_or_default(),
                );
            },
            "background-position" => {
                self.background_position = parent.background_position;
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.positions,
                    more.map(|m| m.positions.clone()).unwrap_or_default(),
                );
            },
            "background-repeat" => {
                self.background_repeat = parent.background_repeat;
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.repeats,
                    more.map(|m| m.repeats.clone()).unwrap_or_default(),
                );
            },
            "background-clip" => {
                self.background_clip = parent.background_clip;
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.clips,
                    more.map(|m| m.clips.clone()).unwrap_or_default(),
                );
            },
            "background-origin" => {
                self.background_origin = parent.background_origin;
                let more = parent.more_backgrounds.as_ref();
                self.set_more_backgrounds(
                    |m| &mut m.origins,
                    more.map(|m| m.origins.clone()).unwrap_or_default(),
                );
            },
            "float" => self.float = parent.float,
            "clear" => self.clear = parent.clear,
            "overflow" => {
                self.overflow = parent.overflow;
                self.overflow_x = parent.overflow_x;
                self.overflow_y = parent.overflow_y;
            },
            "overflow-x" => self.overflow_x = parent.overflow_x,
            "overflow-y" => self.overflow_y = parent.overflow_y,
            "opacity" => self.opacity = parent.opacity,
            "box-shadow" => self.box_shadow = parent.box_shadow.clone(),
            "box-sizing" => self.box_sizing = parent.box_sizing,
            "vertical-align" => self.vertical_align = parent.vertical_align,
            "outline-width" => self.outline_width = parent.outline_width,
            "outline-color" => self.outline_color = parent.outline_color,
            "outline-style" => self.outline_style = parent.outline_style,
            "outline-offset" => self.outline_offset = parent.outline_offset,
            "text-overflow" => self.text_overflow = parent.text_overflow,
            "object-fit" => self.object_fit = parent.object_fit,
            "object-position" => self.object_position = parent.object_position,
            "aspect-ratio" => self.aspect_ratio = parent.aspect_ratio,
            "flex-direction" => self.flex_direction = parent.flex_direction,
            "flex-wrap" => self.flex_wrap = parent.flex_wrap,
            "justify-content" => self.justify_content = parent.justify_content,
            "align-items" => self.align_items = parent.align_items,
            "align-content" => self.align_content = parent.align_content,
            "align-self" => self.align_self = parent.align_self,
            "order" => self.order = parent.order,
            "flex-grow" => self.flex_grow = parent.flex_grow,
            "flex-shrink" => self.flex_shrink = parent.flex_shrink,
            "flex-basis" => self.flex_basis = parent.flex_basis,
            "gap" => {
                self.gap = parent.gap;
                self.column_gap = parent.column_gap;
                self.row_gap = parent.row_gap;
            },
            "column-gap" => self.column_gap = parent.column_gap,
            "row-gap" => self.row_gap = parent.row_gap,
            "transform" => self.transforms = parent.transforms.clone(),
            "transform-origin" => self.transform_origin = parent.transform_origin,
            "filter" => self.filters = parent.filters.clone(),
            "table-layout" => self.table_layout_fixed = parent.table_layout_fixed,
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_style_has_browser_defaults() {
        let s = ComputedStyle::default();
        assert_eq!(s.display, Display::Inline);
        assert_eq!(s.visibility, Visibility::Visible);
        assert_eq!(s.color, Color::BLACK);
        assert!((s.font_size - ROOT_FONT_SIZE).abs() < f32::EPSILON);
        assert_eq!(s.font_weight, FontWeight::NORMAL);
        assert_eq!(s.font_style, FontStyle::Normal);
        assert_eq!(s.font_family, FontFamily::default());
        assert!((s.line_height - ROOT_FONT_SIZE * 1.5).abs() < 0.01);
        assert!((s.margin_top).abs() < f32::EPSILON);
        assert!((s.padding_top).abs() < f32::EPSILON);
        assert!((s.border_top_width).abs() < f32::EPSILON);
        assert_eq!(s.background_color, Color::rgba(0, 0, 0, 0));
        assert_eq!(s.float, Float::None);
        assert_eq!(s.overflow, Overflow::Visible);
        assert_eq!(s.text_align, TextAlign::Left);
        assert_eq!(s.text_decoration, TextDecoration::NONE);
        assert_eq!(s.white_space, WhiteSpace::Normal);
        assert_eq!(s.list_style_type, ListStyleType::Disc);
        assert_eq!(s.border_collapse, BorderCollapse::Separate);
    }

    #[test]
    fn inherit_copies_inheritable_properties() {
        let parent = ComputedStyle {
            color: Color::rgb(255, 0, 0),
            font_size: 20.0,
            font_weight: FontWeight::BOLD,
            text_align: TextAlign::Center,
            visibility: Visibility::Hidden,
            list_style_type: ListStyleType::Square,
            ..Default::default()
        };

        let child = ComputedStyle::inherit(&parent);

        // Inherited.
        assert_eq!(child.color, Color::rgb(255, 0, 0));
        assert!((child.font_size - 20.0).abs() < f32::EPSILON);
        assert_eq!(child.font_weight, FontWeight::BOLD);
        assert_eq!(child.text_align, TextAlign::Center);
        assert_eq!(child.visibility, Visibility::Hidden);
        assert_eq!(child.list_style_type, ListStyleType::Square);

        // Non-inherited: should be initial values, not parent's.
        assert_eq!(child.display, Display::Inline);
        assert!((child.margin_top).abs() < f32::EPSILON);
        assert_eq!(child.background_color, Color::rgba(0, 0, 0, 0));
        assert_eq!(child.float, Float::None);
    }

    mod prop {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            /// ComputedStyle::inherit preserves inheritable props.
            #[test]
            fn inherit_preserves_font_size(fs in 1.0f32..100.0) {
                let parent = ComputedStyle {
                    font_size: fs,
                    ..Default::default()
                };
                let child = ComputedStyle::inherit(&parent);
                prop_assert!(
                    (child.font_size - fs).abs() < 0.001,
                    "inherited font_size: got {}, expected {fs}",
                    child.font_size,
                );
            }

            /// ComputedStyle::inherit resets non-inheritable props.
            #[test]
            fn inherit_resets_margin(
                mt in 1.0f32..100.0,
                mr in 1.0f32..100.0,
            ) {
                let parent = ComputedStyle {
                    margin_top: mt,
                    margin_right: mr,
                    ..Default::default()
                };
                let child = ComputedStyle::inherit(&parent);
                prop_assert!(
                    child.margin_top.abs() < 0.001,
                    "margin_top should be reset, got {}",
                    child.margin_top,
                );
                prop_assert!(
                    child.margin_right.abs() < 0.001,
                    "margin_right should be reset, got {}",
                    child.margin_right,
                );
            }
        }
    }
}
