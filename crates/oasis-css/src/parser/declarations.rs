//! Declaration and value parsing for the CSS parser.
//!
//! Implements declaration list parsing, value token collection,
//! `!important` handling, and the [`parse_value_list`] free function.

use super::super::shorthand::expand_shorthands;
use super::super::shorthand::{parse_background, parse_gradient};
use super::super::tokenizer::{CssToken, CssTokenizer};
use super::CssParser;
use super::types::PropertyId;
use super::types::{CssValue, Declaration, LengthUnit};
use crate::color::{named_color, parse_hex_color, try_parse_color, try_parse_light_dark};
use crate::token_util::{
    absolute_unit, is_color_property, layers, parse_font_weight, parse_unit, tokens_to_css_text,
};

impl CssParser {
    // -- declarations ------------------------------------------------

    pub(super) fn parse_declaration_list(&mut self) -> Vec<Declaration> {
        let mut decls = Vec::new();
        loop {
            self.skip_whitespace();
            match self.peek() {
                CssToken::CloseBrace | CssToken::Eof => break,
                _ => {},
            }
            if let Some(decl) = self.try_parse_declaration() {
                decls.push(decl);
            } else {
                // Recovery: skip to next `;` or `}`.
                self.skip_to_semicolon_or_brace();
            }
        }
        decls
    }

    fn skip_to_semicolon_or_brace(&mut self) {
        loop {
            match self.peek() {
                CssToken::Semicolon => {
                    self.advance();
                    break;
                },
                CssToken::CloseBrace | CssToken::Eof => break,
                _ => {
                    self.advance();
                },
            }
        }
    }

    pub(super) fn try_parse_declaration(&mut self) -> Option<Declaration> {
        self.skip_whitespace();
        let property = match self.peek().clone() {
            CssToken::Ident(name) => {
                self.advance();
                name
            },
            _ => return None,
        };
        self.skip_whitespace();
        if !self.expect(&CssToken::Colon) {
            return None;
        }
        self.skip_whitespace();
        let raw_values = self.collect_value_tokens();
        let important = self.check_important(&raw_values);
        let values = if important {
            self.strip_important(raw_values)
        } else {
            raw_values
        };
        // Custom properties (--*) store value as raw CSS text, and their
        // names are case-sensitive (`--Foo` and `--foo` are distinct).
        let is_custom = property.starts_with("--");
        let value = if is_custom {
            CssValue::String(tokens_to_css_text(&values))
        } else if contains_var(&values) {
            // Substituted and re-parsed at computed-value time.
            CssValue::Unresolved(tokens_to_css_text(&values))
        } else {
            parse_property_value(&property, &values)
        };
        // Consume trailing semicolon if present.
        self.skip_whitespace();
        if self.peek() == &CssToken::Semicolon {
            self.advance();
        }
        let property = if is_custom {
            property
        } else {
            property.to_ascii_lowercase()
        };
        let property_id = PropertyId::from_name(&property);
        Some(Declaration {
            property,
            value,
            important,
            property_id,
        })
    }

    fn collect_value_tokens(&mut self) -> Vec<CssToken> {
        let mut toks = Vec::new();
        let mut paren_depth = 0u32;
        loop {
            match self.peek() {
                CssToken::Semicolon if paren_depth == 0 => break,
                CssToken::CloseBrace if paren_depth == 0 => break,
                CssToken::Eof => break,
                CssToken::OpenParen => {
                    paren_depth += 1;
                    toks.push(self.advance());
                },
                CssToken::CloseParen => {
                    paren_depth = paren_depth.saturating_sub(1);
                    toks.push(self.advance());
                },
                _ => {
                    toks.push(self.advance());
                },
            }
        }
        toks
    }

    fn check_important(&self, tokens: &[CssToken]) -> bool {
        // Look for `!` `important` at end (ignoring whitespace).
        let non_ws: Vec<_> = tokens
            .iter()
            .filter(|t| !matches!(t, CssToken::Whitespace))
            .collect();
        if non_ws.len() >= 2 {
            let last = non_ws[non_ws.len() - 1];
            let prev = non_ws[non_ws.len() - 2];
            if matches!(prev, CssToken::Delim('!'))
                && matches!(last, CssToken::Ident(s) if s.eq_ignore_ascii_case("important"))
            {
                return true;
            }
        }
        false
    }

