//! Free-function parsers for the value tokens that `apply_declaration`
//! consumes — time/timing/iteration counts, `transform`, `clip-path`,
//! `filter`, `grid-template-areas`, font families, and counter directives.
//!
//! Pure value-to-typed-enum converters; no `ComputedStyle` access.

use super::super::resolve::{as_keyword, resolve_color_or_current_with_scheme, resolve_length};
use super::super::types::{
    AnimationDirection, AnimationFillMode, AnimationPlayState, BackgroundBox, BackgroundImage,
    BackgroundRepeat, BackgroundSize, BlendMode, BoxShadow, FontFamily, FontFamilyName,
    JustifySelf, OverscrollBehavior, TimingFunction,
};
use crate::parser::CssValue;
use oasis_types::backend::Color;

/// Parse a CSS time value (e.g. `0.3s`, `200ms`) into milliseconds.
pub(super) fn parse_time(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(rest) = s.strip_suffix("ms") {
        rest.parse::<f32>().ok()
    } else if let Some(rest) = s.strip_suffix('s') {
        rest.parse::<f32>().ok().map(|v| v * 1000.0)
    } else {
        // Try bare number as seconds.
        s.parse::<f32>().ok().map(|v| v * 1000.0)
    }
}

/// Parse a CSS timing-function keyword.
pub(super) fn parse_timing_function(s: &str) -> Option<TimingFunction> {
    match s {
        "linear" => Some(TimingFunction::Linear),
        "ease" => Some(TimingFunction::Ease),
        "ease-in" => Some(TimingFunction::EaseIn),
        "ease-out" => Some(TimingFunction::EaseOut),
        "ease-in-out" => Some(TimingFunction::EaseInOut),
        _ => None,
    }
}

/// Parse a CSS `animation-iteration-count` value.
pub(super) fn parse_iteration_count(s: &str) -> f32 {
    if s == "infinite" {
        f32::INFINITY
    } else {
        s.parse::<f32>().unwrap_or(1.0)
    }
}

pub(super) fn string_or_keyword(value: &CssValue) -> Option<String> {
    match value {
        CssValue::String(s) => Some(s.clone()),
        CssValue::Keyword(k) => Some(k.clone()),
        _ => None,
    }
}

pub(super) fn parse_overscroll(value: &CssValue) -> Option<OverscrollBehavior> {
    match as_keyword(value)? {
        "contain" => Some(OverscrollBehavior::Contain),
        "none" => Some(OverscrollBehavior::None),
        "auto" => Some(OverscrollBehavior::Auto),
        _ => None,
    }
}

