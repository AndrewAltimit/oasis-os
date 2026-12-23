//! Tests for `apply_declaration` and the surrounding helper layer.
#![allow(clippy::unwrap_used)]

use oasis_types::backend::Color;

use super::super::computed::ComputedStyle;
use super::super::types::{
    BackfaceVisibility, BackgroundBox, BlendMode, ContentVisibility, FontStretch, Hyphens,
    ImageRendering, JustifySelf, OverscrollBehavior, ScrollBehavior, TextAlign, TextAlignLast,
    TextDirection, TextShadow, TimingFunction, TransformStyle,
};
use super::parsers::parse_time;
use crate::parser::{CssColor, CssValue, LengthUnit};
use crate::values::types::ROOT_FONT_SIZE;
use crate::values::{
    BackgroundImage, BorderStyle, Dimension, Display, FontWeight, GradientDirection, GradientStop,
    LinearGradient,
};

/// Regression: `tab-size: 2147483647` reached layout unclamped, whose
/// tab expansion then pushed two billion spaces per tab.
#[test]
fn tab_size_is_clamped() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("tab-size", &CssValue::Number(2_147_483_647.0), 16.0);
    assert_eq!(s.tab_size, crate::values::MAX_TAB_SIZE);
    s.apply_declaration("tab-size", &CssValue::Number(4.0), 16.0);
    assert_eq!(s.tab_size, 4);
    s.apply_declaration("tab-size", &CssValue::Number(0.0), 16.0);
    assert_eq!(s.tab_size, 1);
}

#[test]
fn apply_keyword_display() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("display", &CssValue::Keyword("block".into()), 16.0);
    assert_eq!(s.display, Display::Block);
}

#[test]
fn apply_px_margin() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("margin", &CssValue::Length(10.0, LengthUnit::Px), 16.0);
    assert!((s.margin_top - 10.0).abs() < f32::EPSILON);
    assert!((s.margin_right - 10.0).abs() < f32::EPSILON);
    assert!((s.margin_bottom - 10.0).abs() < f32::EPSILON);
    assert!((s.margin_left - 10.0).abs() < f32::EPSILON);
}

#[test]
fn apply_em_padding() {
    let mut s = ComputedStyle::default();
    // 1.5em with parent font-size 20px = 30px.
    s.apply_declaration("padding-top", &CssValue::Length(1.5, LengthUnit::Em), 20.0);
    assert!((s.padding_top - 30.0).abs() < f32::EPSILON);
}

#[test]
fn apply_color_keyword() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("color", &CssValue::Keyword("red".into()), 16.0);
    assert_eq!(s.color, Color::rgb(255, 0, 0));
}

#[test]
fn apply_color_value() {
    let mut s = ComputedStyle::default();
    let c = CssColor {
        r: 10,
        g: 20,
        b: 30,
        a: 255,
    };
    s.apply_declaration("color", &CssValue::Color(c), 16.0);
    assert_eq!(s.color, Color::rgb(10, 20, 30));
}

#[test]
fn apply_font_size_updates_line_height() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-size", &CssValue::Length(20.0, LengthUnit::Px), 16.0);
    assert!((s.font_size - 20.0).abs() < f32::EPSILON);
    // Line height should be recomputed: 20 * 1.5 = 30.
    assert!((s.line_height - 30.0).abs() < 0.01);
}

#[test]
fn apply_font_weight_bold_keyword() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-weight", &CssValue::Keyword("bold".into()), 16.0);
    assert_eq!(s.font_weight, FontWeight::BOLD);
}

#[test]
fn apply_font_weight_bold_number() {
    // The CSS parser normalises "bold" to Number(700.0).
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-weight", &CssValue::Number(700.0), 16.0);
    assert_eq!(s.font_weight, FontWeight::BOLD);
}

#[test]
fn apply_font_weight_normal_number() {
    let mut s = ComputedStyle {
        font_weight: FontWeight::BOLD,
        ..Default::default()
    };
    s.apply_declaration("font-weight", &CssValue::Number(400.0), 16.0);
    assert_eq!(s.font_weight, FontWeight::NORMAL);
}

#[test]
fn apply_font_weight_numeric() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-weight", &CssValue::Number(300.0), 16.0);
    assert_eq!(s.font_weight, FontWeight(300));
    assert!(!s.font_weight.is_bold());
    s.apply_declaration("font-weight", &CssValue::Number(600.0), 16.0);
    assert_eq!(s.font_weight, FontWeight(600));
    assert!(s.font_weight.is_bold());
}

#[test]
fn apply_dimension_percent() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("width", &CssValue::Percentage(50.0), 16.0);
    assert_eq!(s.width, Dimension::Percent(50.0));
}

#[test]
fn apply_dimension_auto() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("width", &CssValue::Keyword("auto".into()), 16.0);
    assert_eq!(s.width, Dimension::Auto);
}

#[test]
fn apply_border_shorthand() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("border-style", &CssValue::Keyword("solid".into()), 16.0);
    assert_eq!(s.border_top_style, BorderStyle::Solid);
    assert_eq!(s.border_right_style, BorderStyle::Solid);
    assert_eq!(s.border_bottom_style, BorderStyle::Solid);
    assert_eq!(s.border_left_style, BorderStyle::Solid);
}

#[test]
fn apply_background_color() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("background-color", &CssValue::Keyword("white".into()), 16.0);
    assert_eq!(s.background_color, Color::WHITE);
}

#[test]
fn apply_unknown_property_is_noop() {
    let mut s = ComputedStyle::default();
    let before = s.clone();
    s.apply_declaration("unknown-prop", &CssValue::Keyword("something".into()), 16.0);
    // Nothing should have changed.
    assert_eq!(s.display, before.display);
    assert_eq!(s.color, before.color);
}

#[test]
fn resolve_font_size_keywords() {
    let mut s = ComputedStyle::default();
    let parent = ROOT_FONT_SIZE;
    s.apply_declaration("font-size", &CssValue::Keyword("small".into()), parent);
    // Absolute-size keywords anchor to the CSS "medium" default
    // (16 px per CSS 2.1 §15.7), not the PSP-tuned `ROOT_FONT_SIZE`.
    // Changed because old.reddit leans on `small`/`x-small` for its
    // taglines and buttons and the 8px-anchored resolution made
    // links unreadable/unclickable on desktop viewports.
    let expected_small = 16.0_f32 * 0.8125;
    assert!((s.font_size - expected_small).abs() < f32::EPSILON);

    s.apply_declaration("font-size", &CssValue::Keyword("larger".into()), parent);
    // `larger` still scales against the parent computed size, not
    // the absolute-size anchor.
    let expected_larger = parent * 1.2;
    assert!((s.font_size - expected_larger).abs() < 0.01);
}

#[test]
fn resolve_line_height_number_multiplier() {
    let mut s = ComputedStyle {
        font_size: 20.0,
        ..Default::default()
    };
    s.apply_declaration("line-height", &CssValue::Number(1.5), 16.0);
    // 1.5 * 20.0 = 30.0
    assert!((s.line_height - 30.0).abs() < f32::EPSILON);
}

