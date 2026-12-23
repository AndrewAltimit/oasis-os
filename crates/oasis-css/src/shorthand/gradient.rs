//! Gradient parsing: linear, radial and conic ones, and the repeating
//! kind of each.

use crate::color::try_parse_color;
use crate::parser::{CssColor, CssValue, parse_value_list};
use crate::token_util::layers;
use crate::tokenizer::CssToken;
use crate::values::{
    ConicGradient, GradientDirection, GradientLength, GradientStop, LinearGradient, RadialGradient,
    RadialSize,
};

/// Parse the gradient function `name`, given with its tokens. `None` when
/// it is none, or is invalid.
pub(crate) fn parse_gradient(name: &str, tokens: &[CssToken]) -> Option<CssValue> {
    let name = name.to_ascii_lowercase();
    let (name, repeating) = match name.strip_prefix("repeating-") {
        Some(name) => (name, true),
        None => (&name[..], false),
    };
    Some(match name {
        "linear-gradient" => CssValue::Gradient(LinearGradient {
            repeating,
            ..parse_linear_gradient(tokens)?
        }),
        "radial-gradient" => CssValue::RadialGradient(RadialGradient {
            repeating,
            ..parse_radial_gradient(tokens)?
        }),
        "conic-gradient" => CssValue::ConicGradient(ConicGradient {
            repeating,
            ..parse_conic_gradient(tokens)?
        }),
        _ => return None,
    })
}

/// Parse the inner tokens of a `linear-gradient(...)` function call.
///
/// Supports:
/// - Directions: `to top`, `to right`, `to top left`, ...
/// - Angle values: `180deg`, `0.5turn`
/// - Color stops with up to two positions: `red 0%`, `#fff 5px 50%`, `blue`
pub fn parse_linear_gradient(inner_tokens: &[CssToken]) -> Option<LinearGradient> {
    let groups = argument_groups(inner_tokens);
    let (prelude, colors) = split_prelude(&groups)?;
    let direction = match prelude {
        [] => GradientDirection::ToBottom,
        [CssToken::Ident(to), sides @ ..] if to.eq_ignore_ascii_case("to") => to_side(sides)?,
        [angle] => GradientDirection::Angle(parse_angle(angle)?),
        _ => return None,
    };
    Some(LinearGradient {
        direction,
        stops: color_stops(colors, stop_position)?,
        repeating: false,
    })
}

/// The direction for the words after `to`.
fn to_side(sides: &[&CssToken]) -> Option<GradientDirection> {
    let (mut x, mut y) = (None, None);
    for side in sides {
        let CssToken::Ident(side) = side else {
            return None;
        };
        let (axis, end) = match &side.to_ascii_lowercase()[..] {
            "left" => (&mut x, false),
            "right" => (&mut x, true),
            "top" => (&mut y, false),
            "bottom" => (&mut y, true),
            _ => return None,
        };
        if axis.replace(end).is_some() {
            return None;
        }
    }
    Some(match (x, y) {
        (Some(right), Some(bottom)) => GradientDirection::ToCorner { right, bottom },
        (Some(false), None) => GradientDirection::ToLeft,
        (Some(true), None) => GradientDirection::ToRight,
        (None, Some(false)) => GradientDirection::ToTop,
        (None, Some(true)) => GradientDirection::ToBottom,
        (None, None) => return None,
    })
}

/// An angle in degrees.
fn parse_angle(token: &CssToken) -> Option<f32> {
    match token {
        CssToken::Dimension(v, unit) => Some(match &unit.to_ascii_lowercase()[..] {
            "deg" => *v,
            "rad" => v.to_degrees(),
            "turn" => v * 360.0,
            "grad" => v * 0.9,
            _ => return None,
        }),
        CssToken::Number(0.0) => Some(0.0),
        _ => None,
    }
}

/// Parse the inner tokens of a `radial-gradient(...)` function call: the
/// shape, the size and `at` a position, then the colour stops.
pub fn parse_radial_gradient(inner_tokens: &[CssToken]) -> Option<RadialGradient> {
    let groups = argument_groups(inner_tokens);
    let (prelude, colors) = split_prelude(&groups)?;
    let (prelude, center) = split_center(prelude)?;

    let (mut circle, mut size) = (None, None);
    let mut radii = Vec::new();
    for value in values_of(prelude) {
        let CssValue::Keyword(kw) = &value else {
            radii.push(gradient_length(&value)?);
            continue;
        };
        match &kw.to_ascii_lowercase()[..] {
            "circle" => circle = Some(true),
            "ellipse" => circle = Some(false),
            "closest-side" => size = Some(RadialSize::ClosestSide),
            "farthest-side" => size = Some(RadialSize::FarthestSide),
            "closest-corner" => size = Some(RadialSize::ClosestCorner),
            "farthest-corner" => size = Some(RadialSize::FarthestCorner),
            _ => return None,
        }
    }
    match radii[..] {
        [] => {},
        // One radius makes a circle, two make an ellipse.
        [r] if circle != Some(false) && size.is_none() => {
            circle = Some(true);
            size = Some(RadialSize::Explicit(r, r));
        },
        [x, y] if circle != Some(true) && size.is_none() => {
            size = Some(RadialSize::Explicit(x, y));
        },
        _ => return None,
    }
    Some(RadialGradient {
        shape_circle: circle.unwrap_or(false),
        size: size.unwrap_or_default(),
        center,
        stops: color_stops(colors, stop_position)?,
        repeating: false,
    })
}

