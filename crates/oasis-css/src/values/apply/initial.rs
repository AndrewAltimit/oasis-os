//! `apply_initial` reset, transition/animation parsing, and inline-logical resolution.
//!
//! These methods live on `ComputedStyle` but are factored out from the
//! main `apply_declaration` dispatch so each concern (reset, shorthand
//! parsing, logical-property mapping) is browseable on its own.

use super::super::computed::ComputedStyle;
use super::super::resolve::{as_keyword, resolve_length};
use super::super::types::{
    Animation, AnimationDirection, AnimationFillMode, AnimationPlayState, Appearance,
    BackgroundPosition, ColorScheme, Cursor, GridLine, Isolation, ObjectFit, ObjectPosition,
    Overflow, PointerEvents, Resize, TextDecorationStyle, TextDirection, TimingFunction,
    TouchAction, Transition, UserSelect,
};
use crate::parser::CssValue;

use super::parsers::{
    parse_animation_direction, parse_animation_fill_mode, parse_animation_play_state, parse_time,
    parse_timing_function, px_and_fraction,
};

impl ComputedStyle {
    /// Parse a `transition` shorthand value into a [`Transition`].
    ///
    /// Format: `<property> <duration> [<timing>] [<delay>]`
    /// Example: `all 0.3s ease`, `color 200ms linear 50ms`
    pub(super) fn parse_transition(value: &CssValue) -> Option<Transition> {
        let raw = match value {
            CssValue::String(s) => s.clone(),
            CssValue::Keyword(s) => s.clone(),
            CssValue::Multiple(vs) => {
                let mut parts = Vec::new();
                for v in vs {
                    match v {
                        CssValue::Keyword(s) | CssValue::String(s) => {
                            parts.push(s.clone());
                        },
                        CssValue::Length(n, _) => parts.push(format!("{n}px")),
                        CssValue::Number(n) => parts.push(format!("{n}")),
                        _ => {},
                    }
                }
                parts.join(" ")
            },
            _ => return None,
        };

        let tokens: Vec<&str> = raw.split_whitespace().collect();
        if tokens.is_empty() {
            return None;
        }

        let property = tokens[0].to_string();
        let duration_ms = tokens.get(1).and_then(|s| parse_time(s)).unwrap_or(0.0);
        let mut timing = TimingFunction::Ease;
        let mut delay_ms = 0.0;

        if let Some(t) = tokens.get(2) {
            if let Some(tf) = parse_timing_function(t) {
                timing = tf;
                if let Some(d) = tokens.get(3) {
                    delay_ms = parse_time(d).unwrap_or(0.0);
                }
            } else {
                // Not a timing function keyword, try as delay.
                delay_ms = parse_time(t).unwrap_or(0.0);
            }
        }

        Some(Transition {
            property,
            duration_ms,
            timing,
            delay_ms,
        })
    }

    /// Parse an `animation` shorthand value into an [`Animation`].
    ///
    /// Format: `<name> <duration> [<timing>] [<delay>] [<iteration-count>]
    ///          [<direction>] [<fill-mode>] [<play-state>]`
    /// Example: `spin 2s linear infinite`
    pub(super) fn parse_animation(value: &CssValue) -> Option<Animation> {
        let raw = match value {
            CssValue::String(s) => s.clone(),
            CssValue::Keyword(s) => s.clone(),
            CssValue::Multiple(vs) => {
                let mut parts = Vec::new();
                for v in vs {
                    match v {
                        CssValue::Keyword(s) | CssValue::String(s) => {
                            parts.push(s.clone());
                        },
                        CssValue::Length(n, _) => parts.push(format!("{n}px")),
                        CssValue::Number(n) => parts.push(format!("{n}")),
                        _ => {},
                    }
                }
                parts.join(" ")
            },
            _ => return None,
        };

        let tokens: Vec<&str> = raw.split_whitespace().collect();
        if tokens.is_empty() {
            return None;
        }

        let name = tokens[0].to_string();
        let duration_ms = tokens.get(1).and_then(|s| parse_time(s)).unwrap_or(0.0);
        let mut timing = TimingFunction::Ease;
        let mut delay_ms = 0.0;
        let mut iteration_count = 1.0_f32;
        let mut direction = AnimationDirection::Normal;
        let mut fill_mode = AnimationFillMode::None;
        let mut play_state = AnimationPlayState::Running;

        // Parse remaining tokens positionally, classifying each.
        let mut time_idx = 0; // track which time value we're on
        for &tok in tokens.iter().skip(2) {
            if let Some(tf) = parse_timing_function(tok) {
                timing = tf;
            } else if let Some(dir) = parse_animation_direction(tok) {
                direction = dir;
            } else if let Some(fm) = parse_animation_fill_mode(tok) {
                fill_mode = fm;
            } else if let Some(ps) = parse_animation_play_state(tok) {
                play_state = ps;
            } else if tok == "infinite" {
                iteration_count = f32::INFINITY;
            } else if let Ok(n) = tok.parse::<f32>() {
                iteration_count = n;
            } else if let Some(ms) = parse_time(tok)
                && time_idx == 0
            {
                delay_ms = ms;
                time_idx += 1;
            }
        }

        Some(Animation {
            name,
            duration_ms,
            timing,
            delay_ms,
            iteration_count,
            direction,
            fill_mode,
            play_state,
        })
    }