#[test]
fn test_margin_auto_vertical_flags() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("margin-top", &CssValue::Keyword("auto".into()), 16.0);
    assert!(s.margin_top_auto, "margin-top: auto should set flag");
    assert_eq!(s.margin_top, 0.0);

    s.apply_declaration("margin-bottom", &CssValue::Keyword("auto".into()), 16.0);
    assert!(s.margin_bottom_auto, "margin-bottom: auto should set flag");
    assert_eq!(s.margin_bottom, 0.0);
}

#[test]
fn test_margin_shorthand_preserves_auto() {
    use crate::parser::LengthUnit;

    let mut s = ComputedStyle::default();
    // margin: 0 auto => top/bottom=0, left/right=auto
    // The shorthand is expanded by the parser, but here we test
    // individual property application after expansion.
    s.apply_declaration("margin-top", &CssValue::Length(0.0, LengthUnit::Px), 16.0);
    s.apply_declaration("margin-right", &CssValue::Keyword("auto".into()), 16.0);
    s.apply_declaration(
        "margin-bottom",
        &CssValue::Length(0.0, LengthUnit::Px),
        16.0,
    );
    s.apply_declaration("margin-left", &CssValue::Keyword("auto".into()), 16.0);

    assert!(s.margin_left_auto);
    assert!(s.margin_right_auto);
    assert!(!s.margin_top_auto);
    assert!(!s.margin_bottom_auto);
}

#[test]
fn test_currentcolor_resolves_to_element_color() {
    let mut s = ComputedStyle {
        color: Color::rgb(255, 0, 0),
        ..Default::default()
    };
    s.apply_declaration(
        "border-top-color",
        &CssValue::Keyword("currentcolor".into()),
        16.0,
    );
    assert_eq!(
        s.border_top_color,
        Color::rgb(255, 0, 0),
        "currentcolor should resolve to element's color",
    );
}

#[test]
fn text_shadow_parsed() {
    let mut s = ComputedStyle::default();
    let value = CssValue::Multiple(vec![
        CssValue::Length(2.0, LengthUnit::Px),
        CssValue::Length(3.0, LengthUnit::Px),
        CssValue::Length(1.0, LengthUnit::Px),
        CssValue::Color(CssColor {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        }),
    ]);
    s.apply_declaration("text-shadow", &value, 16.0);
    let ts = s.text_shadow.expect("should parse text-shadow");
    assert_eq!(ts.offset_x, 2.0);
    assert_eq!(ts.offset_y, 3.0);
    assert_eq!(ts.blur, 1.0);
    assert_eq!(ts.color, Color::rgba(0, 0, 0, 255));
}

#[test]
fn text_shadow_none() {
    let mut s = ComputedStyle {
        text_shadow: Some(TextShadow {
            offset_x: 1.0,
            offset_y: 1.0,
            blur: 0.0,
            color: Color::rgb(0, 0, 0),
        }),
        ..Default::default()
    };
    let value = CssValue::Keyword("none".into());
    s.apply_declaration("text-shadow", &value, 16.0);
    assert!(s.text_shadow.is_none());
}

#[test]
fn multi_layer_mask_image_takes_first_layer() {
    // Same behaviour for mask-image: without the `Multiple` arm
    // the fallthrough left `mask_image = None`, silently
    // removing the mask on any page using the multi-layer form.
    let mut s = ComputedStyle::default();
    let value = CssValue::Multiple(vec![
        CssValue::Url("mask-a.png".into()),
        CssValue::Url("mask-b.png".into()),
    ]);
    s.apply_declaration("mask-image", &value, 16.0);
    assert_eq!(s.mask_image, BackgroundImage::Url("mask-a.png".into()));
}

#[test]
fn gradient_background_image_applied() {
    let mut s = ComputedStyle::default();
    let grad = LinearGradient {
        direction: GradientDirection::ToRight,
        stops: vec![
            GradientStop::new(Color::rgb(255, 0, 0), 0.0),
            GradientStop::new(Color::rgb(0, 0, 255), 1.0),
        ],
        repeating: false,
    };
    let value = CssValue::Gradient(grad.clone());
    s.apply_declaration("background-image", &value, 16.0);
    assert_eq!(s.background_image, BackgroundImage::Gradient(grad));
}

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// apply_declaration with unknown property is a no-op.
        #[test]
        fn apply_unknown_property_noop(
            prop_name in "[a-z\\-]{1,20}",
        ) {
            // Filter out known properties.
            if matches!(
                prop_name.as_str(),
                "display" | "color" | "margin" | "padding"
                | "width" | "height" | "font-size"
                | "background-color" | "background"
                | "border-width" | "border-style"
                | "border-color" | "overflow" | "position"
                | "float" | "clear" | "visibility"
                | "text-align" | "text-decoration"
                | "text-indent" | "text-transform"
                | "white-space" | "text-wrap" | "line-height"
                | "letter-spacing" | "word-spacing"
                | "font-weight" | "font-style" | "font-family"
                | "list-style-type" | "list-style-position"
                | "border-collapse" | "border-spacing"
                | "z-index" | "flex-direction" | "flex-wrap"
                | "justify-content" | "align-items" | "align-content"
                | "align-self" | "order"
                | "flex-grow" | "flex-shrink" | "flex-basis"
                | "gap" | "row-gap" | "column-gap"
                | "grid-template-columns" | "grid-template-rows"
                | "grid-column" | "grid-column-start" | "grid-column-end"
                | "grid-row" | "grid-row-start" | "grid-row-end"
                | "grid-gap" | "grid-row-gap" | "grid-column-gap"
                | "grid-auto-rows" | "grid-auto-columns"
                | "top" | "right" | "bottom" | "left"
                | "max-width" | "min-width"
                | "max-height" | "min-height"
                | "transform-origin" | "filter"
                | "counter-reset" | "counter-increment"
                | "will-change" | "tab-size" | "column-count" | "column-width"
                | "columns" | "grid-auto-flow" | "grid-template-areas"
                | "grid-area" | "table-layout"
            ) {
                return Ok(());
            }
            let mut s = ComputedStyle::default();
            let before_color = s.color;
            s.apply_declaration(
                &prop_name,
                &CssValue::Keyword("x".into()),
                16.0,
            );
            prop_assert_eq!(s.color, before_color);
        }
    }
}

// -- Transition parsing tests ----------------------------------------

#[test]
fn parse_transition_all_ease() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transition",
        &CssValue::String("all 0.3s ease".into()),
        16.0,
    );
    assert_eq!(s.transitions.len(), 1);
    let t = &s.transitions[0];
    assert_eq!(t.property, "all");
    assert!((t.duration_ms - 300.0).abs() < 0.1);
    assert_eq!(t.timing, TimingFunction::Ease);
    assert!((t.delay_ms).abs() < f32::EPSILON);
}

