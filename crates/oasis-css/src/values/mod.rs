//! CSS computed value types.
//!
//! These types represent the *computed* values after cascade resolution -- the
//! final concrete values consumed by the layout engine. Every property has a
//! single canonical representation (e.g. all lengths are resolved to `f32`
//! pixels, all colors to `Color`).

mod apply;
mod computed;
mod grid;
pub(crate) mod resolve;
mod shared;
pub mod types;
mod zoom;

// Re-export everything so the public API is unchanged.
pub use computed::{ComputedStyle, MAX_TAB_SIZE};
pub use shared::SharedStyle;
#[allow(unused_imports)]
pub use types::{
    AlignContent, AlignItems, AlignSelf, Animation, AnimationDirection, AnimationFillMode,
    AnimationPlayState, Appearance, BackgroundBox, BackgroundImage, BackgroundLayer,
    BackgroundPosition, BackgroundRepeat, BackgroundSize, BorderCollapse, BorderRadius,
    BorderStyle, BoxShadow, BoxSizing, Clear, ClipLength, ClipPath, ClipRadius, ColorScheme,
    ConicGradient, Cursor, Dimension, Display, FilterFunction, FlexDirection, FlexWrap, Float,
    FontFamily, FontFamilyName, FontStyle, FontWeight, GradientDirection, GradientLength,
    GradientStop, GridAutoRepeat, GridLine, GridTemplate, GridTrackSize, Isolation, JustifyContent,
    JustifySelf, LinearGradient, ListStylePosition, ListStyleType, MAX_BACKGROUND_LAYERS,
    MoreBackgrounds, ObjectFit, ObjectPosition, Overflow, OverflowWrap, PerspectiveOrigin,
    PointerEvents, Position, ROOT_FONT_SIZE, RadialGradient, RadialSize, Resize, TextAlign,
    TextDecoration, TextDecorationLine, TextDecorationStyle, TextDirection, TextOverflow,
    TextShadow, TextTransform, TextWrap, TimingFunction, TouchAction, TrackBreadth,
    TransformFunction, TransformOrigin, Transition, UserSelect, VerticalAlign, Visibility,
    WhiteSpace, WordBreak,
};
