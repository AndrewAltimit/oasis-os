//! CSS shorthand expansion and gradient parsing.
//!
//! Extracts shorthand CSS properties (margin, padding, border, background,
//! list-style, flex, font) into their longhand equivalents, and parses
//! `linear-gradient(...)` function values.

mod background;
mod border;
mod box_model;
mod flex;
mod font;
mod gradient;
mod list;

use background::expand_background;
pub(crate) use background::parse_background;
#[cfg(test)]
use border::is_border_style;
use border::{expand_border, expand_border_side};
use box_model::expand_four_sides;
use flex::expand_flex;
use font::expand_font;
pub(crate) use gradient::parse_gradient;
#[cfg(test)]
use gradient::parse_linear_gradient;
use list::expand_list_style;

use super::parser::{CssValue, Declaration, PropertyId};

pub(crate) fn expand_shorthands(decls: Vec<Declaration>) -> Vec<Declaration> {
    let mut out = Vec::new();
    for decl in decls {
        // Values containing `var()` can't be split into longhands until
        // the variables are substituted; the cascade re-runs this
        // expansion on the substituted value.
        if matches!(decl.value, CssValue::Unresolved(_)) {
            out.push(decl);
            continue;
        }
        // Expand CSS logical property shorthands and rewrite
        // direction-independent logical properties (block-axis, size)
        // to physical equivalents. Inline-axis logical longhands are
        // passed through for direction-aware resolution at cascade
        // time in `ComputedStyle::apply_declaration`.
        for decl in rewrite_logical_property(decl) {
            // `border: inherit` etc.: a CSS-wide keyword applies to every
            // longhand (the per-shorthand parsers would misread it).
            if let CssValue::Keyword(kw) = &decl.value
                && is_css_wide_keyword(kw)
                && let Some(longhands) = css_wide_longhands(&decl.property)
            {
                for longhand in longhands {
                    out.push(Declaration {
                        property: (*longhand).into(),
                        value: decl.value.clone(),
                        important: decl.important,
                        property_id: PropertyId::from_name(longhand),
                    });
                }
                continue;
            }
            if let Some(sides) = expand_four_sides(&decl.property, &decl.value, decl.important) {
                out.extend(sides);
                continue;
            }
            match decl.property.as_str() {
                "border" => {
                    out.extend(expand_border(&decl.value, decl.important));
                },
                "border-top" | "border-right" | "border-bottom" | "border-left" => {
                    out.extend(expand_border_side(
                        &decl.property,
                        &decl.value,
                        decl.important,
                    ));
                },
                "background" => {
                    out.extend(expand_background(decl.value, decl.important));
                },
                "list-style" => {
                    out.extend(expand_list_style(&decl.value, decl.important));
                },
                "flex" => {
                    out.extend(expand_flex(&decl.value, decl.important));
                },
                "flex-flow" => {
                    out.extend(flex::expand_flex_flow(&decl.value, decl.important));
                },
                "font" => {
                    out.extend(expand_font(&decl.value, decl.important));
                },
                "overflow" => {
                    // `overflow` shorthand sets both overflow-x and overflow-y.
                    // We only support a single overflow property, so just pass through.
                    out.push(decl);
                },
                "grid-template" => {
                    out.extend(expand_grid_template(&decl.value, decl.important));
                },
                _ => out.push(decl),
            }
        }
    }
    out
}

/// `inherit`, `initial`, `unset`, `revert`, `revert-layer`.
fn is_css_wide_keyword(kw: &str) -> bool {
    ["inherit", "initial", "unset", "revert", "revert-layer"]
        .iter()
        .any(|k| kw.eq_ignore_ascii_case(k))
}

/// The longhands `all` resets (CSS Cascade 4 §3.2): every property the
/// computed style models through the CSS-wide keywords, except
/// `direction` (which `all` excludes) and custom properties.
const ALL_LONGHANDS: &[&str] = &[
    // Inherited.
    "color",
    "font-style",
    "font-variant",
    "font-weight",
    "font-stretch",
    "font-size",
    "line-height",
    "font-family",
    "font-kerning",
    "font-feature-settings",
    "text-align",
    "text-align-last",
    "text-justify",
    "text-decoration",
    "text-indent",
    "text-transform",
    "text-shadow",
    "text-underline-position",
    "text-rendering",
    "letter-spacing",
    "word-spacing",
    "white-space",
    "text-wrap",
    "hyphens",
    "visibility",
    "list-style-type",
    "list-style-position",
    "border-collapse",
    "border-spacing",
    "cursor",
    "pointer-events",
    "user-select",
    "image-rendering",
    // Not inherited.
    "display",
    "position",
    "top",
    "right",
    "bottom",
    "left",
    "z-index",
    "float",
    "clear",
    "width",
    "height",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "background-color",
    "background-image",
    "background-position",
    "background-size",
    "background-repeat",
    "background-clip",
    "background-origin",
    "overflow",
    "opacity",
    "box-shadow",
    "box-sizing",
    "vertical-align",
    "outline-width",
    "outline-style",
    "outline-color",
    "outline-offset",
    "text-overflow",
    "object-fit",
    "object-position",
    "aspect-ratio",
    "flex-direction",
    "flex-wrap",
    "justify-content",
    "align-items",
    "align-content",
    "align-self",
    "order",
    "flex-grow",
    "flex-shrink",
    "flex-basis",
    "column-gap",
    "row-gap",
    "transform",
    "transform-origin",
    "filter",
    "table-layout",
];