    fn strip_important(&self, tokens: Vec<CssToken>) -> Vec<CssToken> {
        // Remove trailing `!important` (and any whitespace around it).
        let mut out = tokens;
        // Pop from end: ident("important"), whitespace?, delim('!'),
        // whitespace?.
        while matches!(out.last(), Some(CssToken::Whitespace)) {
            out.pop();
        }
        if matches!(
            out.last(),
            Some(CssToken::Ident(s)) if s.eq_ignore_ascii_case("important")
        ) {
            out.pop();
        }
        while matches!(out.last(), Some(CssToken::Whitespace)) {
            out.pop();
        }
        if matches!(out.last(), Some(CssToken::Delim('!'))) {
            out.pop();
        }
        while matches!(out.last(), Some(CssToken::Whitespace)) {
            out.pop();
        }
        out
    }
}

// -------------------------------------------------------------------
// Value parsing helpers
// -------------------------------------------------------------------

/// True if the token list references `var()` anywhere, including inside
/// other functions (`calc(var(--x) * 2)`, `rgb(var(--r), 0, 0)`).
fn contains_var(tokens: &[CssToken]) -> bool {
    tokens
        .iter()
        .any(|t| matches!(t, CssToken::Function(f) if f.eq_ignore_ascii_case("var")))
}

/// Parse a (var-free) declaration value for `property`.
fn parse_property_value(property: &str, tokens: &[CssToken]) -> CssValue {
    let prop_lower = property.to_ascii_lowercase();

    // Deferred light-dark() — store both colours for computed-value
    // time resolution against color-scheme.
    if is_color_property(&prop_lower)
        && let Some((light, dark)) = try_parse_light_dark(tokens)
    {
        return CssValue::LightDark(light, dark);
    }

    // Try colour-valued properties first.
    if is_color_property(&prop_lower)
        && let Some(color) = try_parse_color(tokens)
    {
        return CssValue::Color(color);
    }

    // font-weight keyword normalisation.
    if prop_lower == "font-weight" {
        return parse_font_weight(tokens);
    }

    if prop_lower == "background" {
        return parse_background(tokens);
    }
    if prop_lower == "content" {
        return crate::content::parse_content(tokens);
    }
    if is_layered_property(&prop_lower) {
        let mut each = layers(tokens).map(|layer| single_value(parse_value_list(layer)));
        return match (each.next(), each.next()) {
            (Some(first), Some(second)) => {
                CssValue::Layers([first, second].into_iter().chain(each).collect())
            },
            (first, _) => first.unwrap_or_else(|| single_value(Vec::new())),
        };
    }

    // Grid track lists and placements need `repeat()` / `minmax()`
    // nesting and the `/` separator, which the generic value-list
    // parser drops. Keep them as raw text for the grid parsers.
    if is_raw_text_grid_property(&prop_lower) || is_function_list_property(&prop_lower) {
        return CssValue::Keyword(tokens_to_css_text(tokens));
    }

    // The corners are round: the vertical radii after a `/` are left out.
    let tokens = match tokens.iter().position(|t| *t == CssToken::Slash) {
        Some(slash) if prop_lower == "border-radius" => &tokens[..slash],
        _ => tokens,
    };

    // Collect individual parsed values (skip whitespace separators).
    single_value(parse_value_list(tokens))
}

/// The values of a declaration (or of a layer in it) as one.
fn single_value(mut values: Vec<CssValue>) -> CssValue {
    match values.len() {
        0 => CssValue::Keyword(String::new()),
        1 => values.swap_remove(0),
        _ => CssValue::Multiple(values),
    }
}

/// Properties with a value for each background layer or shadow.
fn is_layered_property(prop: &str) -> bool {
    matches!(
        prop,
        "background-image"
            | "box-shadow"
            | "background-position"
            | "background-size"
            | "background-repeat"
            | "background-origin"
            | "background-clip"
            | "-webkit-background-clip"
    )
}

/// Re-parse a declaration whose `var()` references have been substituted
/// (see [`CssValue::Unresolved`]) and expand it exactly as the stylesheet
/// parser would, shorthands and logical properties included.
pub(crate) fn parse_substituted_declaration(property: &str, css_text: &str) -> Vec<Declaration> {
    let tokens = CssTokenizer::new(css_text).tokenize();
    let tokens: Vec<CssToken> = tokens
        .into_iter()
        .filter(|t| !matches!(t, CssToken::Eof))
        .collect();
    let value = parse_property_value(property, &tokens);
    expand_shorthands(vec![Declaration::new(property.to_string(), value, false)])
}

/// Grid properties whose values are stored as raw CSS text (see
/// `css::values::grid`).
fn is_raw_text_grid_property(prop: &str) -> bool {
    matches!(
        prop,
        "grid-template-columns"
            | "grid-template-rows"
            | "grid-template-areas"
            | "grid-template"
            | "grid-auto-columns"
            | "grid-auto-rows"
            | "grid-auto-flow"
            | "grid-column"
            | "grid-row"
            | "grid-column-start"
            | "grid-column-end"
            | "grid-row-start"
            | "grid-row-end"
            | "grid-area"
    )
}