/// Parse the inner tokens of a `conic-gradient(...)` function call.
pub fn parse_conic_gradient(inner_tokens: &[CssToken]) -> Option<ConicGradient> {
    let groups = argument_groups(inner_tokens);
    let (prelude, colors) = split_prelude(&groups)?;
    let (prelude, center) = split_center(prelude)?;
    let from = match prelude {
        [] => 0.0,
        [CssToken::Ident(from), angle] if from.eq_ignore_ascii_case("from") => parse_angle(angle)?,
        _ => return None,
    };
    let turn = |tokens: &[&CssToken]| match tokens {
        [CssToken::Percentage(p), rest @ ..] => {
            Some((GradientLength::fraction(p / 100.0), rest.len()))
        },
        [angle, rest @ ..] => {
            let fraction = parse_angle(angle)? / 360.0;
            Some((GradientLength::fraction(fraction), rest.len()))
        },
        [] => None,
    };
    Some(ConicGradient {
        from,
        center,
        stops: color_stops(colors, turn)?,
        repeating: false,
    })
}

type Group<'a> = Vec<&'a CssToken>;

/// What comes before the colour stops (nothing, if the first argument is
/// one), without a colour space to blend in: colours blend in sRGB.
fn split_prelude<'a, 'b>(groups: &'b [Group<'a>]) -> Option<(&'b [&'a CssToken], &'b [Group<'a>])> {
    let (first, rest) = groups.split_first()?;
    if parse_gradient_stop(first).is_some() {
        return Some((&[], groups));
    }
    let is = |t: &CssToken, word: &str| matches!(t, CssToken::Ident(id) if id.eq_ignore_ascii_case(word));
    let mut prelude = &first[..];
    if let Some(at) = prelude.iter().position(|t| is(t, "in")) {
        // `in <space> [<which> hue]`, first or last.
        let hue = prelude.iter().position(|t| is(t, "hue"));
        let end = hue.unwrap_or(at + 1) + 1;
        prelude = match (at, prelude.get(end..)) {
            (0, after) => after.unwrap_or_default(),
            (_, None | Some([])) => &prelude[..at],
            _ => return None,
        };
    }
    Some((prelude, rest))
}

/// Split `at <position>` off the end; the middle without it.
fn split_center<'a, 'b>(
    prelude: &'b [&'a CssToken],
) -> Option<(&'b [&'a CssToken], (GradientLength, GradientLength))> {
    let at = prelude
        .iter()
        .position(|t| matches!(t, CssToken::Ident(id) if id.eq_ignore_ascii_case("at")));
    let Some(at) = at else {
        let middle = GradientLength::fraction(0.5);
        return Some((prelude, (middle, middle)));
    };
    let position = CssValue::Multiple(values_of(&prelude[at + 1..]));
    if position == CssValue::Multiple(Vec::new()) {
        return None;
    }
    let axes = |font_size| {
        let p = crate::values::ComputedStyle::resolve_bg_position(&position, font_size);
        let axis = |v: f32, is_px: bool, px: f32| if is_px { (0.0, v) } else { (v, px) };
        [
            axis(p.x, p.x_is_px, p.offset.0),
            axis(p.y, p.y_is_px, p.offset.1),
        ]
    };
    let ([x, y], [x_em, y_em]) = (axes(0.0), axes(1.0));
    let length = |(fraction, px): (f32, f32), (_, with_em): (f32, f32)| GradientLength {
        fraction,
        px,
        em: with_em - px,
        rem: 0.0,
    };
    Some((&prelude[..at], (length(x, x_em), length(y, y_em))))
}

fn values_of(tokens: &[&CssToken]) -> Vec<CssValue> {
    let tokens: Vec<CssToken> = tokens.iter().map(|t| (*t).clone()).collect();
    parse_value_list(&tokens)
}

