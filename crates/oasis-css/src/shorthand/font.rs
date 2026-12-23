//! Font shorthand expansion (CSS Fonts 4 §2.7).
//!
//! `font: [ <style> || <variant> || <weight> || <stretch> ]? <size>
//! [ / <line-height> ]? <family>`. The value parser drops the `/`, which
//! loses nothing: a length, percentage or number right after the size can
//! only be the line height. Longhands left out are reset.

use crate::parser::{CssValue, Declaration, PropertyId};

fn is_size(v: &CssValue) -> bool {
    match v {
        CssValue::Length(..) | CssValue::Percentage(_) | CssValue::Calc(_) => true,
        CssValue::Keyword(kw) => matches!(
            kw.to_ascii_lowercase().as_str(),
            "xx-small"
                | "x-small"
                | "small"
                | "medium"
                | "large"
                | "x-large"
                | "xx-large"
                | "xxx-large"
                | "smaller"
                | "larger"
        ),
        _ => false,
    }
}

pub(super) fn expand_font(value: &CssValue, important: bool) -> Vec<Declaration> {
    let values = match value {
        CssValue::Multiple(vs) => vs.as_slice(),
        other => std::slice::from_ref(other),
    };
    let decl = |property: &str, value: CssValue| Declaration {
        property: property.into(),
        value,
        important,
        property_id: PropertyId::from_name(property),
    };
    let keyword = |kw: &str| CssValue::Keyword(kw.into());

    let Some(size) = values.iter().position(is_size) else {
        // No size: a system font (`caption`), taken for a family name, or
        // nothing we know.
        return match value {
            CssValue::Keyword(kw) => vec![decl("font-family", keyword(&kw.to_ascii_lowercase()))],
            _ => vec![decl("font", value.clone())],
        };
    };

    let mut style = keyword("normal");
    let mut variant = keyword("normal");
    let mut weight = keyword("normal");
    for v in &values[..size] {
        match v {
            CssValue::Number(n) if *n >= 1.0 => weight = v.clone(),
            CssValue::Keyword(kw) => match kw.to_ascii_lowercase().as_str() {
                kw @ ("bold" | "bolder" | "lighter") => weight = keyword(kw),
                kw @ ("italic" | "oblique") => style = keyword(kw),
                "small-caps" => variant = keyword("small-caps"),
                _ => {},
            },
            _ => {},
        }
    }

    let mut family = &values[size + 1..];
    let mut line_height = keyword("normal");
    if let Some((first, rest)) = family.split_first()
        && match first {
            CssValue::Length(..)
            | CssValue::Percentage(_)
            | CssValue::Number(_)
            | CssValue::Calc(_) => true,
            CssValue::Keyword(kw) => kw.eq_ignore_ascii_case("normal"),
            _ => false,
        }
    {
        line_height = first.clone();
        family = rest;
    }

    let mut out = vec![
        decl("font-style", style),
        decl("font-variant", variant),
        decl("font-weight", weight),
        decl("font-size", values[size].clone()),
        decl("line-height", line_height),
    ];
    match family {
        [] => {},
        [one] => out.push(decl("font-family", one.clone())),
        many => out.push(decl("font-family", CssValue::Multiple(many.to_vec()))),
    }
    out
}