/// Properties whose value is one or more functions the generic value-list
/// parser does not know: it would drop their arguments. Their parsers
/// (`values/apply/parsers.rs`) read the raw text.
fn is_function_list_property(prop: &str) -> bool {
    matches!(
        prop,
        "transform"
            | "filter"
            | "backdrop-filter"
            | "-webkit-backdrop-filter"
            | "clip-path"
            | "-webkit-clip-path"
    )
}

pub(crate) fn parse_value_list(tokens: &[CssToken]) -> Vec<CssValue> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            CssToken::Whitespace | CssToken::Comma => {
                i += 1;
            },
            CssToken::Dimension(n, u) => {
                if let Some(unit) = parse_unit(u) {
                    out.push(CssValue::Length(*n, unit));
                } else if let Some(px) = absolute_unit(u) {
                    out.push(CssValue::Length(*n * px, LengthUnit::Px));
                } else {
                    out.push(CssValue::Keyword(format!("{}{}", n, u)));
                }
                i += 1;
            },
            CssToken::Percentage(n) => {
                out.push(CssValue::Percentage(*n));
                i += 1;
            },
            CssToken::Number(n) => {
                // 0 is a valid length.
                out.push(CssValue::Number(*n));
                i += 1;
            },
            CssToken::Hash(h) => {
                if let Some(c) = parse_hex_color(h) {
                    out.push(CssValue::Color(c));
                } else {
                    out.push(CssValue::Keyword(format!("#{}", h)));
                }
                i += 1;
            },
            CssToken::Function(name) => {
                // Collect until matching `)`.
                let start = i;
                let mut depth = 1u32;
                i += 1;
                while i < tokens.len() && depth > 0 {
                    match &tokens[i] {
                        CssToken::OpenParen | CssToken::Function(_) => depth += 1,
                        CssToken::CloseParen => depth -= 1,
                        _ => {},
                    }
                    i += 1;
                }
                let inner = &tokens[start..i];
                if name.eq_ignore_ascii_case("var") {
                    // Parse var(--name) or var(--name, fallback).
                    let args = &inner[1..]; // skip Function token
                    let args = match args.last() {
                        Some(CssToken::CloseParen) => &args[..args.len() - 1],
                        _ => args,
                    };
                    let mut prop_name = None;
                    let mut comma_pos = None;
                    for (j, tok) in args.iter().enumerate() {
                        match tok {
                            CssToken::Ident(id) if prop_name.is_none() && id.starts_with("--") => {
                                prop_name = Some(id.clone());
                            },
                            CssToken::Comma if prop_name.is_some() && comma_pos.is_none() => {
                                comma_pos = Some(j);
                            },
                            _ => {},
                        }
                    }
                    if let Some(pname) = prop_name {
                        let fallback = comma_pos.map(|cp| tokens_to_css_text(&args[cp + 1..]));
                        out.push(CssValue::Var(pname, fallback));
                    } else {
                        out.push(CssValue::Keyword("var()".into()));
                    }
                } else if name.eq_ignore_ascii_case("url") {
                    // Parse url(...) function.
                    let args = &inner[1..]; // skip Function token
                    let args = match args.last() {
                        Some(CssToken::CloseParen) => &args[..args.len() - 1],
                        _ => args,
                    };
                    let url_str = args
                        .iter()
                        .filter_map(|t| match t {
                            CssToken::String(s) => Some(s.as_str()),
                            CssToken::Ident(s) => Some(s.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    out.push(CssValue::Url(url_str));
                } else if name.eq_ignore_ascii_case("calc") {
                    // Preserve calc() expression as raw text for later
                    // resolution when the containing block size is known.
                    let args = &inner[1..]; // skip Function token
                    let args = match args.last() {
                        Some(CssToken::CloseParen) => &args[..args.len() - 1],
                        _ => args,
                    };
                    out.push(CssValue::Calc(tokens_to_css_text(args)));
                } else if let Some(c) = try_parse_color(inner) {
                    out.push(CssValue::Color(c));
                } else if let Some(gradient) = parse_gradient(name, inner) {
                    out.push(gradient);
                } else {
                    out.push(CssValue::Keyword(format!("{}()", name)));
                }
            },
            CssToken::Ident(name) => {
                if let Some(c) = named_color(name) {
                    out.push(CssValue::Color(c));
                } else {
                    out.push(CssValue::Keyword(name.clone()));
                }
                i += 1;
            },
            CssToken::String(s) => {
                out.push(CssValue::String(s.clone()));
                i += 1;
            },
            _ => {
                i += 1;
            },
        }
    }
    out
}