pub(super) fn parse_blend_mode(s: &str) -> Option<BlendMode> {
    Some(match s {
        "normal" => BlendMode::Normal,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

/// The first value of a `background-*` list, and the others. `None` when
/// `parse` does not know one of them: the declaration is invalid.
pub(super) fn background_list<T>(
    value: &CssValue,
    parse: impl Fn(&CssValue) -> Option<T>,
) -> Option<(T, Vec<T>)> {
    let CssValue::Layers(values) = value else {
        return Some((parse(value)?, Vec::new()));
    };
    let (first, more) = values.split_first()?;
    let more = more.iter().map(&parse).collect::<Option<Vec<_>>>()?;
    Some((parse(first)?, more))
}

/// Most shadows of a box that are kept.
pub(super) const MAX_BOX_SHADOWS: usize = 16;

/// One `box-shadow`: two to four lengths next to each other, with a colour
/// and `inset` before or after them.
pub(super) fn box_shadow(
    value: &CssValue,
    font_size: f32,
    current: Color,
    is_dark: bool,
) -> Option<BoxShadow> {
    let CssValue::Multiple(parts) = value else {
        return None;
    };
    let is_length = |v: &CssValue| match v {
        CssValue::Length(..) | CssValue::Calc(_) => true,
        CssValue::Number(n) => *n == 0.0,
        _ => false,
    };
    let start = parts.iter().position(is_length)?;
    let lengths: Vec<f32> = parts[start..]
        .iter()
        .take_while(|v| is_length(v))
        .map(|v| resolve_length(v, font_size))
        .collect();
    let (mut color, mut inset) = (None, false);
    for part in parts[..start].iter().chain(&parts[start + lengths.len()..]) {
        if as_keyword(part) == Some("inset") && !inset {
            inset = true;
        } else if color.is_none() {
            let named = resolve_color_or_current_with_scheme(part, current, is_dark);
            color = Some(named?);
        } else {
            return None;
        }
    }
    let (&[offset_x, offset_y], rest) = lengths.split_first_chunk::<2>()?;
    let (blur, spread) = match rest {
        [] => (0.0, 0.0),
        [blur] => (*blur, 0.0),
        [blur, spread] => (*blur, *spread),
        _ => return None,
    };
    (blur >= 0.0).then(|| BoxShadow {
        offset_x,
        offset_y,
        blur,
        spread,
        color: color.unwrap_or(current),
        inset,
    })
}

/// The image of one background (or mask) layer.
pub(super) fn background_image(value: &CssValue) -> Option<BackgroundImage> {
    Some(match value {
        CssValue::Url(url) => BackgroundImage::Url(url.clone()),
        CssValue::Gradient(g) => BackgroundImage::Gradient(g.clone()),
        CssValue::RadialGradient(g) => BackgroundImage::RadialGradient(Box::new(g.clone())),
        CssValue::ConicGradient(g) => BackgroundImage::ConicGradient(Box::new(g.clone())),
        _ if as_keyword(value) == Some("none") => BackgroundImage::None,
        _ => return None,
    })
}

/// The `background-size` of one layer.
pub(super) fn background_size(value: &CssValue, font_size: f32) -> Option<BackgroundSize> {
    let side = |v| super::super::ComputedStyle::resolve_bg_size_component(v, font_size);
    Some(match value {
        CssValue::Keyword(kw) => match kw.as_str() {
            "cover" => BackgroundSize::Cover,
            "contain" => BackgroundSize::Contain,
            "auto" => BackgroundSize::Auto,
            _ => return None,
        },
        CssValue::Multiple(sides) => {
            BackgroundSize::Explicit(side(sides.first()?), sides.get(1).and_then(side))
        },
        one => BackgroundSize::Explicit(side(one), None),
    })
}

/// The `background-repeat` of one layer.
pub(super) fn background_repeat(value: &CssValue) -> Option<BackgroundRepeat> {
    let axis = |v: &CssValue| match as_keyword(v)? {
        // (`round` and `space` repeat as they are.)
        "repeat" | "round" | "space" => Some((true, true)),
        "no-repeat" => Some((false, false)),
        "repeat-x" => Some((true, false)),
        "repeat-y" => Some((false, true)),
        _ => None,
    };
    let both = match value {
        CssValue::Multiple(vs) => match &vs[..] {
            [x, y] => (axis(x)?.0, axis(y)?.1),
            _ => return None,
        },
        one => axis(one)?,
    };
    Some(match both {
        (true, true) => BackgroundRepeat::Repeat,
        (true, false) => BackgroundRepeat::RepeatX,
        (false, true) => BackgroundRepeat::RepeatY,
        (false, false) => BackgroundRepeat::NoRepeat,
    })
}

/// The radius of a corner: px, or a percentage as a negative number.
pub(super) fn corner_radius(value: &CssValue, font_size: f32) -> f32 {
    match value {
        CssValue::Percentage(p) => -p.max(0.0),
        _ => resolve_length(value, font_size).max(0.0),
    }
}

pub(super) fn parse_background_box(s: &str) -> Option<BackgroundBox> {
    Some(match s {
        "border-box" => BackgroundBox::BorderBox,
        "padding-box" => BackgroundBox::PaddingBox,
        "content-box" => BackgroundBox::ContentBox,
        "text" => BackgroundBox::Text,
        _ => return None,
    })
}

pub(super) fn parse_justify_self(s: &str) -> Option<JustifySelf> {
    Some(match s {
        "auto" => JustifySelf::Auto,
        "start" => JustifySelf::Start,
        "end" => JustifySelf::End,
        "center" => JustifySelf::Center,
        "stretch" => JustifySelf::Stretch,
        "flex-start" => JustifySelf::FlexStart,
        "flex-end" => JustifySelf::FlexEnd,
        _ => return None,
    })
}

/// Parse a CSS `animation-direction` keyword.
pub(super) fn parse_animation_direction(s: &str) -> Option<AnimationDirection> {
    match s {
        "normal" => Some(AnimationDirection::Normal),
        "reverse" => Some(AnimationDirection::Reverse),
        "alternate" => Some(AnimationDirection::Alternate),
        "alternate-reverse" => Some(AnimationDirection::AlternateReverse),
        _ => None,
    }
}

/// Parse a CSS `animation-fill-mode` keyword.
pub(super) fn parse_animation_fill_mode(s: &str) -> Option<AnimationFillMode> {
    match s {
        "none" => Some(AnimationFillMode::None),
        "forwards" => Some(AnimationFillMode::Forwards),
        "backwards" => Some(AnimationFillMode::Backwards),
        "both" => Some(AnimationFillMode::Both),
        _ => None,
    }
}

/// Parse a CSS `animation-play-state` keyword.
pub(super) fn parse_animation_play_state(s: &str) -> Option<AnimationPlayState> {
    match s {
        "running" => Some(AnimationPlayState::Running),
        "paused" => Some(AnimationPlayState::Paused),
        _ => None,
    }
}

/// Parse a CSS `transform` value into a list of [`TransformFunction`]s.
///
/// Supports: `translate(x, y)`, `translateX(x)`, `translateY(y)`,
/// `scale(s)`, `scale(sx, sy)`, `scaleX(sx)`, `scaleY(sy)`,
/// `rotate(angle)`, and `none`.
///
/// Multiple functions can be chained: `translate(10px, 0) scale(1.5)`.
pub(super) fn parse_transform(
    value: &CssValue,
    parent_font_size: f32,
) -> Vec<super::super::types::TransformFunction> {
    use super::super::types::TransformFunction;

    let raw = match value {
        CssValue::Keyword(s) if s == "none" => return Vec::new(),
        CssValue::Keyword(s) | CssValue::String(s) => s.clone(),
        _ => return Vec::new(),
    };

    let mut result = Vec::new();
    let mut rest = raw.as_str();

    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        // Find function name and opening paren.
        let Some((func_name, args, after)) = split_function(rest) else {
            break;
        };
        let args_str = args;
        rest = after;

        // Parse comma-separated arguments.
        let args: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();

        match func_name {
            "translate" | "translateX" | "translatex" | "translateY" | "translatey" => {
                let first = length_or_percent(args.first().copied(), parent_font_size);
                let (x, y) = match func_name.as_bytes().last() {
                    Some(b'X' | b'x') => (first, (0.0, 0.0)),
                    Some(b'Y' | b'y') => ((0.0, 0.0), first),
                    _ => (
                        first,
                        length_or_percent(args.get(1).copied(), parent_font_size),
                    ),
                };
                push_translate(&mut result, x, y, 0.0);
            },
            "scale" => {
                let sx = args
                    .first()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                let sy = args
                    .get(1)
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(sx);
                result.push(TransformFunction::Scale(sx, sy));
            },
            "scaleX" | "scalex" => {
                let sx = args
                    .first()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                result.push(TransformFunction::Scale(sx, 1.0));
            },
            "scaleY" | "scaley" => {
                let sy = args
                    .first()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                result.push(TransformFunction::Scale(1.0, sy));
            },
            "rotate" => {
                let angle = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::Rotate(angle));
            },
            "skew" => {
                let ax = parse_angle(args.first().copied().unwrap_or("0"));
                let ay = parse_angle(args.get(1).copied().unwrap_or("0"));
                result.push(TransformFunction::Skew(ax, ay));
            },
            "skewX" | "skewx" => {
                let ax = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::Skew(ax, 0.0));
            },
            "skewY" | "skewy" => {
                let ay = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::Skew(0.0, ay));
            },
            "matrix" if args.len() >= 6 => {
                let a = args[0].parse::<f32>().unwrap_or(1.0);
                let b = args[1].parse::<f32>().unwrap_or(0.0);
                let c = args[2].parse::<f32>().unwrap_or(0.0);
                let d = args[3].parse::<f32>().unwrap_or(1.0);
                let e = args[4].parse::<f32>().unwrap_or(0.0);
                let f = args[5].parse::<f32>().unwrap_or(0.0);
                result.push(TransformFunction::Matrix(a, b, c, d, e, f));
            },
            "translate3d" => {
                let at = |i: usize| length_or_percent(args.get(i).copied(), parent_font_size);
                push_translate(&mut result, at(0), at(1), at(2).0);
            },
            "translateZ" | "translatez" => {
                let z = length_or_percent(args.first().copied(), parent_font_size).0;
                result.push(TransformFunction::TranslateZ(z));
            },
            "scale3d" => {
                let sx = args
                    .first()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                let sy = args
                    .get(1)
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                let sz = args
                    .get(2)
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                result.push(TransformFunction::Scale3d(sx, sy, sz));
            },
            "scaleZ" | "scalez" => {
                let sz = args
                    .first()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1.0);
                result.push(TransformFunction::ScaleZ(sz));
            },
            "rotateX" | "rotatex" => {
                let angle = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::RotateX(angle));
            },
            "rotateY" | "rotatey" => {
                let angle = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::RotateY(angle));
            },
            "rotateZ" | "rotatez" => {
                let angle = parse_angle(args.first().copied().unwrap_or("0"));
                result.push(TransformFunction::RotateZ(angle));
            },
            "rotate3d" if args.len() >= 4 => {
                let x = args[0].parse::<f32>().unwrap_or(0.0);
                let y = args[1].parse::<f32>().unwrap_or(0.0);
                let z = args[2].parse::<f32>().unwrap_or(0.0);
                let angle = parse_angle(args[3]);
                result.push(TransformFunction::Rotate3d(x, y, z, angle));
            },
            "matrix3d" if args.len() >= 16 => {
                let mut m = [0.0f32; 16];
                for (i, slot) in m.iter_mut().enumerate() {
                    *slot = args[i].parse::<f32>().unwrap_or(0.0);
                }
                result.push(TransformFunction::Matrix3d(m));
            },
            "perspective" => {
                let d = length_or_percent(args.first().copied(), parent_font_size).0;
                if d > 0.0 {
                    result.push(TransformFunction::Perspective(d));
                }
            },
            _ => {},
        }
    }

    fn parse_angle(s: &str) -> f32 {
        let s = s.trim();
        if let Some(deg) = s.strip_suffix("deg") {
            deg.trim().parse::<f32>().unwrap_or(0.0)
        } else if let Some(rad) = s.strip_suffix("rad") {
            rad.trim().parse::<f32>().unwrap_or(0.0).to_degrees()
        } else if let Some(turn) = s.strip_suffix("turn") {
            turn.trim().parse::<f32>().unwrap_or(0.0) * 360.0
        } else {
            // Bare number treated as degrees.
            s.parse::<f32>().unwrap_or(0.0)
        }
    }

    result
}