/// A length or percentage that does not depend on the element yet.
fn gradient_length(value: &CssValue) -> Option<GradientLength> {
    use crate::parser::LengthUnit;
    use crate::values::resolve::{resolve_calc, resolve_length};
    let mut out = GradientLength::default();
    match value {
        CssValue::Percentage(p) => out.fraction = p / 100.0,
        CssValue::Number(0.0) => {},
        CssValue::Length(v, LengthUnit::Rem) => out.rem = *v,
        CssValue::Length(..) => {
            out.px = resolve_length(value, 0.0);
            out.em = resolve_length(value, 1.0) - out.px;
        },
        CssValue::Calc(expr) => {
            // (It is linear in both.)
            let of = |font_size, base| resolve_calc(expr, font_size, Some(base));
            out.px = of(0.0, 0.0)?;
            out.em = of(1.0, 0.0)? - out.px;
            out.fraction = (of(0.0, 100.0)? - out.px) / 100.0;
        },
        _ => return None,
    }
    Some(out)
}

/// The comma-separated arguments of a gradient, without white space and
/// empty ones.
fn argument_groups(tokens: &[CssToken]) -> Vec<Group<'_>> {
    // Without the function token and the closing parenthesis.
    let args = match tokens.first() {
        Some(CssToken::Function(_)) => &tokens[1..],
        _ => tokens,
    };
    let args = match args.last() {
        Some(CssToken::CloseParen) => &args[..args.len() - 1],
        _ => args,
    };
    let word = |t: &&CssToken| !matches!(t, CssToken::Whitespace);
    layers(args)
        .map(|arg| arg.iter().filter(word).collect::<Vec<_>>())
        .filter(|group| !group.is_empty())
        .collect()
}

/// Reads a position off the start of the tokens; with it comes how many
/// are left.
type ReadPosition = fn(&[&CssToken]) -> Option<(GradientLength, usize)>;

/// The color stops of a gradient, each with a position (CSS Images 3,
/// section 3.4.3). Those without one share out the space between their
/// neighbours evenly. A position alone (a hint where the middle of the
/// blend is) is skipped.
fn color_stops(groups: &[Group<'_>], read: ReadPosition) -> Option<Vec<GradientStop>> {
    let mut stops: Vec<(CssColor, Option<GradientLength>)> = Vec::new();
    for group in groups {
        if read(group).is_some_and(|(_, rest)| rest == 0) {
            continue;
        }
        let (color, mut rest) = parse_gradient_stop(group)?;
        // A second position is the end of a stretch of the colour.
        let mut position = None;
        for n in 0..2 {
            let Some((p, left)) = read(rest) else {
                break;
            };
            rest = &rest[rest.len() - left..];
            if n == 1 {
                stops.push((color, position));
            }
            position = Some(p);
        }
        stops.push((color, position));
    }
    if stops.len() < 2 {
        return None;
    }
    stops[0].1.get_or_insert_default();
    let last = stops.len() - 1;
    let end = GradientLength::fraction(1.0);
    stops[last].1.get_or_insert(end);

    let mut out: Vec<GradientStop> = Vec::with_capacity(stops.len());
    let mut before = GradientLength::default();
    // The next stop with a position.
    let mut next = 0;
    for i in 0..stops.len() {
        let (c, position) = stops[i];
        let position = position.unwrap_or_else(|| {
            // One of the steps from `before` to the next with a position.
            if next < i {
                next = (i..stops.len())
                    .find(|&n| stops[n].1.is_some())
                    .unwrap_or(last);
            }
            let ahead = stops[next].1.unwrap_or(end);
            let steps = (next - i + 1) as f32;
            let step = |from: f32, to: f32| from + (to - from) / steps;
            GradientLength {
                fraction: step(before.fraction, ahead.fraction),
                px: step(before.px, ahead.px),
                em: step(before.em, ahead.em),
                rem: step(before.rem, ahead.rem),
            }
        });
        before = position;
        out.push(GradientStop {
            color: oasis_types::backend::Color::rgba(c.r, c.g, c.b, c.a),
            position: position.fraction,
            px: position.px,
            em: position.em,
            rem: position.rem,
        });
    }
    Some(out)
}

/// The position of a stop of a linear or radial gradient.
fn stop_position(tokens: &[&CssToken]) -> Option<(GradientLength, usize)> {
    let end = value_len(tokens);
    let value = values_of(&tokens[..end]).pop()?;
    Some((gradient_length(&value)?, tokens.len() - end))
}

/// How many tokens the first value is: one, or a function call.
fn value_len(tokens: &[&CssToken]) -> usize {
    let mut depth = 0i32;
    let end = tokens.iter().position(|t| {
        match t {
            CssToken::Function(_) | CssToken::OpenParen => depth += 1,
            CssToken::CloseParen => depth -= 1,
            _ => {},
        }
        depth <= 0
    });
    end.map_or(tokens.len(), |i| i + 1)
}

/// A color, and what comes after it.
fn parse_gradient_stop<'a, 'b>(
    group: &'b [&'a CssToken],
) -> Option<(CssColor, &'b [&'a CssToken])> {
    let (color, rest) = group.split_at(value_len(group));
    let color: Vec<CssToken> = color.iter().map(|t| (*t).clone()).collect();
    Some((try_parse_color(&color)?, rest))
}
