//! The `background` shorthand.
//!
//! The generic value-list parser drops the commas and slashes the
//! shorthand's grammar needs, so [`parse_background`] reads the tokens
//! itself and [`expand_background`] hands its result out to the longhands.

use crate::color::try_parse_color;
use crate::parser::{CssColor, CssValue, Declaration, PropertyId, parse_value_list};
use crate::token_util::{layers, split_top_level};
use crate::tokenizer::CssToken;

/// The longhands a parsed `background` holds, in order.
const LONGHANDS: [&str; 7] = [
    "background-color",
    "background-image",
    "background-position",
    "background-size",
    "background-repeat",
    "background-origin",
    "background-clip",
];

/// One comma-separated layer of a `background`.
#[derive(Default)]
struct Layer {
    color: Option<CssValue>,
    image: Option<CssValue>,
    position: Vec<CssValue>,
    size: Vec<CssValue>,
    repeat: Vec<CssValue>,
    /// `background-origin`, then `background-clip`.
    boxes: Vec<CssValue>,
    attachment: bool,
}

/// Parse the (var-free) value of a `background` declaration into the
/// values of its [`LONGHANDS`] (or just the colour), an [`unnamed`] one
/// for those it leaves at their initial value. An invalid declaration is
/// one `unnamed`, and sets nothing.
///
/// The engine paints one image: the first `url()`, else the first
/// gradient (a transparent gradient is a common overlay on a picture),
/// with the position, size, ... of its layer.
pub(crate) fn parse_background(tokens: &[CssToken]) -> CssValue {
    // Most are one of these. (A colour function may have more after it,
    // which `try_parse_color` does not look at.)
    if !tokens.iter().any(|t| matches!(t, CssToken::Function(_)))
        && let Some(color) = try_parse_color(tokens)
    {
        return CssValue::Color(color);
    }
    let mut words = tokens.iter().filter(|t| **t != CssToken::Whitespace);
    if let (Some(CssToken::Ident(kw)), None) = (words.next(), words.next())
        && super::is_css_wide_keyword(kw)
    {
        return CssValue::Keyword(kw.clone());
    }
    let Some(mut parsed) = layers(tokens).map(parse_layer).collect::<Option<Vec<_>>>() else {
        return unnamed();
    };
    // Only the last layer may have a colour.
    let Some(color) = parsed.last_mut().map(|l| l.color.take()) else {
        return unnamed();
    };
    if parsed.iter().any(|l| l.color.is_some()) {
        return unnamed();
    }
    let gradient = |l: &Layer| {
        matches!(
            l.image,
            Some(CssValue::Gradient(_) | CssValue::RadialGradient(_))
        )
    };
    let shown = parsed
        .iter()
        .position(|l| matches!(l.image, Some(CssValue::Url(_))))
        .or_else(|| parsed.iter().position(gradient))
        .unwrap_or(0);
    let layer = parsed.swap_remove(shown);

    let list = |mut values: Vec<CssValue>| match values.len() {
        0 => unnamed(),
        1 => values.swap_remove(0),
        _ => CssValue::Multiple(values),
    };
    let is_text = |v: &CssValue| matches!(v, CssValue::Keyword(kw) if kw == "text");
    let (origin, clip) = match &layer.boxes[..] {
        [] => (None, None),
        // (`text` is no origin.)
        [clip] if is_text(clip) => (None, Some(clip.clone())),
        [both] => (Some(both.clone()), Some(both.clone())),
        [origin, clip, ..] => (Some(origin.clone()), Some(clip.clone())),
    };
    CssValue::Multiple(vec![
        color.unwrap_or_else(unnamed),
        layer.image.unwrap_or_else(unnamed),
        list(layer.position),
        list(layer.size),
        list(layer.repeat),
        origin.unwrap_or_else(unnamed),
        clip.unwrap_or_else(unnamed),
    ])
}