/// Split `name(args) rest` off the front of a function list.
fn split_function(list: &str) -> Option<(&str, &str, &str)> {
    let open = list.find('(')?;
    let mut depth = 0u32;
    for (i, c) in list.char_indices().skip_while(|&(i, _)| i < open) {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {},
        }
        if depth == 0 {
            return Some((
                list[..open].trim(),
                list[open + 1..i].trim(),
                &list[i + 1..],
            ));
        }
    }
    None
}

/// A `<length-percentage>` as pixels plus a fraction of the reference
/// size; zero when it is missing or malformed.
fn length_or_percent(text: Option<&str>, parent_font_size: f32) -> (f32, f32) {
    text.and_then(|t| parse_values(t).into_iter().next())
        .map_or((0.0, 0.0), |v| px_and_fraction(&v, parent_font_size))
}

pub(super) fn px_and_fraction(value: &CssValue, parent_font_size: f32) -> (f32, f32) {
    match value {
        CssValue::Percentage(p) => (0.0, p / 100.0),
        CssValue::Calc(expr) => {
            let of = |base| {
                super::super::resolve::resolve_calc(expr, parent_font_size, Some(base))
                    .unwrap_or(0.0)
            };
            let px = of(0.0);
            (px, (of(100.0) - px) / 100.0)
        },
        other => (resolve_length(other, parent_font_size), 0.0),
    }
}