/// The longhands a CSS-wide keyword on shorthand `property` expands to,
/// for the shorthands whose value parsers cannot carry the keyword
/// through themselves (`margin` / `padding` / `flex` / `border-width`
/// and friends already copy it to each longhand).
fn css_wide_longhands(property: &str) -> Option<&'static [&'static str]> {
    macro_rules! side_props {
        ($($side:literal),*) => {
            &[$(
                concat!("border-", $side, "-width"),
                concat!("border-", $side, "-style"),
                concat!("border-", $side, "-color"),
            )*]
        };
    }
    Some(match property {
        "border" => side_props!("top", "right", "bottom", "left"),
        "border-top" => side_props!("top"),
        "border-right" => side_props!("right"),
        "border-bottom" => side_props!("bottom"),
        "border-left" => side_props!("left"),
        "background" => &[
            "background-color",
            "background-image",
            "background-position",
            "background-size",
            "background-repeat",
            "background-clip",
            "background-origin",
        ],
        "list-style" => &["list-style-type", "list-style-position"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "font" => &[
            "font-style",
            "font-variant",
            "font-weight",
            "font-stretch",
            "font-size",
            "line-height",
            "font-family",
        ],
        "outline" => &["outline-width", "outline-style", "outline-color"],
        // `all: unset` (the usual button / link reset) and friends.
        "all" => ALL_LONGHANDS,
        "border-radius" => &[
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
        ],
        _ => return None,
    })
}

/// Expand CSS logical shorthands and rewrite direction-independent
/// logical properties to their physical equivalents.
///
/// **Inline-axis** logical longhands (`margin-inline-start`,
/// `padding-inline-end`, `border-inline-*`, `inset-inline-*`) are
/// passed through unchanged — they are resolved to physical properties
/// at cascade time by `ComputedStyle::apply_declaration`, which knows
/// the element's computed `direction` and can swap left/right for RTL.
///
/// **Block-axis** properties and **logical size** properties are
/// rewritten here because they don't depend on `direction` (we don't
/// support vertical writing modes).
///
/// **Two-side shorthands** (`margin-inline`, `padding-block`, etc.)
/// are expanded into their longhand forms: inline-axis shorthands
/// expand to `*-inline-start` / `*-inline-end` (resolved at cascade
/// time), block-axis shorthands expand directly to physical names.
fn rewrite_logical_property(decl: Declaration) -> Vec<Declaration> {
    let prop = decl.property.as_str();

    // Fast path: bail out immediately for properties that don't contain
    // "-inline" / "-block" / "inset-" — saves string churn in the common
    // case.
    if !prop.contains("inline") && !prop.contains("block") && !prop.starts_with("inset") {
        return vec![decl];
    }

    // Two-side logical shorthands. Inline-axis shorthands expand to
    // logical longhand names (*-start/*-end) for direction-aware
    // resolution at cascade time. Block-axis shorthands expand
    // directly to physical names (top/bottom).
    const INLINE_SHORTHAND_MAP: &[(&str, &str, &str)] = &[
        ("margin-inline", "margin-inline-start", "margin-inline-end"),
        (
            "padding-inline",
            "padding-inline-start",
            "padding-inline-end",
        ),
        ("inset-inline", "inset-inline-start", "inset-inline-end"),
    ];
    const BLOCK_SHORTHAND_MAP: &[(&str, &str, &str)] = &[
        ("margin-block", "margin-top", "margin-bottom"),
        ("padding-block", "padding-top", "padding-bottom"),
        ("inset-block", "top", "bottom"),
    ];
    for maps in [INLINE_SHORTHAND_MAP, BLOCK_SHORTHAND_MAP] {
        for (shorthand, start_side, end_side) in maps {
            if prop == *shorthand {
                let vals = match &decl.value {
                    CssValue::Multiple(vs) if vs.len() >= 2 => (vs[0].clone(), vs[1].clone()),
                    other => (other.clone(), other.clone()),
                };
                return vec![
                    Declaration::new(start_side.to_string(), vals.0, decl.important),
                    Declaration::new(end_side.to_string(), vals.1, decl.important),
                ];
            }
        }
    }

    // Inline-axis longhands are passed through unchanged — they will
    // be resolved to physical properties at cascade time based on the
    // element's computed `direction`.
    const INLINE_LONGHANDS: &[&str] = &[
        "margin-inline-start",
        "margin-inline-end",
        "padding-inline-start",
        "padding-inline-end",
        "inset-inline-start",
        "inset-inline-end",
        "border-inline-start-width",
        "border-inline-end-width",
        "border-inline-start-color",
        "border-inline-end-color",
        "border-inline-start-style",
        "border-inline-end-style",
    ];
    for logical in INLINE_LONGHANDS {
        if prop == *logical {
            return vec![decl];
        }
    }

    // Block-axis longhands → physical (direction-independent).
    const BLOCK_LONGHAND_MAP: &[(&str, &str)] = &[
        ("margin-block-start", "margin-top"),
        ("margin-block-end", "margin-bottom"),
        ("padding-block-start", "padding-top"),
        ("padding-block-end", "padding-bottom"),
        ("inset-block-start", "top"),
        ("inset-block-end", "bottom"),
        ("border-block-start-width", "border-top-width"),
        ("border-block-end-width", "border-bottom-width"),
        ("border-block-start-color", "border-top-color"),
        ("border-block-end-color", "border-bottom-color"),
        ("border-block-start-style", "border-top-style"),
        ("border-block-end-style", "border-bottom-style"),
    ];
    for (logical, physical) in BLOCK_LONGHAND_MAP {
        if prop == *logical {
            return vec![Declaration::new(
                physical.to_string(),
                decl.value,
                decl.important,
            )];
        }
    }

    // Logical size properties map directly (inline-size → width,
    // block-size → height) — these are rare but trivial to support.
    const SIZE_MAP: &[(&str, &str)] = &[
        ("inline-size", "width"),
        ("block-size", "height"),
        ("min-inline-size", "min-width"),
        ("min-block-size", "min-height"),
        ("max-inline-size", "max-width"),
        ("max-block-size", "max-height"),
    ];
    for (logical, physical) in SIZE_MAP {
        if prop == *logical {
            return vec![Declaration::new(
                physical.to_string(),
                decl.value,
                decl.important,
            )];
        }
    }

    vec![decl]
}

/// Expand the `grid-template` shorthand.
///
/// Handles the simple form `grid-template: <rows> / <columns>` by splitting
/// on `/` and emitting `grid-template-rows` and `grid-template-columns`.
/// The full form with named areas is passed through as `grid-template-rows`.
fn expand_grid_template(value: &CssValue, important: bool) -> Vec<Declaration> {
    // Check for the "rows / columns" form in a keyword or string value.
    let raw = match value {
        CssValue::Keyword(s) | CssValue::String(s) => Some(s.as_str()),
        _ => None,
    };

    if let Some(raw) = raw {
        if raw == "none" {
            return vec![
                Declaration {
                    property: "grid-template-rows".into(),
                    value: CssValue::Keyword("none".into()),
                    important,
                    property_id: PropertyId::Other,
                },
                Declaration {
                    property: "grid-template-columns".into(),
                    value: CssValue::Keyword("none".into()),
                    important,
                    property_id: PropertyId::Other,
                },
            ];
        }

        if let Some((rows_str, cols_str)) = raw.split_once('/') {
            return vec![
                Declaration {
                    property: "grid-template-rows".into(),
                    value: CssValue::Keyword(rows_str.trim().into()),
                    important,
                    property_id: PropertyId::Other,
                },
                Declaration {
                    property: "grid-template-columns".into(),
                    value: CssValue::Keyword(cols_str.trim().into()),
                    important,
                    property_id: PropertyId::Other,
                },
            ];
        }
    }

    // Fallback: pass through as grid-template-rows.
    vec![Declaration {
        property: "grid-template-rows".into(),
        value: value.clone(),
        important,
        property_id: PropertyId::Other,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{CssColor, CssValue, LengthUnit};
    use crate::tokenizer::CssToken;

    // -- helpers ---------------------------------------------------

    fn decl(property: &str, value: CssValue) -> Declaration {
        Declaration {
            property_id: PropertyId::from_name(property),
            property: property.into(),
            value,
            important: false,
        }
    }

    fn decl_important(property: &str, value: CssValue) -> Declaration {
        Declaration {
            property_id: PropertyId::from_name(property),
            property: property.into(),
            value,
            important: true,
        }
    }

    fn px(v: f32) -> CssValue {
        CssValue::Length(v, LengthUnit::Px)
    }

    fn kw(s: &str) -> CssValue {
        CssValue::Keyword(s.into())
    }

    fn num(n: f32) -> CssValue {
        CssValue::Number(n)
    }

    fn pct(p: f32) -> CssValue {
        CssValue::Percentage(p)
    }

    fn expand(property: &str, value: CssValue) -> Vec<Declaration> {
        expand_shorthands(vec![decl(property, value)])
    }

    fn expand_imp(property: &str, value: CssValue) -> Vec<Declaration> {
        expand_shorthands(vec![decl_important(property, value)])
    }

    // -- margin shorthand -----------------------------------------

    #[test]
    fn margin_one_value() {
        let result = expand("margin", px(10.0));
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("margin-top", px(10.0)));
        assert_eq!(result[1], decl("margin-right", px(10.0)));
        assert_eq!(result[2], decl("margin-bottom", px(10.0)));
        assert_eq!(result[3], decl("margin-left", px(10.0)));
    }

    #[test]
    fn margin_two_values() {
        let val = CssValue::Multiple(vec![px(10.0), px(20.0)]);
        let result = expand("margin", val);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("margin-top", px(10.0)));
        assert_eq!(result[1], decl("margin-right", px(20.0)));
        assert_eq!(result[2], decl("margin-bottom", px(10.0)));
        assert_eq!(result[3], decl("margin-left", px(20.0)));
    }

    #[test]
    fn margin_three_values() {
        let val = CssValue::Multiple(vec![px(10.0), px(20.0), px(30.0)]);
        let result = expand("margin", val);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("margin-top", px(10.0)));
        assert_eq!(result[1], decl("margin-right", px(20.0)));
        assert_eq!(result[2], decl("margin-bottom", px(30.0)));
        assert_eq!(result[3], decl("margin-left", px(20.0)));
    }

    #[test]
    fn margin_four_values() {
        let val = CssValue::Multiple(vec![px(10.0), px(20.0), px(30.0), px(40.0)]);
        let result = expand("margin", val);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("margin-top", px(10.0)));
        assert_eq!(result[1], decl("margin-right", px(20.0)));
        assert_eq!(result[2], decl("margin-bottom", px(30.0)));
        assert_eq!(result[3], decl("margin-left", px(40.0)));
    }

    #[test]
    fn margin_auto_keyword() {
        let val = CssValue::Multiple(vec![px(0.0), kw("auto")]);
        let result = expand("margin", val);
        assert_eq!(result[0], decl("margin-top", px(0.0)));
        assert_eq!(result[1], decl("margin-right", kw("auto")));
        assert_eq!(result[2], decl("margin-bottom", px(0.0)));
        assert_eq!(result[3], decl("margin-left", kw("auto")));
    }

    #[test]
    fn margin_preserves_important() {
        let result = expand_imp("margin", px(5.0));
        assert_eq!(result.len(), 4);
        for d in &result {
            assert!(d.important);
        }
    }

    // -- padding shorthand ----------------------------------------

    #[test]
    fn padding_one_value() {
        let result = expand("padding", px(8.0));
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("padding-top", px(8.0)));
        assert_eq!(result[1], decl("padding-right", px(8.0)));
        assert_eq!(result[2], decl("padding-bottom", px(8.0)));
        assert_eq!(result[3], decl("padding-left", px(8.0)));
    }

    #[test]
    fn padding_two_values() {
        let val = CssValue::Multiple(vec![px(4.0), px(8.0)]);
        let result = expand("padding", val);
        assert_eq!(result[0], decl("padding-top", px(4.0)));
        assert_eq!(result[1], decl("padding-right", px(8.0)));
        assert_eq!(result[2], decl("padding-bottom", px(4.0)));
        assert_eq!(result[3], decl("padding-left", px(8.0)));
    }

    #[test]
    fn padding_three_values() {
        let val = CssValue::Multiple(vec![px(1.0), px(2.0), px(3.0)]);
        let result = expand("padding", val);
        assert_eq!(result[0], decl("padding-top", px(1.0)));
        assert_eq!(result[1], decl("padding-right", px(2.0)));
        assert_eq!(result[2], decl("padding-bottom", px(3.0)));
        assert_eq!(result[3], decl("padding-left", px(2.0)));
    }

    #[test]
    fn padding_four_values() {
        let val = CssValue::Multiple(vec![px(1.0), px(2.0), px(3.0), px(4.0)]);
        let result = expand("padding", val);
        assert_eq!(result[0], decl("padding-top", px(1.0)));
        assert_eq!(result[1], decl("padding-right", px(2.0)));
        assert_eq!(result[2], decl("padding-bottom", px(3.0)));
        assert_eq!(result[3], decl("padding-left", px(4.0)));
    }

    #[test]
    fn padding_percentage_values() {
        let result = expand("padding", pct(50.0));
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("padding-top", pct(50.0)));
    }

    // -- border shorthand -----------------------------------------

    #[test]
    fn border_width_style_color() {
        let val = CssValue::Multiple(vec![
            px(1.0),
            kw("solid"),
            CssValue::Color(CssColor::new(255, 0, 0, 255)),
        ]);
        let result = expand("border", val);
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], decl("border-width", px(1.0)));
        assert_eq!(result[1], decl("border-style", kw("solid")));
        assert_eq!(
            result[2],
            decl(
                "border-color",
                CssValue::Color(CssColor::new(255, 0, 0, 255))
            )
        );
    }

    #[test]
    fn border_style_only() {
        let result = expand("border", kw("dashed"));
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], decl("border-width", kw("medium")));
        assert_eq!(result[1], decl("border-style", kw("dashed")));
        assert_eq!(result[2], decl("border-color", kw("currentcolor")));
    }

    #[test]
    fn border_named_color() {
        let val = CssValue::Multiple(vec![px(2.0), kw("solid"), kw("red")]);
        let result = expand("border", val);
        assert_eq!(result[0], decl("border-width", px(2.0)));
        assert_eq!(result[1], decl("border-style", kw("solid")));
        // "red" should be resolved to CssValue::Color.
        assert!(
            matches!(result[2].value, CssValue::Color(_)),
            "expected Color, got {:?}",
            result[2].value
        );
    }

    #[test]
    fn border_defaults_when_empty_values() {
        // Single keyword that is neither a style nor a named color.
        let result = expand("border", kw("unknownstyle"));
        // Falls through to style (fallback behavior).
        assert_eq!(result[0].property, "border-width");
        assert_eq!(result[1].property, "border-style");
        assert_eq!(result[2].property, "border-color");
    }

    #[test]
    fn border_with_number_width() {
        let val = CssValue::Multiple(vec![num(1.0), kw("solid")]);
        let result = expand("border", val);
        assert_eq!(result[0], decl("border-width", num(1.0)));
        assert_eq!(result[1], decl("border-style", kw("solid")));
    }

    #[test]
    fn border_with_var() {
        let val = CssValue::Multiple(vec![
            px(1.0),
            kw("solid"),
            CssValue::Var("--border-clr".into(), None),
        ]);
        let result = expand("border", val);
        assert_eq!(
            result[2],
            decl("border-color", CssValue::Var("--border-clr".into(), None))
        );
    }

    // -- border-side shorthands -----------------------------------

    #[test]
    fn border_top_shorthand() {
        let val = CssValue::Multiple(vec![px(3.0), kw("dotted"), kw("blue")]);
        let result = expand("border-top", val);
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].property, "border-top-width");
        assert_eq!(result[0].value, px(3.0));
        assert_eq!(result[1].property, "border-top-style");
        assert_eq!(result[1].value, kw("dotted"));
        assert_eq!(result[2].property, "border-top-color");
        assert!(matches!(result[2].value, CssValue::Color(_)));
    }

    #[test]
    fn border_left_shorthand_style_only() {
        let result = expand("border-left", kw("none"));
        assert_eq!(result[0].property, "border-left-width");
        assert_eq!(result[1].property, "border-left-style");
        assert_eq!(result[1].value, kw("none"));
        assert_eq!(result[2].property, "border-left-color");
    }

    // -- border-width shorthand -----------------------------------

    #[test]
    fn border_width_one_value() {
        let result = expand("border-width", px(2.0));
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], decl("border-top-width", px(2.0)));
        assert_eq!(result[1], decl("border-right-width", px(2.0)));
        assert_eq!(result[2], decl("border-bottom-width", px(2.0)));
        assert_eq!(result[3], decl("border-left-width", px(2.0)));
    }

    #[test]
    fn border_width_two_values() {
        let val = CssValue::Multiple(vec![px(1.0), px(2.0)]);
        let result = expand("border-width", val);
        assert_eq!(result[0].value, px(1.0)); // top
        assert_eq!(result[1].value, px(2.0)); // right
        assert_eq!(result[2].value, px(1.0)); // bottom
        assert_eq!(result[3].value, px(2.0)); // left
    }

    #[test]
    fn border_width_three_values() {
        let val = CssValue::Multiple(vec![px(1.0), px(2.0), px(3.0)]);
        let result = expand("border-width", val);
        assert_eq!(result[0].value, px(1.0)); // top
        assert_eq!(result[1].value, px(2.0)); // right
        assert_eq!(result[2].value, px(3.0)); // bottom
        assert_eq!(result[3].value, px(2.0)); // left
    }

    #[test]
    fn border_width_four_values() {
        let val = CssValue::Multiple(vec![px(1.0), px(2.0), px(3.0), px(4.0)]);
        let result = expand("border-width", val);
        assert_eq!(result[0].value, px(1.0));
        assert_eq!(result[1].value, px(2.0));
        assert_eq!(result[2].value, px(3.0));
        assert_eq!(result[3].value, px(4.0));
    }

    // -- border-style shorthand -----------------------------------

    #[test]
    fn border_style_one_value() {
        let result = expand("border-style", kw("solid"));
        assert_eq!(result.len(), 4);
        for d in &result {
            assert_eq!(d.value, kw("solid"));
        }
        assert_eq!(result[0].property, "border-top-style");
        assert_eq!(result[3].property, "border-left-style");
    }

    #[test]
    fn border_style_two_values() {
        let val = CssValue::Multiple(vec![kw("solid"), kw("dashed")]);
        let result = expand("border-style", val);
        assert_eq!(result[0].value, kw("solid"));
        assert_eq!(result[1].value, kw("dashed"));
        assert_eq!(result[2].value, kw("solid"));
        assert_eq!(result[3].value, kw("dashed"));
    }

    // -- border-color shorthand -----------------------------------

    #[test]
    fn border_color_one_value() {
        let c = CssValue::Color(CssColor::new(0, 0, 0, 255));
        let result = expand("border-color", c.clone());
        assert_eq!(result.len(), 4);
        for d in &result {
            assert_eq!(d.value, c);
        }
        assert_eq!(result[0].property, "border-top-color");
        assert_eq!(result[3].property, "border-left-color");
    }

    #[test]
    fn border_color_two_values() {
        let a = CssValue::Color(CssColor::new(255, 0, 0, 255));
        let b = CssValue::Color(CssColor::new(0, 0, 255, 255));
        let val = CssValue::Multiple(vec![a.clone(), b.clone()]);
        let result = expand("border-color", val);
        assert_eq!(result[0].value, a); // top
        assert_eq!(result[1].value, b); // right
        assert_eq!(result[2].value, a); // bottom
        assert_eq!(result[3].value, b); // left
    }

    #[test]
    fn inset_sets_each_side() {
        for (text, left) in [("1px 2px 3px 4px", 4.0), ("1px 2px", 2.0), ("5px", 5.0)] {
            let decls = crate::parser::parse_inline_style(&format!("inset: {text}"));
            assert_eq!(decls.len(), 4);
            assert_eq!(*of(&decls, "left"), px(left));
        }
    }

    // -- background shorthand -------------------------------------

    /// `property: value` of what `background: <text>` sets.
    fn background(text: &str) -> Vec<Declaration> {
        crate::parser::parse_inline_style(&format!("background: {text}"))
    }

    fn of<'d>(decls: &'d [Declaration], property: &str) -> &'d CssValue {
        let d = decls.iter().find(|d| d.property == property);
        &d.unwrap_or_else(|| panic!("no {property}")).value
    }

    #[test]
    fn background_resets_what_it_does_not_name() {
        let reset = decl("background", kw("initial"));
        let red = CssValue::Color(CssColor::new(255, 0, 0, 255));
        let red = decl("background-color", red);
        assert_eq!(background("red"), [reset.clone(), red]);
        let none = decl("background-image", kw("none"));
        assert_eq!(background("none"), [reset, none]);

        let mut s = crate::values::ComputedStyle::default();
        let initial = format!("{s:?}");
        let all = "url(a.png) left / 5px no-repeat content-box red";
        for d in background(all) {
            s.apply_declaration(&d.property, &d.value, 16.0);
        }
        assert_ne!(format!("{s:?}"), initial);
        for d in background("none") {
            s.apply_declaration(&d.property, &d.value, 16.0);
        }
        assert_eq!(format!("{s:?}"), initial);
    }

    #[test]
    fn background_reads_position_and_size() {
        let px = |n| CssValue::Length(n, crate::parser::LengthUnit::Px);
        let d = background("url(a.png) no-repeat right 10px top/20px auto fixed content-box #fff");
        assert_eq!(*of(&d, "background-image"), CssValue::Url("a.png".into()));
        assert_eq!(*of(&d, "background-repeat"), kw("no-repeat"));
        let position = CssValue::Multiple(vec![kw("right"), px(10.0), kw("top")]);
        assert_eq!(*of(&d, "background-position"), position);
        let size = CssValue::Multiple(vec![px(20.0), kw("auto")]);
        assert_eq!(*of(&d, "background-size"), size);
        assert_eq!(*of(&d, "background-origin"), kw("content-box"));
        assert_eq!(*of(&d, "background-clip"), kw("content-box"));
        let d = background("rgb(1, 2, 3) url(a.png)");
        assert_eq!(*of(&d, "background-image"), CssValue::Url("a.png".into()));
        let d = background("center / cover url(a.png) padding-box border-box");
        assert_eq!(*of(&d, "background-position"), kw("center"));
        assert_eq!(*of(&d, "background-size"), kw("cover"));
        assert_eq!(*of(&d, "background-origin"), kw("padding-box"));
        assert_eq!(*of(&d, "background-clip"), kw("border-box"));
    }

    /// Every longhand gets a value for each layer that has an image or may
    /// have one; the colour is the last layer's.
    #[test]
    fn background_layers_become_lists() {
        let d = background(
            "linear-gradient(rgba(0,0,0,.5), rgba(0,0,0,.5)) repeat-x, \
             url(a.png) center/cover no-repeat, #123",
        );
        let CssValue::Layers(images) = of(&d, "background-image") else {
            panic!();
        };
        assert!(matches!(images[0], CssValue::Gradient(_)));
        assert_eq!(images[1..], [CssValue::Url("a.png".into()), kw("none")]);
        let list = |values: [&str; 3]| CssValue::Layers(values.map(kw).to_vec());
        let sizes = list(["auto", "cover", "auto"]);
        assert_eq!(*of(&d, "background-size"), sizes);
        let repeats = list(["repeat-x", "no-repeat", "repeat"]);
        assert_eq!(*of(&d, "background-repeat"), repeats);
        let color = CssValue::Color(CssColor::new(0x11, 0x22, 0x33, 255));
        assert_eq!(*of(&d, "background-color"), color);
    }

    /// Stops may be functional colours, and have positions.
    #[test]
    fn gradient_stops() {
        let stops = |text: &str| match of(&background(text), "background-image") {
            CssValue::Gradient(g) => {
                let stop = |s: &crate::values::GradientStop| (s.color.r, s.color.a, s.position);
                g.stops.iter().map(stop).collect::<Vec<_>>()
            },
            other => panic!("{other:?}"),
        };
        assert_eq!(
            stops("linear-gradient(to right, rgba(9, 0, 0, 0) 20%, red 60%, #0f0)"),
            [(9, 0, 0.2), (255, 255, 0.6), (0, 255, 1.0)]
        );
        assert_eq!(
            stops("linear-gradient(hsl(0, 100%, 50%), transparent)"),
            [(255, 255, 0.0), (0, 0, 1.0)]
        );
        // Stops without a position are evenly spaced between those with.
        let text = "radial-gradient(circle, #100 40px, #200, #300, #400 10% 80%, #500, #600)";
        let CssValue::RadialGradient(g) = of(&background(text), "background-image").clone() else {
            panic!("no gradient");
        };
        let seen: Vec<_> = g
            .stops
            .iter()
            .map(|s| {
                (
                    s.color.r / 0x11,
                    (s.position * 1000.0).round(),
                    s.px.round(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (1, 0.0, 40.0),
                (2, 33.0, 27.0),
                (3, 67.0, 13.0),
                (4, 100.0, 0.0),
                (4, 800.0, 0.0),
                (5, 900.0, 0.0),
                (6, 1000.0, 0.0)
            ]
        );
    }

    /// An invalid value drops the declaration, so an earlier one stays.
    #[test]
    fn invalid_background_sets_nothing() {
        for text in [
            "fancy",
            "",
            "red blue",
            "red, url(a.png)",
            "url(a.png) url(b.png)",
            "/ cover",
            "center /",
            "center / cover / cover",
            "url(a.png),",
            "0 0 0 0 0",
            "5",
            "-webkit-gradient(linear, red, blue)",
        ] {
            assert_eq!(background(text), Vec::new(), "{text}");
        }
    }

    #[test]
    fn background_with_var_and_css_wide_keywords() {
        let d = background("var(--x) no-repeat");
        assert_eq!((d.len(), d[0].property.as_str()), (1, "background"));
        let d = background("inherit");
        assert!(d.len() == 7 && d.iter().all(|d| d.value == kw("inherit")));
    }

    // -- list-style shorthand -------------------------------------

    #[test]
    fn list_style_type_disc() {
        let result = expand("list-style", kw("disc"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-type", kw("disc")));
    }

    #[test]
    fn list_style_position_inside() {
        let result = expand("list-style", kw("inside"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-position", kw("inside")));
    }

    #[test]
    fn list_style_type_and_position() {
        let val = CssValue::Multiple(vec![kw("square"), kw("outside")]);
        let result = expand("list-style", val);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0], decl("list-style-type", kw("square")));
        assert_eq!(result[1], decl("list-style-position", kw("outside")));
    }

    #[test]
    fn list_style_none() {
        let result = expand("list-style", kw("none"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-type", kw("none")));
    }

    #[test]
    fn list_style_unrecognized_falls_back() {
        // A keyword not in the recognized set produces the
        // fallback "none" for list-style-type.
        let result = expand("list-style", kw("unknown"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-type", kw("none")));
    }

    #[test]
    fn list_style_decimal() {
        let result = expand("list-style", kw("decimal"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-type", kw("decimal")));
    }

    #[test]
    fn list_style_upper_case_normalised() {
        let result = expand("list-style", kw("DISC"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("list-style-type", kw("disc")));
    }

    // -- flex shorthand -------------------------------------------

    #[test]
    fn flex_none() {
        let result = expand("flex", kw("none"));
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], decl("flex-grow", num(0.0)));
        assert_eq!(result[1], decl("flex-shrink", num(0.0)));
        assert_eq!(result[2], decl("flex-basis", kw("auto")));
    }

    #[test]
    fn flex_single_number() {
        let result = expand("flex", num(2.0));
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], decl("flex-grow", num(2.0)));
        assert_eq!(result[1], decl("flex-shrink", num(1.0)));
        assert_eq!(result[2], decl("flex-basis", px(0.0)));
    }

    /// `[grow, shrink, basis]` of an expanded `flex` declaration.
    fn flex_triple(value: CssValue) -> Vec<CssValue> {
        let result = expand("flex", value);
        let props: Vec<&str> = result.iter().map(|d| d.property.as_str()).collect();
        assert_eq!(props, ["flex-grow", "flex-shrink", "flex-basis"]);
        result.into_iter().map(|d| d.value).collect()
    }

    #[test]
    fn flex_auto_is_one_one_auto() {
        assert_eq!(flex_triple(kw("auto")), [num(1.0), num(1.0), kw("auto")]);
    }

    #[test]
    fn flex_initial_is_zero_one_auto() {
        assert_eq!(flex_triple(kw("initial")), [num(0.0), num(1.0), kw("auto")]);
    }

    #[test]
    fn flex_inherit_reaches_every_longhand() {
        assert_eq!(
            flex_triple(kw("inherit")),
            [kw("inherit"), kw("inherit"), kw("inherit")]
        );
    }

    #[test]
    fn flex_grow_shrink_pair() {
        let val = CssValue::Multiple(vec![num(1.0), num(0.0)]);
        assert_eq!(flex_triple(val), [num(1.0), num(0.0), px(0.0)]);
    }

    #[test]
    fn flex_three_values_with_unitless_zero_basis() {
        let val = CssValue::Multiple(vec![num(2.0), num(1.0), num(0.0)]);
        assert_eq!(flex_triple(val), [num(2.0), num(1.0), px(0.0)]);
    }

    #[test]
    fn flex_three_values_with_length_basis() {
        let val = CssValue::Multiple(vec![num(0.0), num(0.0), px(200.0)]);
        assert_eq!(flex_triple(val), [num(0.0), num(0.0), px(200.0)]);
    }

    #[test]
    fn flex_basis_only_defaults_grow_and_shrink_to_one() {
        assert_eq!(flex_triple(px(120.0)), [num(1.0), num(1.0), px(120.0)]);
        let pct = CssValue::Percentage(50.0);
        assert_eq!(flex_triple(pct.clone()), [num(1.0), num(1.0), pct]);
    }

    #[test]
    fn flex_basis_before_grow() {
        let val = CssValue::Multiple(vec![px(100.0), num(2.0)]);
        assert_eq!(flex_triple(val), [num(2.0), num(1.0), px(100.0)]);
    }

    #[test]
    fn css_wide_keyword_reaches_every_border_longhand() {
        let result = expand("border", kw("inherit"));
        assert_eq!(result.len(), 12);
        assert!(result.iter().all(|d| d.value == kw("inherit")));
        assert!(result.iter().any(|d| d.property == "border-left-style"));
        let result = expand("border-top", kw("initial"));
        let props: Vec<&str> = result.iter().map(|d| d.property.as_str()).collect();
        assert_eq!(
            props,
            ["border-top-width", "border-top-style", "border-top-color"]
        );
    }

    #[test]
    fn flex_invalid_value_is_dropped() {
        assert!(expand("flex", kw("bogus")).is_empty());
        let val = CssValue::Multiple(vec![num(1.0), num(1.0), num(1.0), num(1.0)]);
        assert!(expand("flex", val).is_empty());
    }

    // -- font shorthand -------------------------------------------

    /// The longhand `name` in the expansion of `font: <vals>`.
    fn font_part(vals: Vec<CssValue>, name: &str) -> CssValue {
        expand("font", CssValue::Multiple(vals))
            .into_iter()
            .find(|d| d.property == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .value
    }

    #[test]
    fn font_size_line_height_and_family() {
        // `font: 14px/20px sans-serif` (the parser drops the slash) set
        // the font size to 20px and no line height.
        let vals = || vec![px(14.0), px(20.0), kw("sans-serif")];
        assert_eq!(font_part(vals(), "font-size"), px(14.0));
        assert_eq!(font_part(vals(), "line-height"), px(20.0));
        assert_eq!(font_part(vals(), "font-family"), kw("sans-serif"));
        let vals = || vec![kw("small"), num(1.5), kw("cursive")];
        assert_eq!(font_part(vals(), "font-size"), kw("small"));
        assert_eq!(font_part(vals(), "line-height"), num(1.5));
        let vals = vec![pct(120.0), kw("fantasy")];
        assert_eq!(font_part(vals, "font-size"), pct(120.0));
    }

    #[test]
    fn font_style_and_weight_before_the_size() {
        let vals = || vec![kw("bold"), kw("italic"), px(14.0), kw("monospace")];
        assert_eq!(font_part(vals(), "font-weight"), kw("bold"));
        assert_eq!(font_part(vals(), "font-style"), kw("italic"));
        let vals = || vec![kw("oblique"), num(300.0), px(12.0), kw("serif")];
        assert_eq!(font_part(vals(), "font-weight"), num(300.0));
        assert_eq!(font_part(vals(), "font-style"), kw("oblique"));
    }

    /// CSS Fonts 4 §2.7: longhands that are left out are reset.
    #[test]
    fn font_resets_what_it_leaves_out() {
        let vals = || vec![kw("normal"), px(14.0), kw("serif")];
        for name in ["font-style", "font-weight", "line-height"] {
            assert_eq!(font_part(vals(), name), kw("normal"), "{name}");
        }
    }

    #[test]
    fn font_family_keeps_the_whole_stack() {
        let stack = vec![CssValue::String("Inter".into()), kw("serif")];
        let vals = vec![px(14.0), stack[0].clone(), stack[1].clone()];
        assert_eq!(font_part(vals, "font-family"), CssValue::Multiple(stack));
    }

    #[test]
    fn font_unknown_single_treated_as_family() {
        // Unknown keywords like `caption` (system font) are treated as a
        // font-family name rather than passed through as raw `font`.
        let result = expand("font", kw("caption"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("font-family", kw("caption")));
    }

    #[test]
    fn flex_flow_sets_direction_and_wrap() {
        let vals = CssValue::Multiple(vec![kw("column"), kw("wrap")]);
        let result = expand("flex-flow", vals);
        assert_eq!(result[0], decl("flex-direction", kw("column")));
        assert_eq!(result[1], decl("flex-wrap", kw("wrap")));
        // (Flexbox §5.3: what is left out is reset.)
        let result = expand("flex-flow", kw("wrap"));
        assert_eq!(result[0], decl("flex-direction", kw("row")));
        assert_eq!(result[1], decl("flex-wrap", kw("wrap")));
    }

    // -- overflow passthrough -------------------------------------

    #[test]
    fn overflow_passes_through() {
        let result = expand("overflow", kw("hidden"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("overflow", kw("hidden")));
    }

    // -- unknown property passthrough -----------------------------

    #[test]
    fn unknown_property_passes_through() {
        let result = expand("color", kw("blue"));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], decl("color", kw("blue")));
    }

    // -- multiple declarations ------------------------------------

    #[test]
    fn multiple_shorthand_declarations() {
        let decls = vec![
            decl("margin", px(10.0)),
            decl("padding", px(5.0)),
            decl("color", kw("red")),
        ];
        let result = expand_shorthands(decls);
        // 4 margin + 4 padding + 1 color = 9
        assert_eq!(result.len(), 9);
        assert_eq!(result[0].property, "margin-top");
        assert_eq!(result[4].property, "padding-top");
        assert_eq!(result[8].property, "color");
    }

    // -- is_border_style ------------------------------------------

    #[test]
    fn border_style_recognition() {
        let styles = [
            "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset",
            "outset",
        ];
        for s in &styles {
            assert!(is_border_style(s), "{} should be a border style", s);
        }
        assert!(!is_border_style("fancy"));
        assert!(!is_border_style(""));
    }

    // -- gradient parsing -----------------------------------------

    #[test]
    fn gradient_to_right_two_colors() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Ident("to".into()),
            CssToken::Ident("right".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.direction, GradientDirection::ToRight);
        assert_eq!(grad.stops.len(), 2);
        assert!((grad.stops[0].position - 0.0).abs() < 0.001);
        assert!((grad.stops[1].position - 1.0).abs() < 0.001);
    }

    #[test]
    fn gradient_angle_deg() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Dimension(45.0, "deg".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.direction, GradientDirection::Angle(45.0));
    }

    #[test]
    fn gradient_angle_turn() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Dimension(0.25, "turn".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.direction, GradientDirection::Angle(90.0));
    }

    #[test]
    fn gradient_default_direction() {
        use crate::values::GradientDirection;

        // No direction specified -- first group is a color.
        let tokens = vec![
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.direction, GradientDirection::ToBottom);
    }

    #[test]
    fn gradient_with_percentage_stops() {
        let tokens = vec![
            CssToken::Ident("to".into()),
            CssToken::Ident("top".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Percentage(25.0),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
            CssToken::Percentage(75.0),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(
            [grad.stops[0].position, grad.stops[1].position],
            [0.25, 0.75]
        );
    }

    #[test]
    fn gradient_three_stops_evenly_spaced() {
        let tokens = vec![
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("green".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.stops.len(), 3);
        assert!((grad.stops[0].position - 0.0).abs() < 0.001);
        assert!((grad.stops[1].position - 0.5).abs() < 0.001);
        assert!((grad.stops[2].position - 1.0).abs() < 0.001);
    }

    #[test]
    fn gradient_strips_function_and_close_paren() {
        let tokens = vec![
            CssToken::Function("linear-gradient".into()),
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
            CssToken::CloseParen,
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.stops.len(), 2);
    }

    #[test]
    fn gradient_too_few_stops() {
        let tokens = vec![CssToken::Ident("red".into())];
        assert!(parse_linear_gradient(&tokens).is_none());
    }

    #[test]
    fn gradient_whitespace_ignored() {
        let tokens = vec![
            CssToken::Whitespace,
            CssToken::Ident("red".into()),
            CssToken::Whitespace,
            CssToken::Comma,
            CssToken::Whitespace,
            CssToken::Ident("blue".into()),
            CssToken::Whitespace,
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.stops.len(), 2);
    }

    #[test]
    fn gradient_to_left() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Ident("to".into()),
            CssToken::Ident("left".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert_eq!(grad.direction, GradientDirection::ToLeft);
    }

    #[test]
    fn gradient_rad_unit() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Dimension(std::f32::consts::PI, "rad".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert!(
            matches!(&grad.direction, GradientDirection::Angle(_)),
            "expected Angle direction"
        );
        let GradientDirection::Angle(a) = &grad.direction else {
            unreachable!()
        };
        assert!(
            (a - 180.0).abs() < 0.1,
            "pi rad should be ~180deg, got {}",
            a
        );
    }

    #[test]
    fn gradient_grad_unit() {
        use crate::values::GradientDirection;

        let tokens = vec![
            CssToken::Dimension(100.0, "grad".into()),
            CssToken::Comma,
            CssToken::Ident("red".into()),
            CssToken::Comma,
            CssToken::Ident("blue".into()),
        ];
        let grad = parse_linear_gradient(&tokens).unwrap();
        assert!(
            matches!(&grad.direction, GradientDirection::Angle(_)),
            "expected Angle direction"
        );
        let GradientDirection::Angle(a) = &grad.direction else {
            unreachable!()
        };
        assert!((a - 90.0).abs() < 0.1, "100grad should be 90deg, got {}", a);
    }

    // -- edge cases -----------------------------------------------

    #[test]
    fn empty_declarations_vec() {
        let result = expand_shorthands(vec![]);
        assert!(result.is_empty());
    }

    #[test]
    fn box_shorthand_with_em_units() {
        let em = CssValue::Length(2.0, LengthUnit::Em);
        let result = expand("margin", em.clone());
        assert_eq!(result.len(), 4);
        for d in &result {
            assert_eq!(d.value, em);
        }
    }

    #[test]
    fn border_all_styles_recognized() {
        let styles = [
            "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset",
            "outset",
        ];
        for s in &styles {
            let result = expand("border", kw(s));
            assert_eq!(
                result[1].property, "border-style",
                "failed for style '{}'",
                s
            );
            assert_eq!(result[1].value, kw(s), "style '{}' not recognized", s);
        }
    }

    #[test]
    fn border_width_keywords() {
        let result = expand("border-width", kw("thin"));
        assert_eq!(result.len(), 4);
        for d in &result {
            assert_eq!(d.value, kw("thin"));
        }
    }

    // -- Logical properties -----------------------------------------

    #[test]
    fn logical_margin_inline_start_passes_through() {
        // Inline-axis longhands are now passed through for
        // direction-aware resolution at cascade time.
        let result = expand("margin-inline-start", px(10.0));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].property, "margin-inline-start");
        assert_eq!(result[0].value, px(10.0));
    }

    #[test]
    fn logical_margin_block_end_rewrites_to_bottom() {
        // Block-axis longhands are still rewritten at parse time
        // (direction-independent).
        let result = expand("margin-block-end", px(4.0));
        assert_eq!(result[0].property, "margin-bottom");
    }

    #[test]
    fn logical_padding_inline_shorthand_single_value() {
        // `padding-inline: 8px` → padding-inline-start + end.
        let result = expand("padding-inline", px(8.0));
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].property, "padding-inline-start");
        assert_eq!(result[1].property, "padding-inline-end");
        assert_eq!(result[0].value, px(8.0));
        assert_eq!(result[1].value, px(8.0));
    }

    #[test]
    fn logical_padding_inline_shorthand_two_values() {
        // `padding-inline: 4px 12px` → start: 4; end: 12.
        let result = expand(
            "padding-inline",
            CssValue::Multiple(vec![px(4.0), px(12.0)]),
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].property, "padding-inline-start");
        assert_eq!(result[0].value, px(4.0));
        assert_eq!(result[1].property, "padding-inline-end");
        assert_eq!(result[1].value, px(12.0));
    }

    #[test]
    fn logical_inset_block_shorthand() {
        // `inset-block: 0` → top: 0; bottom: 0.
        let result = expand("inset-block", px(0.0));
        assert_eq!(result[0].property, "top");
        assert_eq!(result[1].property, "bottom");
    }

    #[test]
    fn logical_border_inline_start_width_passes_through() {
        let result = expand("border-inline-start-width", px(2.0));
        assert_eq!(result[0].property, "border-inline-start-width");
    }

    #[test]
    fn logical_inline_size_rewrites_to_width() {
        let result = expand("inline-size", px(200.0));
        assert_eq!(result[0].property, "width");
        let result = expand("block-size", px(100.0));
        assert_eq!(result[0].property, "height");
        let result = expand("min-inline-size", px(50.0));
        assert_eq!(result[0].property, "min-width");
    }

    #[test]
    fn logical_rewrite_preserves_important() {
        let result = expand_imp("margin-inline-end", px(6.0));
        assert_eq!(result[0].property, "margin-inline-end");
        assert!(result[0].important);
    }

    #[test]
    fn flex_zero() {
        let result = expand("flex", num(0.0));
        // 0.0 is a Number but the check is > 0.0 in font,
        // for flex it's just a number so it produces grow=0.
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], decl("flex-grow", num(0.0)));
        assert_eq!(result[1], decl("flex-shrink", num(1.0)));
        assert_eq!(result[2], decl("flex-basis", px(0.0)));
    }

    fn gradient_of(css: &str) -> Option<CssValue> {
        let tokens = crate::tokenizer::CssTokenizer::new(css).tokenize();
        let values = crate::parser::parse_value_list(&tokens);
        values.into_iter().next().filter(|v| {
            matches!(
                v,
                CssValue::Gradient(_) | CssValue::RadialGradient(_) | CssValue::ConicGradient(_)
            )
        })
    }

    #[test]
    fn gradient_preludes() {
        use crate::values::{GradientDirection, GradientLength, RadialSize};
        let direction = |css: &str| match gradient_of(css) {
            Some(CssValue::Gradient(g)) => Some(g.direction),
            _ => None,
        };
        let corner = |right, bottom| Some(GradientDirection::ToCorner { right, bottom });
        for (prelude, want) in [
            ("to top left", corner(false, false)),
            ("to right bottom", corner(true, true)),
            ("to left in oklab", Some(GradientDirection::ToLeft)),
            (
                "in hsl longer hue 45deg",
                Some(GradientDirection::Angle(45.0)),
            ),
            ("to left right", None),
            ("sideways", None),
        ] {
            let css = format!("linear-gradient({prelude}, red, blue)");
            assert_eq!(direction(&css), want, "{css}");
        }

        let Some(CssValue::RadialGradient(g)) =
            gradient_of("repeating-radial-gradient(closest-side circle at 20% 5px, red, blue 9px)")
        else {
            panic!();
        };
        assert!(g.repeating && g.shape_circle);
        assert_eq!(g.size, RadialSize::ClosestSide);
        assert_eq!(g.center.0, GradientLength::fraction(0.2));
        assert_eq!((g.center.1.px, g.stops[1].px), (5.0, 9.0));

        let Some(CssValue::ConicGradient(g)) =
            gradient_of("conic-gradient(from 0.25turn at left, red 90deg 50%, blue)")
        else {
            panic!();
        };
        assert_eq!((g.from, g.center.0.fraction), (90.0, 0.0));
        let positions: Vec<f32> = g.stops.iter().map(|s| s.position).collect();
        assert_eq!(positions, [0.25, 0.5, 1.0]);

        for invalid in [
            "radial-gradient(circle 10px 20px, red, blue)",
            "radial-gradient(ellipse 10px, red, blue)",
            "radial-gradient(red)",
            "conic-gradient(from here, red, blue)",
        ] {
            assert_eq!(gradient_of(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn stops_without_a_position_share_the_space() {
        let Some(CssValue::Gradient(g)) =
            gradient_of("linear-gradient(red 1pc, lime, blue, red 80%, blue)")
        else {
            panic!();
        };
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let want = [
            (0.0, 16.0),
            (0.8 / 3.0, 32.0 / 3.0),
            (1.6 / 3.0, 16.0 / 3.0),
            (0.8, 0.0),
        ];
        for (stop, (position, px)) in g.stops.iter().zip(want) {
            assert!(
                near(stop.position, position) && near(stop.px, px),
                "{stop:?}"
            );
        }
    }
}
