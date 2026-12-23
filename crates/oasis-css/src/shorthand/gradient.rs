//! Gradient parsing: linear, repeating-linear, and radial.

use crate::color::try_parse_color;
use crate::parser::CssColor;
use crate::token_util::layers;
use crate::tokenizer::CssToken;

/// Parse the inner tokens of a `linear-gradient(...)` function call.
///
/// Supports:
/// - Direction keywords: `to top`, `to right`, `to bottom`, `to left`
/// - Angle values: `180deg`, `0.5turn`
/// - Color stops with up to two positions: `red 0%`, `#fff 5px 50%`, `blue`
pub fn parse_linear_gradient(inner_tokens: &[CssToken]) -> Option<crate::values::LinearGradient> {
    use crate::values::LinearGradient;

    // Skip the Function token and trailing CloseParen.
    let args = match inner_tokens.first() {
        Some(CssToken::Function(_)) => &inner_tokens[1..],
        _ => inner_tokens,
    };
    let args = match args.last() {
        Some(CssToken::CloseParen) => &args[..args.len() - 1],
        _ => args,
    };

    // Split by commas into argument groups.
    let groups = argument_groups(args);

    if groups.len() < 2 {
        return None;
    }

    // Try to parse direction from first group.
    let (direction, color_start) = parse_gradient_direction(&groups[0]);
    let color_groups = &groups[color_start..];

    if color_groups.len() < 2 {
        return None;
    }

    let stops = color_stops(color_groups)?;

    Some(LinearGradient {
        direction,
        stops,
        repeating: false,
    })
}

fn parse_gradient_direction(group: &[&CssToken]) -> (crate::values::GradientDirection, usize) {
    use crate::values::GradientDirection;

    // Check for "to <side>" keyword.
    if group.len() >= 2
        && let CssToken::Ident(first) = group[0]
        && first.eq_ignore_ascii_case("to")
        && let CssToken::Ident(side) = group[1]
    {
        let dir = match side.to_ascii_lowercase().as_str() {
            "top" => GradientDirection::ToTop,
            "right" => GradientDirection::ToRight,
            "bottom" => GradientDirection::ToBottom,
            "left" => GradientDirection::ToLeft,
            _ => return (GradientDirection::ToBottom, 0),
        };
        return (dir, 1); // skip first group (direction)
    }

    // Check for angle value (e.g. "180deg", "0.5turn").
    if group.len() == 1
        && let CssToken::Dimension(val, unit) = group[0]
    {
        let angle = match unit.to_ascii_lowercase().as_str() {
            "deg" => *val,
            "rad" => val * 180.0 / std::f32::consts::PI,
            "turn" => val * 360.0,
            "grad" => val * 0.9,
            _ => return (GradientDirection::ToBottom, 0),
        };
        return (GradientDirection::Angle(angle), 1);
    }

    // Default direction: to bottom.
    (GradientDirection::ToBottom, 0)
}

/// Parse `repeating-linear-gradient(...)` -- identical to linear but with
/// the `repeating` flag set.
pub fn parse_repeating_linear_gradient(
    inner_tokens: &[CssToken],
) -> Option<crate::values::LinearGradient> {
    let mut grad = parse_linear_gradient(inner_tokens)?;
    grad.repeating = true;
    Some(grad)
}

/// Parse the inner tokens of a `radial-gradient(...)` function call.
///
/// Supports:
/// - Shape keyword: `circle` or `ellipse` (default)
/// - Color stops with optional positions (reuses linear stop parsing)
///
/// The center is always 50% 50% (center of the element).
pub fn parse_radial_gradient(inner_tokens: &[CssToken]) -> Option<crate::values::RadialGradient> {
    use crate::values::RadialGradient;

    // Strip wrapping Function / CloseParen tokens.
    let args = match inner_tokens.first() {
        Some(CssToken::Function(_)) => &inner_tokens[1..],
        _ => inner_tokens,
    };
    let args = match args.last() {
        Some(CssToken::CloseParen) => &args[..args.len() - 1],
        _ => args,
    };

    // Split by commas into argument groups.
    let groups = argument_groups(args);

    if groups.len() < 2 {
        return None;
    }

    // Check if the first group is a shape keyword.
    let (shape_circle, color_start) = parse_radial_shape(&groups[0]);
    let color_groups = &groups[color_start..];

    if color_groups.len() < 2 {
        return None;
    }

    let stops = color_stops(color_groups)?;

    Some(RadialGradient {
        shape_circle,
        stops,
    })
}