fn parse_values(text: &str) -> Vec<CssValue> {
    crate::parser::parse_value_list(&crate::tokenizer::CssTokenizer::new(text).tokenize())
}

/// Append a translation by pixels plus fractions of the element's size.
fn push_translate(
    out: &mut Vec<super::super::types::TransformFunction>,
    x: (f32, f32),
    y: (f32, f32),
    z: f32,
) {
    use super::super::types::TransformFunction;
    if z == 0.0 {
        out.push(TransformFunction::Translate(x.0, y.0));
    } else {
        out.push(TransformFunction::Translate3d(x.0, y.0, z));
    }
    if x.1 != 0.0 || y.1 != 0.0 {
        out.push(TransformFunction::TranslatePercent(x.1, y.1));
    }
}

/// Parse a CSS `transform-origin` value.
pub(super) fn parse_transform_origin(
    value: &CssValue,
    parent_font_size: f32,
) -> super::super::types::TransformOrigin {
    use super::super::types::TransformOrigin;

    let (values, x, y) = parse_origin(value, parent_font_size);
    TransformOrigin {
        x: x.0,
        y: y.0,
        // The Z origin has no percentage form.
        z: values
            .get(2)
            .map_or(0.0, |v| resolve_length(v, parent_font_size)),
        x_pct: x.1,
        y_pct: y.1,
    }
}