    /// Map an inline-axis logical property name to its physical
    /// equivalent based on `self.direction`. Returns `None` for
    /// non-logical properties (i.e. most properties — fast path).
    ///
    /// In LTR: `*-inline-start` → left, `*-inline-end` → right.
    /// In RTL: `*-inline-start` → right, `*-inline-end` → left.
    pub(super) fn resolve_inline_logical(&self, property: &str) -> Option<&'static str> {
        // Fast path: skip the table scan for properties that can't be
        // logical. The vast majority of properties don't contain "inline".
        if !property.contains("inline") {
            return None;
        }
        let is_rtl = self.direction == TextDirection::Rtl;

        // (logical_name, physical_ltr, physical_rtl)
        const MAP: &[(&str, &str, &str)] = &[
            ("margin-inline-start", "margin-left", "margin-right"),
            ("margin-inline-end", "margin-right", "margin-left"),
            ("padding-inline-start", "padding-left", "padding-right"),
            ("padding-inline-end", "padding-right", "padding-left"),
            ("inset-inline-start", "left", "right"),
            ("inset-inline-end", "right", "left"),
            (
                "border-inline-start-width",
                "border-left-width",
                "border-right-width",
            ),
            (
                "border-inline-end-width",
                "border-right-width",
                "border-left-width",
            ),
            (
                "border-inline-start-color",
                "border-left-color",
                "border-right-color",
            ),
            (
                "border-inline-end-color",
                "border-right-color",
                "border-left-color",
            ),
            (
                "border-inline-start-style",
                "border-left-style",
                "border-right-style",
            ),
            (
                "border-inline-end-style",
                "border-right-style",
                "border-left-style",
            ),
        ];
        for &(logical, ltr, rtl) in MAP {
            if property == logical {
                return Some(if is_rtl { rtl } else { ltr });
            }
        }
        None
    }

    /// Reset a single property to its CSS initial value.
    pub(super) fn apply_initial(&mut self, property: &str) {
        let initial = ComputedStyle::default();
        match property {
            "display" => {
                self.display = initial.display;
                self.webkit_box = false;
            },
            "visibility" => self.visibility = initial.visibility,
            "margin" | "margin-top" => self.margin_top = 0.0,
            "margin-right" => self.margin_right = 0.0,
            "margin-bottom" => self.margin_bottom = 0.0,
            "margin-left" => self.margin_left = 0.0,
            "padding" | "padding-top" => self.padding_top = 0.0,
            "padding-right" => self.padding_right = 0.0,
            "padding-bottom" => self.padding_bottom = 0.0,
            "padding-left" => self.padding_left = 0.0,
            "color" => self.color = initial.color,
            "background-color" => self.background_color = initial.background_color,
            // (What the `background` shorthand expands to starts with this.)
            "background" => {
                self.background_color = initial.background_color;
                self.background_image = initial.background_image;
                self.background_position = initial.background_position;
                self.background_size = initial.background_size;
                self.background_repeat = initial.background_repeat;
                self.background_origin = initial.background_origin;
                self.background_clip = initial.background_clip;
                self.more_backgrounds = None;
            },
            "font-size" => {
                self.font_size = initial.font_size;
                if let Some(factor) = self.line_height_factor {
                    self.line_height = factor * self.font_size;
                }
            },
            "font-weight" => self.font_weight = initial.font_weight,
            "font-style" => self.font_style = initial.font_style,
            "font-family" => self.font_family = initial.font_family,
            "text-align" => self.text_align = initial.text_align,
            "text-decoration" => self.text_decoration = initial.text_decoration,
            "text-transform" => self.text_transform = initial.text_transform,
            "white-space" => self.white_space = initial.white_space,
            "text-wrap" => self.text_wrap = initial.text_wrap,
            "line-height" => {
                self.line_height_factor = initial.line_height_factor;
                self.line_height = self.font_size * 1.5;
            },
            "float" => self.float = initial.float,
            "clear" => self.clear = initial.clear,
            "position" => self.position = initial.position,
            "overflow" => self.overflow = initial.overflow,
            "width" => self.width = initial.width,
            "height" => self.height = initial.height,
            "border-collapse" => self.border_collapse = initial.border_collapse,
            "outline" | "outline-width" => self.outline_width = initial.outline_width,
            "outline-color" => self.outline_color = initial.outline_color,
            "outline-style" => self.outline_style = initial.outline_style,
            "outline-offset" => self.outline_offset = initial.outline_offset,
            "transform" => self.transforms = Vec::new(),
            "transform-origin" => self.transform_origin = None,
            "filter" => self.filters = Vec::new(),
            "will-change" => self.will_change_promotes_layer = false,
            "tab-size" => self.tab_size = 8,
            "column-count" => self.column_count = 0,
            "column-width" => self.column_width = 0.0,
            "columns" => {
                self.column_count = 0;
                self.column_width = 0.0;
            },
            "grid-auto-flow" => {
                self.grid_auto_flow_column = false;
                self.grid_auto_flow_dense = false;
            },
            "grid-template-areas" => self.grid_template_areas = Vec::new(),
            "grid-template-columns" => self.grid_template_columns = initial.grid_template_columns,
            "grid-template-rows" => self.grid_template_rows = initial.grid_template_rows,
            "grid-column-start" => self.grid_column_start = GridLine::Auto,
            "grid-column-end" => self.grid_column_end = GridLine::Auto,
            "grid-row-start" => self.grid_row_start = GridLine::Auto,
            "grid-row-end" => self.grid_row_end = GridLine::Auto,
            "grid-column" => {
                self.grid_column_start = GridLine::Auto;
                self.grid_column_end = GridLine::Auto;
            },
            "grid-row" => {
                self.grid_row_start = GridLine::Auto;
                self.grid_row_end = GridLine::Auto;
            },
            "grid-area" => {
                self.grid_column_start = GridLine::Auto;
                self.grid_column_end = GridLine::Auto;
                self.grid_row_start = GridLine::Auto;
                self.grid_row_end = GridLine::Auto;
            },
            "object-fit" => self.object_fit = ObjectFit::Fill,
            "counter-reset" | "counter-increment" | "counter-set" => {
                self.apply_declaration(property, &CssValue::Keyword("none".into()), 0.0);
            },
            "grid-auto-rows" => self.grid_auto_rows = Vec::new(),
            "grid-auto-columns" => self.grid_auto_columns = Vec::new(),
            "table-layout" => self.table_layout_fixed = false,
            "animation" => self.animations = Vec::new(),
            "text-decoration-color" => self.text_decoration.color = None,
            "text-decoration-style" => self.text_decoration.style = TextDecorationStyle::Solid,
            "border-top-left-radius" => self.border_radius.top_left = 0.0,
            "border-top-right-radius" => self.border_radius.top_right = 0.0,
            "border-bottom-right-radius" => self.border_radius.bottom_right = 0.0,
            "border-bottom-left-radius" => self.border_radius.bottom_left = 0.0,
            "overflow-x" => self.overflow_x = Overflow::Visible,
            "overflow-y" => self.overflow_y = Overflow::Visible,
            "cursor" => self.cursor = Cursor::Auto,
            "pointer-events" => self.pointer_events = PointerEvents::Auto,
            "user-select" => self.user_select = UserSelect::Auto,
            "aspect-ratio" => self.aspect_ratio = None,
            "text-underline-offset" => self.text_underline_offset = 0.0,
            "direction" => self.direction = TextDirection::Ltr,
            "object-position" => self.object_position = ObjectPosition::default(),
            "appearance" | "-webkit-appearance" | "-moz-appearance" => {
                self.appearance = Appearance::Auto;
            },
            "-webkit-line-clamp" | "line-clamp" => self.line_clamp = 0,
            "accent-color" => self.accent_color = None,
            "-webkit-background-clip" => self.apply_initial("background-clip"),
            "caret-color" => self.caret_color = None,
            "color-scheme" => self.color_scheme = ColorScheme::Normal,
            "isolation" => self.isolation = Isolation::Auto,
            "resize" => self.resize = Resize::None,
            "touch-action" => self.touch_action = TouchAction::Auto,
            // Everything else the `inherit` tables know: copy the
            // default (initial) value (`border-top-width`, `opacity`, ...).
            _ => {
                if !self.inherit_non_inherited_from(property, &initial) {
                    self.inherit_property_from(property, &initial);
                }
            },
        }
    }

    /// Resolve a single background-size component (width or height).
    pub(super) fn resolve_bg_size_component(
        value: &CssValue,
        parent_font_size: f32,
    ) -> Option<f32> {
        match value {
            CssValue::Keyword(kw) if kw == "auto" => None,
            CssValue::Percentage(p) => Some(-*p), // negative = percentage
            _ => Some(resolve_length(value, parent_font_size)),
        }
    }

    /// Resolve a background-position value: one to four keywords, lengths
    /// and percentages (CSS Backgrounds 3, 2.6).
    pub(crate) fn resolve_bg_position(
        value: &CssValue,
        parent_font_size: f32,
    ) -> BackgroundPosition {
        /// Fraction of the free space, pixels.
        type Axis = (f32, f32);
        const CENTER: Axis = (0.5, 0.0);

        let values = match value {
            CssValue::Multiple(vs) => &vs[..],
            one => std::slice::from_ref(one),
        };
        let keyword = |v: &CssValue| as_keyword(v).map(str::to_ascii_lowercase);
        let amount = |v: &CssValue| {
            let (px, fraction) = px_and_fraction(v, parent_font_size);
            (fraction, px)
        };
        // An edge, and the distance to keep from it.
        let from_edge = |far: bool, (fraction, px): Axis| {
            if far {
                (1.0 - fraction, -px)
            } else {
                (fraction, px)
            }
        };
        let (mut x, mut y): (Option<Axis>, Option<Axis>) = (None, None);
        // (`center` and bare lengths go to the axis nothing else names.)
        let mut unnamed = Vec::new();
        let mut i = 0;
        while let Some(v) = values.get(i).filter(|_| i < 4) {
            i += 1;
            let Some(kw) = keyword(v) else {
                unnamed.push(amount(v));
                continue;
            };
            // With three or four values, a length after an edge is its
            // offset.
            let offset = values
                .get(i)
                .filter(|v| values.len() > 2 && keyword(v).is_none())
                .map(amount);
            match kw.as_str() {
                "left" | "right" => {
                    x = Some(from_edge(kw == "right", offset.unwrap_or_default()));
                },
                "top" | "bottom" => {
                    y = Some(from_edge(kw == "bottom", offset.unwrap_or_default()));
                },
                "center" => {
                    unnamed.push(CENTER);
                    continue;
                },
                _ => return BackgroundPosition::default(),
            }
            i += usize::from(offset.is_some());
        }
        let mut unnamed = unnamed.into_iter();
        let x = x.or_else(|| unnamed.next()).unwrap_or(CENTER);
        let y = y.or_else(|| unnamed.next()).unwrap_or(CENTER);
        // Pure lengths are kept as such.
        let (x_is_px, y_is_px) = (x.0 == 0.0 && x.1 != 0.0, y.0 == 0.0 && y.1 != 0.0);
        BackgroundPosition {
            x: if x_is_px { x.1 } else { x.0 },
            y: if y_is_px { y.1 } else { y.0 },
            x_is_px,
            y_is_px,
            offset: (
                if x_is_px { 0.0 } else { x.1 },
                if y_is_px { 0.0 } else { y.1 },
            ),
        }
    }

    /// Resolve an `object-position` value (same logic as background-position).
    pub(super) fn resolve_obj_position(value: &CssValue, parent_font_size: f32) -> ObjectPosition {
        let bp = Self::resolve_bg_position(value, parent_font_size);
        ObjectPosition {
            x: bp.x,
            y: bp.y,
            x_is_px: bp.x_is_px,
            y_is_px: bp.y_is_px,
        }
    }

    /// Return the more restrictive of two overflow values.
    ///
    /// Used to promote `self.overflow` when `overflow-x`/`overflow-y` are set
    /// independently, so scroll container detection (which checks `self.overflow`)
    /// still works.
    pub(super) fn more_restrictive(a: Overflow, b: Overflow) -> Overflow {
        fn rank(o: Overflow) -> u8 {
            match o {
                Overflow::Visible => 0,
                Overflow::Auto => 1,
                Overflow::Scroll => 2,
                Overflow::Hidden => 3,
            }
        }
        if rank(a) >= rank(b) { a } else { b }
    }
}