#[test]
fn parse_transition_ms_with_delay() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transition",
        &CssValue::String("color 200ms linear 50ms".into()),
        16.0,
    );
    assert_eq!(s.transitions.len(), 1);
    let t = &s.transitions[0];
    assert_eq!(t.property, "color");
    assert!((t.duration_ms - 200.0).abs() < 0.1);
    assert_eq!(t.timing, TimingFunction::Linear);
    assert!((t.delay_ms - 50.0).abs() < 0.1);
}

#[test]
fn parse_transition_ease_in_out() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transition",
        &CssValue::String("opacity 1s ease-in-out".into()),
        16.0,
    );
    assert_eq!(s.transitions.len(), 1);
    let t = &s.transitions[0];
    assert_eq!(t.property, "opacity");
    assert!((t.duration_ms - 1000.0).abs() < 0.1);
    assert_eq!(t.timing, TimingFunction::EaseInOut);
}

#[test]
fn parse_time_seconds() {
    assert!((parse_time("0.3s").unwrap() - 300.0).abs() < 0.1);
    assert!((parse_time("1s").unwrap() - 1000.0).abs() < 0.1);
}

#[test]
fn parse_time_milliseconds() {
    assert!((parse_time("200ms").unwrap() - 200.0).abs() < 0.1);
    assert!((parse_time("50ms").unwrap() - 50.0).abs() < 0.1);
}

// -- Extended property coverage tests --------------------------------

#[test]
fn parse_scroll_behavior_smooth() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("scroll-behavior", &CssValue::Keyword("smooth".into()), 16.0);
    assert_eq!(s.scroll_behavior, ScrollBehavior::Smooth);
}

#[test]
fn parse_clip_path_inset_four_values() {
    use super::super::types::{ClipLength, ClipPath};
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "clip-path",
        &CssValue::Keyword("inset(10px 20px 30px 40px)".into()),
        16.0,
    );
    match s.clip_path {
        Some(ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            ..
        }) => {
            assert_eq!(top, ClipLength::Px(10.0));
            assert_eq!(right, ClipLength::Px(20.0));
            assert_eq!(bottom, ClipLength::Px(30.0));
            assert_eq!(left, ClipLength::Px(40.0));
        },
        other => panic!("expected Inset, got {other:?}"),
    }
}

#[test]
fn parse_clip_path_inset_shorthand_one_value() {
    use super::super::types::{ClipLength, ClipPath};
    let mut s = ComputedStyle::default();
    s.apply_declaration("clip-path", &CssValue::Keyword("inset(5%)".into()), 16.0);
    match s.clip_path {
        Some(ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            ..
        }) => {
            assert_eq!(top, ClipLength::Frac(0.05));
            assert_eq!(right, ClipLength::Frac(0.05));
            assert_eq!(bottom, ClipLength::Frac(0.05));
            assert_eq!(left, ClipLength::Frac(0.05));
        },
        other => panic!("expected Inset, got {other:?}"),
    }
}

#[test]
fn parse_clip_path_circle_with_at() {
    use super::super::types::{ClipLength, ClipPath};
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "clip-path",
        &CssValue::Keyword("circle(50% at 25% 75%)".into()),
        16.0,
    );
    match s.clip_path {
        Some(ClipPath::Circle { cx, cy, r }) => {
            assert_eq!(
                r,
                super::super::types::ClipRadius::Length(ClipLength::Frac(0.5))
            );
            assert_eq!(cx, ClipLength::Frac(0.25));
            assert_eq!(cy, ClipLength::Frac(0.75));
        },
        other => panic!("expected Circle, got {other:?}"),
    }
}

#[test]
fn parse_clip_path_circle_single_coordinate_at() {
    use super::super::types::{ClipLength, ClipPath};
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "clip-path",
        &CssValue::Keyword("circle(50% at 25%)".into()),
        16.0,
    );
    match s.clip_path {
        Some(ClipPath::Circle { cx, cy, r }) => {
            assert_eq!(
                r,
                super::super::types::ClipRadius::Length(ClipLength::Frac(0.5))
            );
            assert_eq!(cx, ClipLength::Frac(0.25));
            assert_eq!(cy, ClipLength::Frac(0.5));
        },
        other => panic!("expected Circle, got {other:?}"),
    }
}

#[test]
fn parse_clip_path_ellipse_default_center() {
    use super::super::types::{ClipLength, ClipPath};
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "clip-path",
        &CssValue::Keyword("ellipse(40px 20px)".into()),
        16.0,
    );
    match s.clip_path {
        Some(ClipPath::Ellipse { cx, cy, rx, ry }) => {
            assert_eq!(
                rx,
                super::super::types::ClipRadius::Length(ClipLength::Px(40.0))
            );
            assert_eq!(
                ry,
                super::super::types::ClipRadius::Length(ClipLength::Px(20.0))
            );
            assert_eq!(cx, ClipLength::Frac(0.5));
            assert_eq!(cy, ClipLength::Frac(0.5));
        },
        other => panic!("expected Ellipse, got {other:?}"),
    }
}

#[test]
fn parse_clip_path_none_clears() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("clip-path", &CssValue::Keyword("inset(10px)".into()), 16.0);
    assert!(s.clip_path.is_some());
    s.apply_declaration("clip-path", &CssValue::Keyword("none".into()), 16.0);
    assert!(s.clip_path.is_none());
}

#[test]
fn parse_mix_blend_mode() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "mix-blend-mode",
        &CssValue::Keyword("multiply".into()),
        16.0,
    );
    assert_eq!(s.mix_blend_mode, BlendMode::Multiply);
}

#[test]
fn parse_background_clip_text() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("background-clip", &CssValue::Keyword("text".into()), 16.0);
    assert_eq!(s.background_clip, BackgroundBox::Text);
}

#[test]
fn parse_image_rendering_pixelated() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "image-rendering",
        &CssValue::Keyword("pixelated".into()),
        16.0,
    );
    assert_eq!(s.image_rendering, ImageRendering::Pixelated);
}

#[test]
fn parse_font_stretch_condensed() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-stretch", &CssValue::Keyword("condensed".into()), 16.0);
    assert_eq!(s.font_stretch, FontStretch::Condensed);
}

#[test]
fn parse_hyphens_auto() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("hyphens", &CssValue::Keyword("auto".into()), 16.0);
    assert_eq!(s.hyphens, Hyphens::Auto);
}

#[test]
fn parse_text_align_last() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("text-align-last", &CssValue::Keyword("center".into()), 16.0);
    assert_eq!(s.text_align_last, TextAlignLast::Center);
}

#[test]
fn parse_text_decoration_thickness_px() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "text-decoration-thickness",
        &CssValue::Length(2.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.text_decoration_thickness, Some(2.0));
}

#[test]
fn parse_text_decoration_thickness_auto() {
    let mut s = ComputedStyle {
        text_decoration_thickness: Some(3.0),
        ..Default::default()
    };
    s.apply_declaration(
        "text-decoration-thickness",
        &CssValue::Keyword("auto".into()),
        16.0,
    );
    assert_eq!(s.text_decoration_thickness, None);
}