/// Try to parse a radial gradient shape keyword from the first group.
/// Returns `(is_circle, groups_to_skip)`.
fn parse_radial_shape(group: &[&CssToken]) -> (bool, usize) {
    // Look for "circle" or "ellipse" keyword (possibly alongside
    // other keywords like "at center" which we ignore).
    for tok in group {
        if let CssToken::Ident(id) = tok {
            let lower = id.to_ascii_lowercase();
            if lower == "circle" {
                return (true, 1);
            }
            if lower == "ellipse" {
                return (false, 1);
            }
        }
    }
    // If the first group doesn't look like a color, it might be a
    // shape descriptor we don't fully parse (e.g. "closest-side").
    // Try treating it as a color; if it fails, skip it.
    if parse_gradient_stop(group).is_some() {
        return (false, 0); // default ellipse, first group is a color
    }
    (false, 1) // skip unrecognised shape descriptor
}

/// The comma-separated arguments of a gradient, without white space and
/// empty ones.
fn argument_groups(args: &[CssToken]) -> Vec<Vec<&CssToken>> {
    let word = |t: &&CssToken| !matches!(t, CssToken::Whitespace);
    layers(args)
        .map(|arg| arg.iter().filter(word).collect::<Vec<_>>())
        .filter(|group| !group.is_empty())
        .collect()
}

/// Where a stop is: a fraction of the gradient line, and px on top.
type StopPosition = (f32, f32);

/// The color stops of a gradient, each with a position (CSS Images 3,
/// section 3.4.3). Those without one share out the space between their
/// neighbours evenly. A position alone (a hint where the middle of the
/// blend is) is skipped.
fn color_stops(groups: &[Vec<&CssToken>]) -> Option<Vec<crate::values::GradientStop>> {
    let mut stops: Vec<(CssColor, Option<StopPosition>)> = Vec::new();
    for group in groups {
        if group.len() == 1 && stop_position(group[0]).is_some() {
            continue;
        }
        let (color, [first, second]) = parse_gradient_stop(group)?;
        stops.push((color, first));
        if second.is_some() {
            stops.push((color, second));
        }
    }
    if stops.len() < 2 {
        return None;
    }
    stops[0].1.get_or_insert((0.0, 0.0));
    let last = stops.len() - 1;
    stops[last].1.get_or_insert((1.0, 0.0));

    let mut out = Vec::with_capacity(stops.len());
    let mut before = (0.0, 0.0);
    for i in 0..stops.len() {
        let (c, position) = stops[i];
        let (position, px) = position.unwrap_or_else(|| {
            // One of the steps from `before` to the next with a position.
            let ahead = stops[i..]
                .iter()
                .zip(1..)
                .find_map(|(s, n)| Some((s.1?, n)));
            let ((position, px), steps) = ahead.unwrap_or(((1.0, 0.0), 1));
            let step = |from: f32, to: f32| from + (to - from) / steps as f32;
            (step(before.0, position), step(before.1, px))
        });
        before = (position, px);
        out.push(crate::values::GradientStop {
            color: oasis_types::backend::Color::rgba(c.r, c.g, c.b, c.a),
            position,
            px,
        });
    }
    Some(out)
}

fn stop_position(token: &CssToken) -> Option<StopPosition> {
    match token {
        CssToken::Percentage(p) => Some((*p / 100.0, 0.0)),
        CssToken::Dimension(v, unit) if unit.eq_ignore_ascii_case("px") => Some((0.0, *v)),
        CssToken::Number(0.0) => Some((0.0, 0.0)),
        _ => None,
    }
}

/// A color and up to two positions: the ends of a stretch of it.
fn parse_gradient_stop(group: &[&CssToken]) -> Option<(CssColor, [Option<StopPosition>; 2])> {
    // The color is one token or one function call.
    let mut depth = 0i32;
    let end = group.iter().position(|t| {
        match t {
            CssToken::Function(_) | CssToken::OpenParen => depth += 1,
            CssToken::CloseParen => depth -= 1,
            _ => {},
        }
        depth <= 0
    });
    let (color, rest) = group.split_at(end.map_or(group.len(), |i| i + 1));
    let color: Vec<CssToken> = color.iter().map(|t| (*t).clone()).collect();
    let mut positions = rest.iter().filter_map(|t| stop_position(t));
    let positions = [positions.next(), positions.next()];
    Some((try_parse_color(&color)?, positions))
}