/// Parse the horizontal and vertical part of `transform-origin` or
/// `perspective-origin`: pixels, or a fraction of the box. Also returns
/// the values themselves.
#[allow(clippy::type_complexity)]
fn parse_origin(
    value: &CssValue,
    parent_font_size: f32,
) -> (Vec<CssValue>, (f32, Option<f32>), (f32, Option<f32>)) {
    let mut values = match value {
        CssValue::Keyword(s) | CssValue::String(s) => parse_values(s),
        CssValue::Multiple(values) => values.clone(),
        other => vec![other.clone()],
    };
    let is = |v: Option<&CssValue>, a: &str, b: &str| matches!(v, Some(CssValue::Keyword(k)) if k == a || k == b);
    // `top left`, or `top` alone.
    if is(values.first(), "top", "bottom") {
        if values.len() == 1 {
            values.push(CssValue::Keyword("center".into()));
        }
        values.swap(0, 1);
    } else if is(values.get(1), "left", "right") {
        values.swap(0, 1);
    }
    let part = |v: Option<&CssValue>| match v {
        None => (0.0, Some(0.5)),
        Some(CssValue::Keyword(k)) => match k.as_str() {
            "left" | "top" => (0.0, Some(0.0)),
            "right" | "bottom" => (0.0, Some(1.0)),
            _ => (0.0, Some(0.5)),
        },
        Some(CssValue::Percentage(p)) => (0.0, Some(p / 100.0)),
        Some(v) => (resolve_length(v, parent_font_size), None),
    };
    let (x, y) = (part(values.first()), part(values.get(1)));
    (values, x, y)
}

/// Parse a CSS `perspective-origin` value into a structured
/// [`super::super::types::PerspectiveOrigin`]. Supports the same `keyword`,
/// `<percentage>`, `<length>`, and one/two-token forms as
/// `transform-origin`, but without a Z component.
pub(super) fn parse_perspective_origin(
    value: &CssValue,
    parent_font_size: f32,
) -> super::super::types::PerspectiveOrigin {
    use super::super::types::PerspectiveOrigin;

    let (_, x, y) = parse_origin(value, parent_font_size);
    PerspectiveOrigin {
        x: x.0,
        y: y.0,
        x_pct: x.1,
        y_pct: y.1,
    }
}