#[test]
fn parse_perspective_length() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "perspective",
        &CssValue::Length(500.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.perspective, Some(500.0));
}

#[test]
fn parse_backface_visibility_hidden() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "backface-visibility",
        &CssValue::Keyword("hidden".into()),
        16.0,
    );
    assert_eq!(s.backface_visibility, BackfaceVisibility::Hidden);
}

#[test]
fn parse_transform_origin_three_value_includes_z() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transform-origin",
        &CssValue::String("25% 75% 40px".into()),
        16.0,
    );
    let origin = s.transform_origin.expect("transform-origin parsed");
    assert_eq!(origin.x_pct, Some(0.25));
    assert_eq!(origin.y_pct, Some(0.75));
    assert!((origin.z - 40.0).abs() < 1e-4);
}

#[test]
fn parse_perspective_origin_to_structured_value() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "perspective-origin",
        &CssValue::String("left center".into()),
        16.0,
    );
    let origin = s.perspective_origin.expect("perspective-origin parsed");
    assert_eq!(origin.x_pct, Some(0.0));
    assert_eq!(origin.y_pct, Some(0.5));
}

#[test]
fn parse_transform_3d_functions() {
    use super::super::types::TransformFunction;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transform",
        &CssValue::String(
            "translate3d(10px, 20px, 30px) rotateX(45deg) rotateY(60deg) scale3d(1, 2, 3) \
                 perspective(500px)"
                .into(),
        ),
        16.0,
    );
    assert_eq!(s.transforms.len(), 5);
    assert!(matches!(
        s.transforms[0],
        TransformFunction::Translate3d(10.0, 20.0, 30.0)
    ));
    assert!(matches!(s.transforms[1], TransformFunction::RotateX(d) if (d - 45.0).abs() < 1e-4));
    assert!(matches!(s.transforms[2], TransformFunction::RotateY(d) if (d - 60.0).abs() < 1e-4));
    assert!(matches!(
        s.transforms[3],
        TransformFunction::Scale3d(1.0, 2.0, 3.0)
    ));
    assert!(
        matches!(s.transforms[4], TransformFunction::Perspective(d) if (d - 500.0).abs() < 1e-4)
    );
}

#[test]
fn parse_transform_rotate3d_and_matrix3d() {
    use super::super::types::TransformFunction;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transform",
        &CssValue::String(
            "rotate3d(0, 1, 0, 90deg) matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 5,6,7,1)".into(),
        ),
        16.0,
    );
    assert_eq!(s.transforms.len(), 2);
    assert!(matches!(
        s.transforms[0],
        TransformFunction::Rotate3d(0.0, 1.0, 0.0, d) if (d - 90.0).abs() < 1e-4
    ));
    if let TransformFunction::Matrix3d(values) = &s.transforms[1] {
        assert_eq!(values[12], 5.0);
        assert_eq!(values[13], 6.0);
        assert_eq!(values[14], 7.0);
        assert_eq!(values[15], 1.0);
    } else {
        panic!("expected Matrix3d, got {:?}", s.transforms[1]);
    }
}

#[test]
fn parse_transform_style_preserve_3d() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "transform-style",
        &CssValue::Keyword("preserve-3d".into()),
        16.0,
    );
    assert_eq!(s.transform_style, TransformStyle::Preserve3d);
}

#[test]
fn parse_overscroll_behavior_shorthand_sets_both_axes() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "overscroll-behavior",
        &CssValue::Keyword("contain".into()),
        16.0,
    );
    assert_eq!(s.overscroll_behavior_x, OverscrollBehavior::Contain);
    assert_eq!(s.overscroll_behavior_y, OverscrollBehavior::Contain);
}

#[test]
fn parse_content_visibility_auto() {
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "content-visibility",
        &CssValue::Keyword("auto".into()),
        16.0,
    );
    assert_eq!(s.content_visibility, ContentVisibility::Auto);
}

#[test]
fn parse_justify_self_center() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("justify-self", &CssValue::Keyword("center".into()), 16.0);
    assert_eq!(s.justify_self, JustifySelf::Center);
}

// -- RTL-aware logical properties ----------------------------------

#[test]
fn margin_inline_start_resolves_to_left_in_ltr() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    // direction defaults to LTR
    s.apply_declaration(
        "margin-inline-start",
        &CssValue::Length(10.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.margin_left, 10.0, "inline-start → left in LTR");
    assert_eq!(s.margin_right, 0.0, "right should be untouched");
}

#[test]
fn text_align_start_end_follow_direction() {
    let kw = |k: &str| CssValue::Keyword(k.into());
    let mut ltr = ComputedStyle {
        text_align: TextAlign::Center,
        ..Default::default()
    };
    ltr.apply_declaration("text-align", &kw("start"), 16.0);
    assert_eq!(ltr.text_align, TextAlign::Left);
    ltr.apply_declaration("text-align", &kw("end"), 16.0);
    assert_eq!(ltr.text_align, TextAlign::Right);
    let mut rtl = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    rtl.apply_declaration("text-align", &kw("start"), 16.0);
    assert_eq!(rtl.text_align, TextAlign::Right);
    rtl.apply_declaration("text-align", &kw("end"), 16.0);
    assert_eq!(rtl.text_align, TextAlign::Left);
}

#[test]
fn margin_inline_start_resolves_to_right_in_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "margin-inline-start",
        &CssValue::Length(10.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.margin_right, 10.0, "inline-start → right in RTL");
    assert_eq!(s.margin_left, 0.0, "left should be untouched");
}

#[test]
fn margin_inline_end_resolves_to_right_in_ltr() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "margin-inline-end",
        &CssValue::Length(20.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.margin_right, 20.0, "inline-end → right in LTR");
}

#[test]
fn margin_inline_end_resolves_to_left_in_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "margin-inline-end",
        &CssValue::Length(20.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.margin_left, 20.0, "inline-end → left in RTL");
}

#[test]
fn padding_inline_start_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "padding-inline-start",
        &CssValue::Length(8.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(s.padding_right, 8.0, "inline-start → right in RTL");
    assert_eq!(s.padding_left, 0.0, "left should be untouched");
}

#[test]
fn border_inline_start_width_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "border-inline-start-width",
        &CssValue::Length(2.0, LengthUnit::Px),
        16.0,
    );
    assert_eq!(
        s.border_right_width, 2.0,
        "border-inline-start-width → right in RTL",
    );
    assert_eq!(s.border_left_width, 0.0);
}

#[test]
fn inset_inline_start_resolves_to_left_in_ltr() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    // direction defaults to LTR
    s.apply_declaration(
        "inset-inline-start",
        &CssValue::Length(12.0, LengthUnit::Px),
        16.0,
    );
    assert!(
        matches!(s.left, Dimension::Px(v) if (v - 12.0).abs() < f32::EPSILON),
        "inset-inline-start → left in LTR, got {:?}",
        s.left,
    );
    assert!(
        matches!(s.right, Dimension::Auto),
        "right should be untouched in LTR, got {:?}",
        s.right,
    );
}