/// Stands for no value.
fn unnamed() -> CssValue {
    CssValue::Keyword(String::new())
}

fn parse_layer(tokens: &[CssToken]) -> Option<Layer> {
    let mut layer = Layer::default();
    // Whether the next words are a size (right after `position /`).
    let mut in_size = false;
    let mut empty = true;
    for word in split_top_level(tokens, |t| *t == CssToken::Whitespace, true) {
        if word == [CssToken::Slash] {
            if in_size || layer.position.is_empty() || !layer.size.is_empty() {
                return None;
            }
            in_size = true;
            continue;
        }
        empty = false;
        let value = match crate::color::try_parse_light_dark(word) {
            Some((light, dark)) => CssValue::LightDark(light, dark),
            None => parse_value_list(word).into_iter().next()?,
        };
        let size = std::mem::take(&mut in_size) || layer.size.len() == 1;
        let kw = match &value {
            CssValue::Keyword(kw) => kw.to_ascii_lowercase(),
            CssValue::Length(..)
            | CssValue::Percentage(_)
            | CssValue::Calc(_)
            | CssValue::Number(0.0) => {
                let to = if size {
                    &mut layer.size
                } else {
                    &mut layer.position
                };
                to.push(value);
                continue;
            },
            CssValue::Url(_) | CssValue::Gradient(_) | CssValue::RadialGradient(_) => {
                set(&mut layer.image, value)?;
                continue;
            },
            CssValue::Color(_) | CssValue::LightDark(..) => {
                set(&mut layer.color, value)?;
                continue;
            },
            _ => return None,
        };
        let value = CssValue::Keyword(kw.clone());
        match kw.as_str() {
            "auto" | "cover" | "contain" if size => layer.size.push(value),
            "none" => set(&mut layer.image, value)?,
            "left" | "right" | "top" | "bottom" | "center" => layer.position.push(value),
            "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space" => {
                layer.repeat.push(value);
            },
            "border-box" | "padding-box" | "content-box" | "text" => layer.boxes.push(value),
            "scroll" | "fixed" | "local" if !layer.attachment => layer.attachment = true,
            "transparent" => set(&mut layer.color, CssValue::Color(CssColor::new(0, 0, 0, 0)))?,
            "currentcolor" => set(&mut layer.color, value)?,
            // A gradient the engine cannot paint: the rest still counts.
            _ if kw.ends_with("gradient()") && !kw.starts_with('-') => {
                set(&mut layer.image, CssValue::Keyword("none".into()))?;
            },
            _ => return None,
        }
    }
    let counts = [
        (layer.position.len(), 4),
        (layer.size.len(), 2),
        (layer.repeat.len(), 2),
        (layer.boxes.len(), 2),
    ];
    (!empty && !in_size && counts.iter().all(|(n, max)| n <= max)).then_some(layer)
}

/// Fill `slot`; `None` when the layer has had one already.
fn set(slot: &mut Option<CssValue>, value: CssValue) -> Option<()> {
    slot.replace(value).is_none().then_some(())
}

/// Hand the values of a [`parse_background`] out to the longhands, after
/// one `background: initial` for those it does not name. (Most
/// backgrounds are only a colour, and every declaration costs time in
/// each element it matches.)
pub(super) fn expand_background(value: CssValue, important: bool) -> Vec<Declaration> {
    let values = match value {
        CssValue::Multiple(values) => values,
        CssValue::Color(_) => vec![value],
        _ => return Vec::new(),
    };
    let declaration = |property: &str, value| Declaration {
        property: property.into(),
        value,
        important,
        property_id: PropertyId::from_name(property),
    };
    let reset = declaration("background", CssValue::Keyword("initial".into()));
    let named = LONGHANDS
        .iter()
        .zip(values)
        .filter(|(_, v)| *v != unnamed());
    let named = named.map(|(property, value)| declaration(property, value));
    std::iter::once(reset).chain(named).collect()
}