/// Parse a CSS `clip-path` value into a structured [`ClipPath`].
///
/// Accepts: `inset(top [right [bottom [left]]] [round radius])`,
/// `rect(t, r, b, l)`, `circle(r [at position])`,
/// `ellipse(rx ry [at position])` and
/// `polygon([evenodd,] x y, ...)`. Font-relative lengths are resolved
/// against `parent_font_size`; percentages become fractions (0..=1)
/// resolved against the border box at paint time.
///
/// Unsupported forms (`path()`, SVG `url(#id)`) return `None`.
///
/// [`ClipPath`]: super::super::types::ClipPath
pub(super) fn parse_clip_path(
    value: &CssValue,
    parent_font_size: f32,
) -> Option<super::super::types::ClipPath> {
    use super::super::types::{BorderRadius, ClipLength, ClipPath, ClipRadius, MAX_CLIP_POINTS};

    let raw = match value {
        CssValue::Keyword(s) | CssValue::String(s) => s.trim(),
        _ => return None,
    };
    let (func, args, _) = split_function(raw)?;

    let length = |v: &CssValue| -> Option<ClipLength> {
        let known = matches!(
            v,
            CssValue::Length(..)
                | CssValue::Percentage(_)
                | CssValue::Calc(_)
                | CssValue::Number(_)
        );
        known.then(|| match px_and_fraction(v, parent_font_size) {
            (px, 0.0) => ClipLength::Px(px),
            (0.0, fraction) => ClipLength::Frac(fraction),
            (px, fraction) => ClipLength::Sum(fraction, px),
        })
    };
    let radius = |v: &CssValue| match as_keyword(v) {
        Some("closest-side") => Some(ClipRadius::ClosestSide),
        Some("farthest-side") => Some(ClipRadius::FarthestSide),
        // (A negative radius is invalid.)
        _ => match length(v)? {
            ClipLength::Px(r) | ClipLength::Frac(r) if r < 0.0 => None,
            r => Some(ClipRadius::Length(r)),
        },
    };

    // What comes after `at` is the middle of the shape.
    let mut shape = parse_values(args);
    let middle = shape.iter().position(|v| as_keyword(v) == Some("at"));
    let middle = middle.map(|i| shape.split_off(i));
    let middle = match middle.as_deref() {
        None => (ClipLength::Frac(0.5), ClipLength::Frac(0.5)),
        Some(at) => {
            let position = CssValue::Multiple(at[1..].to_vec());
            let p = super::super::ComputedStyle::resolve_bg_position(&position, parent_font_size);
            let axis = |value: f32, is_px: bool, offset: f32| match (is_px, offset) {
                (true, _) => ClipLength::Px(value),
                (false, 0.0) => ClipLength::Frac(value),
                (false, px) => ClipLength::Sum(value, px),
            };
            (
                axis(p.x, p.x_is_px, p.offset.0),
                axis(p.y, p.y_is_px, p.offset.1),
            )
        },
    };

    match func {
        "inset" => {
            let round = shape.iter().position(|v| as_keyword(v) == Some("round"));
            let corners = round.map(|i| shape.split_off(i)).unwrap_or_default();
            // CSS shorthand: 1-4 values like margin/padding.
            let t = length(shape.first()?)?;
            let r = shape.get(1).map_or(Some(t), length)?;
            let b = shape.get(2).map_or(Some(t), length)?;
            let l = shape.get(3).map_or(Some(r), length)?;
            let corner = |i: usize| corners.get(i).map(|v| corner_radius(v, parent_font_size));
            let top_left = corner(1).unwrap_or(0.0);
            let top_right = corner(2).unwrap_or(top_left);
            Some(ClipPath::Inset {
                top: t,
                right: r,
                bottom: b,
                left: l,
                radius: BorderRadius {
                    top_left,
                    top_right,
                    bottom_right: corner(3).unwrap_or(top_left),
                    bottom_left: corner(4).unwrap_or(top_right),
                },
            })
        },
        "rect" => {
            // Legacy `rect(top, right, bottom, left)`. All values must be px
            // lengths or `auto`. Fractions not allowed here per CSS 2.1.
            let to_px = |v: Option<&CssValue>| -> Option<Option<f32>> {
                let v = v?;
                if as_keyword(v) == Some("auto") {
                    return Some(None);
                }
                match length(v)? {
                    ClipLength::Px(v) => Some(Some(v)),
                    _ => None,
                }
            };
            Some(ClipPath::Rect {
                top: to_px(shape.first())?,
                right: to_px(shape.get(1))?,
                bottom: to_px(shape.get(2))?,
                left: to_px(shape.get(3))?,
            })
        },
        "circle" => Some(ClipPath::Circle {
            cx: middle.0,
            cy: middle.1,
            r: shape
                .first()
                .map_or(Some(ClipRadius::ClosestSide), radius)?,
        }),
        "ellipse" => {
            let rx = shape
                .first()
                .map_or(Some(ClipRadius::ClosestSide), radius)?;
            Some(ClipPath::Ellipse {
                cx: middle.0,
                cy: middle.1,
                rx,
                ry: shape.get(1).map_or(Some(rx), radius)?,
            })
        },
        "polygon" => {
            let mut even_odd = false;
            if let Some(kw) = shape.first().and_then(as_keyword) {
                even_odd = kw == "evenodd";
                shape.remove(0);
            }
            let (pairs, []) = shape.as_chunks::<2>() else {
                return None;
            };
            if pairs.is_empty() || pairs.len() > MAX_CLIP_POINTS {
                return None;
            }
            let point = |p: &[CssValue; 2]| Some((length(&p[0])?, length(&p[1])?));
            Some(ClipPath::Polygon {
                points: pairs.iter().map(point).collect::<Option<_>>()?,
                even_odd,
            })
        },
        _ => None,
    }
}