#[test]
fn inset_inline_start_resolves_to_right_in_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "inset-inline-start",
        &CssValue::Length(12.0, LengthUnit::Px),
        16.0,
    );
    assert!(
        matches!(s.right, Dimension::Px(v) if (v - 12.0).abs() < f32::EPSILON),
        "inset-inline-start → right in RTL, got {:?}",
        s.right,
    );
    assert!(
        matches!(s.left, Dimension::Auto),
        "left should be untouched in RTL, got {:?}",
        s.left,
    );
}

#[test]
fn inset_inline_end_resolves_to_right_in_ltr() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle::default();
    s.apply_declaration(
        "inset-inline-end",
        &CssValue::Length(24.0, LengthUnit::Px),
        16.0,
    );
    assert!(
        matches!(s.right, Dimension::Px(v) if (v - 24.0).abs() < f32::EPSILON),
        "inset-inline-end → right in LTR, got {:?}",
        s.right,
    );
    assert!(
        matches!(s.left, Dimension::Auto),
        "left should be untouched in LTR, got {:?}",
        s.left,
    );
}

#[test]
fn inset_inline_end_resolves_to_left_in_rtl() {
    use crate::parser::LengthUnit;
    let mut s = ComputedStyle {
        direction: TextDirection::Rtl,
        ..Default::default()
    };
    s.apply_declaration(
        "inset-inline-end",
        &CssValue::Length(24.0, LengthUnit::Px),
        16.0,
    );
    assert!(
        matches!(s.left, Dimension::Px(v) if (v - 24.0).abs() < f32::EPSILON),
        "inset-inline-end → left in RTL, got {:?}",
        s.left,
    );
    assert!(
        matches!(s.right, Dimension::Auto),
        "right should be untouched in RTL, got {:?}",
        s.right,
    );
}

// -------------------------------------------------------------------
// Keyword tables, through the real parser
// -------------------------------------------------------------------

/// `css` parsed as a `style=""` attribute and applied to a default style.
fn styled(css: &str) -> ComputedStyle {
    let mut s = ComputedStyle::default();
    for d in crate::parser::parse_inline_style(css) {
        s.apply_declaration(&d.property, &d.value, 16.0);
    }
    s
}

/// Each `"value" => Expected` of `property` lands in `field`, and an
/// unknown keyword after it is ignored (the earlier value is kept), as an
/// invalid declaration must be.
macro_rules! keyword_table {
    ($property:literal, |$s:ident| $get:expr, $($kw:literal => $want:expr),+ $(,)?) => {
        $(
            let css = concat!($property, ": ", $kw);
            let $s = styled(css);
            assert_eq!($get, $want, "{css}");
            let css = concat!($property, ": ", $kw, "; ", $property, ": no-such-keyword");
            let $s = styled(css);
            assert_eq!($get, $want, "{css}");
        )+
    };
}