/// Parse a CSS `filter` value into a list of [`FilterFunction`]s.
pub(super) fn parse_filter(value: &CssValue) -> Vec<super::super::types::FilterFunction> {
    use super::super::types::FilterFunction;

    let raw = match value {
        CssValue::Keyword(s) if s == "none" => return Vec::new(),
        CssValue::Keyword(s) | CssValue::String(s) => s.clone(),
        _ => return Vec::new(),
    };

    let mut result = Vec::new();
    let mut rest = raw.as_str();

    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some((func_name, args, after)) = split_function(rest) else {
            break;
        };
        let arg_str = args;
        rest = after;

        let val = if let Some(pct) = arg_str.strip_suffix('%') {
            pct.trim().parse::<f32>().unwrap_or(0.0) / 100.0
        } else if let Some(px) = arg_str.strip_suffix("px") {
            px.trim().parse::<f32>().unwrap_or(0.0)
        } else if let Some(deg) = arg_str.strip_suffix("deg") {
            deg.trim().parse::<f32>().unwrap_or(0.0)
        } else if let Some(rad) = arg_str.strip_suffix("rad") {
            rad.trim().parse::<f32>().unwrap_or(0.0).to_degrees()
        } else {
            arg_str.parse::<f32>().unwrap_or(0.0)
        };

        let f = match func_name {
            "blur" => FilterFunction::Blur(val),
            "brightness" => FilterFunction::Brightness(val),
            "contrast" => FilterFunction::Contrast(val),
            "grayscale" => FilterFunction::Grayscale(val),
            "invert" => FilterFunction::Invert(val),
            "opacity" => FilterFunction::Opacity(val),
            "saturate" => FilterFunction::Saturate(val),
            "sepia" => FilterFunction::Sepia(val),
            "hue-rotate" => FilterFunction::HueRotate(val),
            _ => continue,
        };
        result.push(f);
    }

    result
}