/// Every keyword the per-property dispatch maps, parsed from CSS text.
/// Most of these arms were reached by no test (the flex / text layout
/// tests set the computed fields directly), so a typo in a keyword string
/// would have gone unnoticed.
#[test]
fn keyword_properties_map_every_keyword() {
    use super::super::types::{
        AlignContent, AlignItems, AlignSelf, BackgroundRepeat, BackgroundSize, BorderCollapse,
        BoxSizing, Clear, Cursor, FlexDirection, FlexWrap, Float, JustifyContent,
        ListStylePosition, ObjectFit, Overflow, PointerEvents, Position, TextDecorationStyle,
        TextTransform, TextWrap, UserSelect, VerticalAlign, Visibility, WhiteSpace,
    };
    keyword_table!("visibility", |s| s.visibility,
        "hidden" => Visibility::Hidden, "visible" => Visibility::Visible);
    keyword_table!("text-transform", |s| s.text_transform,
        "uppercase" => TextTransform::Uppercase, "lowercase" => TextTransform::Lowercase,
        "capitalize" => TextTransform::Capitalize, "none" => TextTransform::None);
    keyword_table!("white-space", |s| s.white_space,
        "nowrap" => WhiteSpace::NoWrap, "pre" => WhiteSpace::Pre,
        "pre-wrap" => WhiteSpace::PreWrap, "pre-line" => WhiteSpace::PreLine);
    keyword_table!("text-wrap", |s| s.text_wrap,
        "nowrap" => TextWrap::Nowrap, "balance" => TextWrap::Balance,
        "pretty" => TextWrap::Pretty, "stable" => TextWrap::Stable);
    keyword_table!("text-decoration-style", |s| s.text_decoration.style,
        "dashed" => TextDecorationStyle::Dashed, "dotted" => TextDecorationStyle::Dotted,
        "double" => TextDecorationStyle::Double, "wavy" => TextDecorationStyle::Wavy);
    keyword_table!("list-style-position", |s| s.list_style_position,
        "inside" => ListStylePosition::Inside, "outside" => ListStylePosition::Outside);
    keyword_table!("border-collapse", |s| s.border_collapse,
        "collapse" => BorderCollapse::Collapse, "separate" => BorderCollapse::Separate);
    keyword_table!("float", |s| s.float, "left" => Float::Left, "right" => Float::Right);
    keyword_table!("clear", |s| s.clear,
        "left" => Clear::Left, "right" => Clear::Right, "both" => Clear::Both);
    keyword_table!("overflow-x", |s| s.overflow_x,
        "hidden" => Overflow::Hidden, "scroll" => Overflow::Scroll, "auto" => Overflow::Auto);
    keyword_table!("overflow-y", |s| s.overflow_y,
        "hidden" => Overflow::Hidden, "scroll" => Overflow::Scroll, "auto" => Overflow::Auto);
    keyword_table!("object-fit", |s| s.object_fit,
        "contain" => ObjectFit::Contain, "cover" => ObjectFit::Cover,
        "none" => ObjectFit::None, "scale-down" => ObjectFit::ScaleDown);
    keyword_table!("position", |s| s.position,
        "relative" => Position::Relative, "absolute" => Position::Absolute,
        "fixed" => Position::Fixed, "sticky" => Position::Sticky);
    keyword_table!("flex-direction", |s| s.flex_direction,
        "row-reverse" => FlexDirection::RowReverse, "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse);
    keyword_table!("flex-wrap", |s| s.flex_wrap,
        "wrap" => FlexWrap::Wrap, "wrap-reverse" => FlexWrap::WrapReverse);
    keyword_table!("justify-content", |s| s.justify_content,
        "flex-end" => JustifyContent::FlexEnd, "end" => JustifyContent::FlexEnd,
        "center" => JustifyContent::Center, "space-between" => JustifyContent::SpaceBetween,
        "space-around" => JustifyContent::SpaceAround,
        "space-evenly" => JustifyContent::SpaceEvenly);
    keyword_table!("align-items", |s| s.align_items,
        "flex-start" => AlignItems::FlexStart, "flex-end" => AlignItems::FlexEnd,
        "center" => AlignItems::Center, "baseline" => AlignItems::Baseline);
    keyword_table!("align-content", |s| s.align_content,
        "center" => AlignContent::Center, "space-between" => AlignContent::SpaceBetween,
        "space-around" => AlignContent::SpaceAround,
        "space-evenly" => AlignContent::SpaceEvenly, "flex-end" => AlignContent::FlexEnd);
    keyword_table!("align-self", |s| s.align_self,
        "center" => AlignSelf::Center, "flex-end" => AlignSelf::FlexEnd,
        "stretch" => AlignSelf::Stretch, "baseline" => AlignSelf::Baseline);
    keyword_table!("box-sizing", |s| s.box_sizing,
        "border-box" => BoxSizing::BorderBox, "content-box" => BoxSizing::ContentBox);
    keyword_table!("vertical-align", |s| s.vertical_align,
        "top" => VerticalAlign::Top, "middle" => VerticalAlign::Middle,
        "bottom" => VerticalAlign::Bottom, "text-top" => VerticalAlign::TextTop,
        "text-bottom" => VerticalAlign::TextBottom, "sub" => VerticalAlign::Sub,
        "super" => VerticalAlign::Super);
    keyword_table!("background-repeat", |s| s.background_repeat,
        "no-repeat" => BackgroundRepeat::NoRepeat, "repeat-x" => BackgroundRepeat::RepeatX,
        "repeat-y" => BackgroundRepeat::RepeatY);
    keyword_table!("background-size", |s| s.background_size,
        "cover" => BackgroundSize::Cover, "contain" => BackgroundSize::Contain);
    keyword_table!("cursor", |s| s.cursor,
        "pointer" => Cursor::Pointer, "text" => Cursor::Text, "move" => Cursor::Move,
        "not-allowed" => Cursor::NotAllowed, "grab" => Cursor::Grab,
        "col-resize" => Cursor::ColResize, "nwse-resize" => Cursor::NwseResize,
        "zoom-out" => Cursor::ZoomOut, "none" => Cursor::None);
    keyword_table!("pointer-events", |s| s.pointer_events, "none" => PointerEvents::None);
    keyword_table!("user-select", |s| s.user_select,
        "none" => UserSelect::None, "text" => UserSelect::Text, "all" => UserSelect::All);
    keyword_table!("-webkit-user-select", |s| s.user_select, "none" => UserSelect::None);
}

/// `overflow: auto` sets both axes; one axis promotes the more restrictive
/// value to `overflow`, which scroll-container detection reads.
#[test]
fn overflow_shorthand_and_axis_promotion() {
    use super::super::types::Overflow;
    let s = styled("overflow: auto");
    assert_eq!(
        (s.overflow, s.overflow_x, s.overflow_y),
        (Overflow::Auto, Overflow::Auto, Overflow::Auto)
    );
    let s = styled("overflow-y: scroll");
    assert_eq!(s.overflow_x, Overflow::Visible);
    assert_ne!(s.overflow, Overflow::Visible, "promoted: {:?}", s.overflow);
}

/// Lengths and numbers of the flex / box properties, and their keyword
/// resets.
#[test]
fn length_and_number_properties_from_css() {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
    let s = styled("letter-spacing: 2px; word-spacing: 0.5em; text-indent: 3px");
    assert!(near(s.letter_spacing, 2.0) && near(s.word_spacing, 8.0));
    assert!(near(s.text_indent, 3.0));
    let s = styled("letter-spacing: 2px; letter-spacing: normal; word-spacing: normal");
    assert!(near(s.letter_spacing, 0.0) && near(s.word_spacing, 0.0));

    let s = styled("gap: 10px; column-gap: 4px; row-gap: 6px");
    assert!(near(s.gap, 10.0) && near(s.column_gap, 4.0) && near(s.row_gap, 6.0));
    let s = styled("order: -2; flex-grow: 3; flex-shrink: 0");
    assert_eq!(s.order, -2);
    assert!(near(s.flex_grow, 3.0) && near(s.flex_shrink, 0.0));

    let s = styled(
        "border-top-left-radius: 1px; border-top-right-radius: 2px; \
         border-bottom-right-radius: 3px; border-bottom-left-radius: 4px",
    );
    let r = s.border_radius;
    assert!(near(r.top_left, 1.0) && near(r.top_right, 2.0));
    assert!(near(r.bottom_right, 3.0) && near(r.bottom_left, 4.0));

    // Opacity clamps; z-index auto / number.
    assert!(near(styled("opacity: 1.5").opacity, 1.0));
    assert!(near(styled("opacity: -1").opacity, 0.0));
    let s = styled("z-index: 7");
    assert_eq!((s.z_index, s.z_index_auto), (7, false));
    let s = styled("z-index: 7; z-index: auto");
    assert_eq!((s.z_index, s.z_index_auto), (0, true));

    // aspect-ratio: number, ratio, auto; non-positive ratios are ignored.
    assert_eq!(styled("aspect-ratio: 2").aspect_ratio, Some(2.0));
    assert_eq!(styled("aspect-ratio: 16 / 8").aspect_ratio, Some(2.0));
    assert_eq!(
        styled("aspect-ratio: 2; aspect-ratio: auto").aspect_ratio,
        None
    );
    assert_eq!(styled("aspect-ratio: 0").aspect_ratio, None);
    assert_eq!(styled("aspect-ratio: 0 / 1").aspect_ratio, None);
}

/// `place-items` / `place-content` set both axes from one keyword;
/// `place-items` takes a second one for `justify-items` and leaves
/// `justify-content` (which moved flex items) alone.
#[test]
fn place_shorthands_set_both_axes() {
    use super::super::types::{AlignContent, AlignItems, JustifyContent};
    let s = styled("place-items: center");
    assert_eq!(s.align_items, AlignItems::Center);
    assert_eq!(s.justify_items, JustifySelf::Center);
    assert_eq!(s.justify_content, JustifyContent::FlexStart);
    let s = styled("place-items: end start");
    assert_eq!(s.align_items, AlignItems::FlexEnd);
    assert_eq!(s.justify_items, JustifySelf::Start);
    let s = styled("place-content: space-between");
    assert_eq!(s.align_content, AlignContent::SpaceBetween);
    assert_eq!(s.justify_content, JustifyContent::SpaceBetween);
    let s = styled("justify-content: flex-end; place-items: stretch");
    assert_eq!(s.align_items, AlignItems::Stretch);
    assert_eq!(s.justify_content, JustifyContent::FlexEnd);
}

/// Multi-keyword `text-decoration`: lines accumulate, `none` clears them
/// and stops, the style and a color are picked up from the same list.
#[test]
fn text_decoration_shorthand_lists() {
    use super::super::types::{TextDecorationLine, TextDecorationStyle};
    let s = styled("text-decoration: underline overline dashed red");
    let d = s.text_decoration;
    assert!(d.line.has_underline() && d.line.has_overline());
    assert!(!d.line.has_line_through());
    assert_eq!(d.style, TextDecorationStyle::Dashed);
    assert_eq!(d.color, Some(Color::rgb(255, 0, 0)));
    let s = styled("text-decoration-line: underline line-through");
    assert!(s.text_decoration.line.has_line_through());
    let s = styled("text-decoration: underline; text-decoration-line: none overline");
    assert_eq!(s.text_decoration.line, TextDecorationLine::NONE);
}

// -------------------------------------------------------------------
// Structured fuzzing: real property names, hostile value token soup
// -------------------------------------------------------------------

mod fuzz {
    use proptest::prelude::*;

    use super::styled;

    /// Properties whose values go through a dedicated parser (transforms,
    /// filters, grid, timing functions, shapes, fonts, ...).
    const PROPERTIES: &[&str] = &[
        "transform",
        "transform-origin",
        "perspective-origin",
        "filter",
        "backdrop-filter",
        "clip-path",
        "transition",
        "transition-timing-function",
        "animation",
        "animation-timing-function",
        "animation-iteration-count",
        "animation-direction",
        "grid-template-columns",
        "grid-template-rows",
        "grid-template-areas",
        "grid-area",
        "grid-column",
        "grid-row",
        "grid-auto-rows",
        "grid-auto-flow",
        "background-position",
        "background-size",
        "background-image",
        "object-position",
        "font",
        "font-family",
        "font-size",
        "font-weight",
        "line-height",
        "counter-reset",
        "counter-increment",
        "content",
        "box-shadow",
        "text-shadow",
        "aspect-ratio",
        "will-change",
        "container",
        "width",
        "max-width",
        "height",
        "margin",
        "padding",
        "inset",
        "flex",
        "flex-basis",
        "z-index",
        "opacity",
        "vertical-align",
        "mix-blend-mode",
        "overscroll-behavior",
        "justify-self",
        "column-count",
        "tab-size",
        "text-decoration",
        "border-radius",
        "letter-spacing",
        "--custom",
    ];

    const TOKENS: &[&str] = &[
        "0",
        "-1",
        "1e9",
        "-2147483648",
        "4294967296",
        "3.5px",
        "50%",
        "-50%",
        "2em",
        "1rem",
        "1fr",
        "10vw",
        "auto",
        "none",
        "initial",
        "inherit",
        "unset",
        "calc(1px + 2%)",
        "calc(1px / 0)",
        "translate(10px, 5%)",
        "rotate(45deg)",
        "rotate(1e30turn)",
        "matrix(1,0,0,1,0,0)",
        "matrix3d(1)",
        "scale(0)",
        "skew(90deg)",
        "perspective(0)",
        "translate3d(1px,2px,3px)",
        "blur(-5px)",
        "drop-shadow(1px 1px red)",
        "url(x.png)",
        "linear-gradient(red, blue)",
        "radial-gradient(circle, red 0, blue)",
        "repeat(3, 1fr)",
        "repeat(100000, 1px)",
        "repeat(auto-fill, minmax(10px, 1fr))",
        "minmax(0, 1fr)",
        "\"a b\" \"c d\"",
        "\"a\"",
        "/",
        ",",
        "steps(0)",
        "steps(-3, end)",
        "cubic-bezier(2, -1, 0, 9)",
        "infinite",
        "-1s",
        "1e400s",
        "var(--x)",
        "var(--x, 1px)",
        "inset(5% round 1px)",
        "circle(50% at 0 0)",
        "ellipse()",
        "polygon(0 0, 1px 1px)",
        "rgb(1 2 3 / 50%)",
        "#fff",
        "#12345",
        "NaN",
        "1e400px",
        "-1e400px",
        "span 3",
        "span -1",
        "1 / -1",
        "bold",
        "900",
        "1000000",
        "italic",
        "serif",
        "red",
        "!important",
    ];

    fn value() -> impl Strategy<Value = String> {
        prop::collection::vec(prop::sample::select(TOKENS), 0..6).prop_map(|t| t.join(" "))
    }

    /// Every token as the whole value of every property, deterministically
    /// (the random soup below reaches only some pairs per run).
    #[test]
    fn every_token_on_every_property() {
        for prop in PROPERTIES {
            for tok in TOKENS {
                let s = styled(&format!("{prop}: {tok}"));
                assert!(
                    s.font_size.is_finite() && s.font_size >= 0.0,
                    "{prop}: {tok} -> font-size {}",
                    s.font_size
                );
                assert!(
                    s.line_height.is_finite(),
                    "{prop}: {tok} -> {}",
                    s.line_height
                );
                assert!(s.letter_spacing.is_finite(), "{prop}: {tok}");
                assert!((0.0..=1.0).contains(&s.opacity), "{prop}: {tok}");
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// No property / value combination panics, and the numeric
        /// results layout reads stay finite and in range.
        #[test]
        fn hostile_values_apply_without_panicking(
            prop in prop::sample::select(PROPERTIES),
            v in value(),
        ) {
            let s = styled(&format!("{prop}: {v}"));
            prop_assert!(s.font_size.is_finite() && s.font_size >= 0.0, "font-size {}", s.font_size);
            prop_assert!(s.line_height.is_finite(), "line-height {}", s.line_height);
            prop_assert!((0.0..=1.0).contains(&s.opacity), "opacity {}", s.opacity);
            prop_assert!(s.letter_spacing.is_finite(), "letter-spacing {}", s.letter_spacing);
        }
    }
}

#[test]
fn parse_transform_lengths_and_percentages() {
    use super::super::types::TransformFunction as T;
    let mut s = ComputedStyle::default();
    let mut parse = |text: &str| {
        s.apply_declaration("transform", &CssValue::Keyword(text.into()), 10.0);
        s.transforms.clone()
    };
    assert_eq!(
        parse("translate(-50%, 2em) translateY(calc(100% - 5px))"),
        [
            T::Translate(0.0, 20.0),
            T::TranslatePercent(-0.5, 0.0),
            T::Translate(0.0, -5.0),
            T::TranslatePercent(0.0, 1.0),
        ]
    );
    assert_eq!(parse("translateX(3px)"), [T::Translate(3.0, 0.0)]);
    assert_eq!(parse("translate3d(1px,2px,0)"), [T::Translate(1.0, 2.0)]);
    assert_eq!(parse("none"), []);
}

#[test]
fn parse_origin_forms() {
    let origin = |css: &str| {
        let rule = crate::parser::Stylesheet::parse(&format!("a{{transform-origin:{css}}}"));
        let mut s = ComputedStyle::default();
        s.apply_declaration(
            "transform-origin",
            &rule.rules[0].declarations[0].value,
            10.0,
        );
        let o = s.transform_origin.expect("parsed");
        ((o.x, o.x_pct), (o.y, o.y_pct), o.z)
    };
    let pct = |p: f32| (0.0, Some(p));
    assert_eq!(origin("top left"), (pct(0.0), pct(0.0), 0.0));
    assert_eq!(origin("left bottom"), (pct(0.0), pct(1.0), 0.0));
    assert_eq!(origin("bottom"), (pct(0.5), pct(1.0), 0.0));
    assert_eq!(origin("right"), (pct(1.0), pct(0.5), 0.0));
    assert_eq!(origin("0 0"), ((0.0, None), (0.0, None), 0.0));
    assert_eq!(origin("2em 25% 7px"), ((20.0, None), pct(0.25), 7.0));
}

#[test]
fn background_lists_have_a_value_for_every_layer() {
    use super::super::types::{BackgroundImage, BackgroundRepeat, BackgroundSize};
    let s = styled(
        "background-image: url(a), linear-gradient(red, blue), url(c); \
         background-size: 10px, cover; background-repeat: no-repeat",
    );
    let layers: Vec<_> = s.background_layers().collect();
    assert_eq!(layers.len(), 3);
    assert_eq!(layers[0].image, &BackgroundImage::Url("a".into()));
    assert!(layers[1].image.is_gradient());
    assert_eq!(layers[2].image, &BackgroundImage::Url("c".into()));
    // Lists that are too short start again.
    let ten = BackgroundSize::Explicit(Some(10.0), None);
    assert_eq!(
        layers.iter().map(|l| l.size).collect::<Vec<_>>(),
        [ten, BackgroundSize::Cover, ten]
    );
    assert!(
        layers
            .iter()
            .all(|l| l.repeat == BackgroundRepeat::NoRepeat)
    );

    // One more value than images: not used. An invalid one: no effect.
    let s = styled("background-image: url(a); background-image: url(b), nonsense");
    let layers: Vec<_> = s.background_layers().map(|l| l.image.clone()).collect();
    assert_eq!(layers, [BackgroundImage::Url("a".into())]);
}

#[test]
fn the_background_shorthand_resets_all_layers() {
    let s = styled("background: url(a), url(b); background: url(c)");
    assert_eq!(s.background_layers().len(), 1);
    assert_eq!(s.more_backgrounds, None);
}

#[test]
fn gradient_lengths_are_computed_for_the_element() {
    use super::super::types::{BackgroundImage, GradientLength, RadialSize};
    let s = styled(
        "background-image: \
         radial-gradient(2em 50% at left 1em top 25%, red 1em, blue calc(50% + 2em))",
    );
    // (`styled` applies one declaration at a time, as if to a child of an
    // element with 16px text.)
    let em = 16.0;
    let BackgroundImage::RadialGradient(g) = &s.background_image else {
        panic!("{:?}", s.background_image);
    };
    let px = |px| GradientLength {
        px,
        ..Default::default()
    };
    assert_eq!(
        g.size,
        RadialSize::Explicit(px(2.0 * em), GradientLength::fraction(0.5))
    );
    assert_eq!(g.center, (px(em), GradientLength::fraction(0.25)));
    assert_eq!((g.stops[0].position, g.stops[0].px), (0.0, em));
    assert_eq!((g.stops[1].position, g.stops[1].px), (0.5, 2.0 * em));
}

#[test]
fn clip_path_polygon_and_radii() {
    use super::super::types::{ClipLength, ClipPath, ClipRadius};
    let s = styled("clip-path: polygon(evenodd, 50% 0, 100% 100%, calc(0% + 5px) 100%)");
    let Some(ClipPath::Polygon { points, even_odd }) = &s.clip_path else {
        panic!("{:?}", s.clip_path);
    };
    assert!(even_odd);
    assert_eq!(points[0], (ClipLength::Frac(0.5), ClipLength::Px(0.0)));
    assert_eq!(points[2], (ClipLength::Px(5.0), ClipLength::Frac(1.0)));

    let s = styled("clip-path: circle(farthest-side at right 10px bottom)");
    let Some(ClipPath::Circle { cx, cy, r }) = s.clip_path else {
        panic!();
    };
    assert_eq!(r, ClipRadius::FarthestSide);
    assert_eq!((cx.resolve(100.0), cy.resolve(100.0)), (90.0, 100.0));

    let s = styled("clip-path: inset(1px round 10% 4px)");
    let Some(ClipPath::Inset { radius, .. }) = s.clip_path else {
        panic!();
    };
    let corners = radius.corners(100.0, 50.0);
    assert_eq!(corners, [(10.0, 5.0), (4.0, 4.0), (10.0, 5.0), (4.0, 4.0)]);

    // An odd number of coordinates is invalid.
    assert!(styled("clip-path: polygon(0 0, 1px)").clip_path.is_none());
}

/// CSS Backgrounds 3, 4.5: corners that would overlap shrink together.
#[test]
fn radii_that_overlap_shrink_by_one_factor() {
    let r = styled("border-radius: 100px 0 0 100px").border_radius;
    let corners = r.corners(200.0, 100.0);
    assert_eq!(
        corners,
        [(50.0, 50.0), (0.0, 0.0), (0.0, 0.0), (50.0, 50.0)]
    );
    let r = styled("border-radius: 50%").border_radius;
    assert_eq!(r.corners(200.0, 100.0), [(100.0, 50.0); 4]);
}

#[test]
fn box_shadows() {
    let shadows = |css: &str| {
        let sheet = crate::parser::Stylesheet::parse(&format!("a {{ box-shadow: {css} }}"));
        let mut s = ComputedStyle {
            color: Color::rgb(1, 2, 3),
            ..Default::default()
        };
        for d in &sheet.rules[0].declarations {
            s.apply_declaration(&d.property, &d.value, 10.0);
        }
        s.box_shadow
    };
    let card = shadows("0 1px 3px rgba(0,0,0,.2), inset 0 0 0 1px #f00");
    assert_eq!(card.len(), 2);
    assert_eq!(
        (card[0].offset_y, card[0].blur, card[0].spread),
        (1.0, 3.0, 0.0)
    );
    assert_eq!(
        (card[0].color, card[0].inset),
        (Color::rgba(0, 0, 0, 51), false)
    );
    assert_eq!(
        (card[1].spread, card[1].color),
        (1.0, Color::rgb(255, 0, 0))
    );
    assert!(card[1].inset);

    let own = shadows("1em -2px");
    assert_eq!((own[0].offset_x, own[0].offset_y), (10.0, -2.0));
    assert_eq!(own[0].color, Color::rgb(1, 2, 3));
    assert_eq!(shadows("red 1px 2px 3px 4px inset")[0].spread, 4.0);
    for bad in [
        "1px",
        "1px 1px -1px",
        "1px 1px red blue",
        "1px red 1px",
        "1px 1px, foo",
    ] {
        assert!(shadows(bad).is_empty(), "{bad}");
    }
}

#[test]
fn huge_font_sizes_are_cut_down() {
    let mut s = ComputedStyle::default();
    s.apply_declaration("font-size", &CssValue::Length(1e9, LengthUnit::Px), 16.0);
    assert_eq!(s.font_size, 2000.0);
}