/// Parse `grid-template-areas` value.
pub(super) fn parse_grid_template_areas(value: &CssValue) -> Vec<Vec<String>> {
    let raw = match value {
        CssValue::Keyword(s) if s == "none" => return Vec::new(),
        CssValue::Keyword(s) | CssValue::String(s) => s.clone(),
        _ => return Vec::new(),
    };

    let mut areas = Vec::new();
    // Each quoted row is separated by whitespace outside quotes.
    // For simplicity, split on '"' and take every other segment.
    let parts: Vec<&str> = raw.split('"').collect();
    for (i, part) in parts.iter().enumerate() {
        if i % 2 == 1 {
            // Inside quotes: split by whitespace.
            let row: Vec<String> = part.split_whitespace().map(String::from).collect();
            if !row.is_empty() {
                areas.push(row);
            }
        }
    }
    areas
}

/// Parse a `font-family` CSS value into a [`FontFamily`] stack.
///
/// Handles comma-separated lists of quoted names, unquoted multi-word
/// names, and generic family keywords:
///
/// ```css
/// font-family: "Open Sans", Helvetica, Arial, sans-serif;
/// ```
pub(super) fn parse_font_family_value(value: &CssValue) -> FontFamily {
    let names = match value {
        CssValue::Keyword(kw) => {
            // Single keyword — either a generic or a bare font name.
            return FontFamily::generic(keyword_to_family_name(kw));
        },
        CssValue::String(s) => {
            // Single quoted string — a named font.
            return FontFamily::stack(vec![FontFamilyName::Named(s.clone())]);
        },
        CssValue::Multiple(vs) => {
            // Comma-separated list. The parser may group tokens between
            // commas into sub-Multiple nodes, or present them flat
            // separated by Keyword(",") or simply as sequential items.
            // We collect all entries, splitting on commas.
            collect_font_family_names(vs)
        },
        _ => return FontFamily::default(),
    };
    if names.is_empty() {
        FontFamily::default()
    } else {
        FontFamily::stack(names)
    }
}

/// Map a single keyword to a [`FontFamilyName`].
fn keyword_to_family_name(kw: &str) -> FontFamilyName {
    match kw.to_ascii_lowercase().as_str() {
        "serif" => FontFamilyName::Serif,
        "sans-serif" => FontFamilyName::SansSerif,
        "monospace" => FontFamilyName::Monospace,
        "cursive" => FontFamilyName::Cursive,
        "fantasy" => FontFamilyName::Fantasy,
        "system-ui" => FontFamilyName::SystemUi,
        other => FontFamilyName::Named(other.to_string()),
    }
}

/// Walk a flat list of [`CssValue`]s (from a comma-separated font-family
/// declaration) and produce an ordered list of [`FontFamilyName`]s.
fn collect_font_family_names(values: &[CssValue]) -> Vec<FontFamilyName> {
    let mut result = Vec::new();
    let mut pending_idents: Vec<String> = Vec::new();

    for v in values {
        match v {
            CssValue::String(s) => {
                // Flush any accumulated bare idents as a single name.
                flush_pending_idents(&mut pending_idents, &mut result);
                result.push(FontFamilyName::Named(s.clone()));
            },
            CssValue::Keyword(kw) if kw == "," => {
                // Comma separator — flush accumulated idents.
                flush_pending_idents(&mut pending_idents, &mut result);
            },
            CssValue::Keyword(kw) => {
                // Bare ident — could be a multi-word name or a generic.
                pending_idents.push(kw.clone());
            },
            CssValue::Multiple(sub) => {
                // Nested grouping — recurse.
                flush_pending_idents(&mut pending_idents, &mut result);
                result.extend(collect_font_family_names(sub));
            },
            _ => {},
        }
    }
    flush_pending_idents(&mut pending_idents, &mut result);
    result
}

/// Flush accumulated bare ident tokens into a single font family name.
///
/// Multi-word unquoted names like `Trebuchet MS` come through as
/// separate Keyword tokens; this joins them with spaces.
fn flush_pending_idents(idents: &mut Vec<String>, result: &mut Vec<FontFamilyName>) {
    if idents.is_empty() {
        return;
    }
    let joined = idents.join(" ");
    idents.clear();
    result.push(keyword_to_family_name(&joined));
}
