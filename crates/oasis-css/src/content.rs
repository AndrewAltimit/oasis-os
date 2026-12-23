//! Generated content: `content` lists and CSS counters.
//!
//! `content` is parsed into [`ContentPart`]s. Strings and `attr()` are
//! known once a pseudo-element is styled; what `counter()` and
//! `counters()` say depends on every element before it, so
//! [`resolve_counters`] fills those in when the whole tree has its styles
//! (CSS Lists 3, section 4).

use std::sync::Arc;

use oasis_html::dom::{Document, NodeId};
use rustc_hash::FxHashMap;

use crate::parser::CssValue;
use crate::token_util::split_top_level;
use crate::tokenizer::CssToken;
use crate::values::types::ListStyleType;
use crate::values::{ComputedStyle, Display, SharedStyle};

/// One item of a `content` value.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentPart {
    Text(String),
    /// `attr(name)`: an attribute of the originating element.
    Attr(String),
    /// `counter(name, style)`, or with `separator` `counters(name,
    /// separator, style)`: the value of every such counter in scope.
    Counter {
        name: String,
        separator: Option<String>,
        style: ListStyleType,
    },
}

/// What a style does with counters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CounterProps {
    pub reset: Vec<(String, i32)>,
    pub increment: Vec<(String, i32)>,
    pub set: Vec<(String, i32)>,
    /// The `content` of a pseudo-element, when it shows counters.
    pub content: Vec<ContentPart>,
}

/// Parse the (var-free) value of `content`: a string, a list with more
/// than strings in it, or a keyword (an empty one for images and quotes,
/// which are not supported: no content).
pub(crate) fn parse_content(tokens: &[CssToken]) -> CssValue {
    let words = split_top_level(tokens, |t| *t == CssToken::Whitespace, true);
    if let [[CssToken::Ident(kw)]] = &words[..] {
        return CssValue::Keyword(kw.clone());
    }
    let mut parts: Vec<ContentPart> = Vec::new();
    for word in words {
        match word {
            // What follows is alternative text.
            [CssToken::Slash] => break,
            [CssToken::Function(name), args @ ..] => match parse_function(name, args) {
                Some(part) => parts.push(part),
                None => return CssValue::Keyword(String::new()),
            },
            strings => {
                for token in strings {
                    let CssToken::String(s) = token else {
                        return CssValue::Keyword(String::new());
                    };
                    parts.push(ContentPart::Text(s.clone()));
                }
            },
        }
    }
    text_of(&parts).map_or(CssValue::Content(parts), CssValue::String)
}

fn parse_function(name: &str, args: &[CssToken]) -> Option<ContentPart> {
    let args = args.strip_suffix(&[CssToken::CloseParen]).unwrap_or(args);
    let args = split_top_level(args, |t| *t == CssToken::Comma, false);
    let mut args = args.into_iter().map(|arg| {
        let mut words = arg.iter().filter(|t| **t != CssToken::Whitespace);
        words.next().filter(|_| words.next().is_none())
    });
    let Some(Some(CssToken::Ident(ident))) = args.next() else {
        return None;
    };
    let ident = ident.clone();
    if name.eq_ignore_ascii_case("attr") {
        return Some(ContentPart::Attr(ident));
    }
    let separator = if name.eq_ignore_ascii_case("counters") {
        let Some(Some(CssToken::String(s))) = args.next() else {
            return None;
        };
        Some(s.clone())
    } else if name.eq_ignore_ascii_case("counter") {
        None
    } else {
        return None;
    };
    let style = match args.next() {
        None => ListStyleType::Decimal,
        Some(Some(CssToken::Ident(style))) => ListStyleType::from_keyword(style),
        Some(_) => return None,
    };
    Some(ContentPart::Counter {
        name: ident,
        separator,
        style,
    })
}

/// The text of `parts` that are nothing else.
fn text_of(parts: &[ContentPart]) -> Option<String> {
    let text = |part: &ContentPart| match part {
        ContentPart::Text(s) => Some(s.clone()),
        _ => None,
    };
    parts.iter().map(text).collect()
}

/// Give `style`, of a pseudo-element of `node`, the content `value`.
/// Returns whether there is any (else it has no box).
pub(crate) fn set_content(
    style: &mut ComputedStyle,
    value: &CssValue,
    doc: &Document,
    node: NodeId,
) -> bool {
    match value {
        CssValue::String(s) => style.content = Some(s.clone()),
        CssValue::Content(parts) => {
            let attr = |name: &str| match &doc.nodes[node].kind {
                oasis_html::dom::NodeKind::Element(e) => e.get_attribute(name).unwrap_or(""),
                _ => "",
            };
            let known = |part: &ContentPart| match part {
                ContentPart::Attr(name) => ContentPart::Text(attr(name).to_string()),
                other => other.clone(),
            };
            let parts: Vec<_> = parts.iter().map(known).collect();
            style.content = Some(text_of(&parts).unwrap_or_else(|| {
                style.counters_mut().content = parts;
                String::new()
            }));
        },
        _ => return false,
    }
    true
}

/// Parse `counter-reset` (`default` 0), `counter-set` (0) and
/// `counter-increment` (1): names, each with an optional integer.
pub(crate) fn parse_counter_list(value: &CssValue, default: i32) -> Vec<(String, i32)> {
    let values = match value {
        CssValue::Multiple(vs) => &vs[..],
        one => std::slice::from_ref(one),
    };
    let mut out: Vec<(String, i32)> = Vec::new();
    for v in values {
        match (v, out.last_mut()) {
            (CssValue::Keyword(kw), _) if kw.is_empty() || kw.eq_ignore_ascii_case("none") => {},
            (CssValue::Keyword(name), _) => out.push((name.clone(), default)),
            // (A float cast saturates.)
            (CssValue::Number(n), Some(last)) => last.1 = *n as i32,
            _ => return Vec::new(),
        }
    }
    out
}

/// The counters in scope at a point of the document.
#[derive(Default)]
struct Scopes<'a> {
    /// Per name, `(depth, value)` from the outermost counter in.
    counters: FxHashMap<&'a str, Vec<(u32, i32)>>,
    /// `(depth, name)` of all of them, in the order they were made.
    made: Vec<(u32, &'a str)>,
}

impl<'a> Scopes<'a> {
    /// The value of the innermost counter `name`, made at `depth` when
    /// there is none.
    fn innermost(&mut self, name: &'a str, depth: u32) -> &mut i32 {
        let stack = self.counters.entry(name).or_default();
        if stack.is_empty() {
            stack.push((depth, 0));
            self.made.push((depth, name));
        }
        let last = stack.len() - 1;
        &mut stack[last].1
    }

    /// Apply the counter properties of an element at `depth`.
    fn apply(&mut self, style: &'a ComputedStyle, depth: u32) {
        let Some(props) = style.counters.as_deref() else {
            return;
        };
        for (name, value) in &props.reset {
            let stack = self.counters.entry(name).or_default();
            // One a sibling made is replaced.
            match stack.last_mut() {
                Some(last) if last.0 == depth => last.1 = *value,
                _ => {
                    stack.push((depth, *value));
                    self.made.push((depth, name));
                },
            }
        }
        for (name, by) in &props.increment {
            let value = self.innermost(name, depth);
            *value = value.saturating_add(*by);
        }
        for (name, to) in &props.set {
            *self.innermost(name, depth) = *to;
        }
    }

    /// Apply those of a pseudo-element. Returns the content, when it
    /// shows counters.
    fn enter_pseudo(&mut self, style: Option<&'a ComputedStyle>, depth: u32) -> Option<String> {
        let style = style?;
        self.apply(style, depth);
        let parts = &style.counters.as_ref()?.content;
        (!parts.is_empty()).then(|| self.text(parts))
    }

    /// Leave the elements below `depth`: their counters go.
    fn leave(&mut self, depth: u32) {
        while let Some((_, name)) = self.made.pop_if(|(d, _)| *d > depth) {
            if let Some(stack) = self.counters.get_mut(name) {
                stack.pop();
            }
        }
    }

    fn text(&self, parts: &[ContentPart]) -> String {
        let mut out = String::new();
        for part in parts {
            match part {
                ContentPart::Text(s) => out.push_str(s),
                ContentPart::Attr(_) => {},
                ContentPart::Counter {
                    name,
                    separator,
                    style,
                } => {
                    let all = self.counters.get(name.as_str()).map_or(&[][..], |s| s);
                    // (Without one in scope, one is made with the value 0.)
                    let innermost = &all[all.len().saturating_sub(1)..];
                    let shown = match (separator, all) {
                        (_, []) => &[(0, 0)],
                        (Some(_), all) => all,
                        (None, _) => innermost,
                    };
                    for (i, (_, value)) in shown.iter().enumerate() {
                        if i > 0 {
                            out.push_str(separator.as_deref().unwrap_or_default());
                        }
                        out.push_str(&counter_text(style, *value));
                    }
                },
            }
        }
        out
    }
}

/// The styles of `::before` and `::after`, if they have a box.
fn pseudos(style: &ComputedStyle) -> [Option<&ComputedStyle>; 2] {
    [&style.before_style, &style.after_style]
        .map(|ps| ps.as_deref().filter(|ps| ps.display != Display::None))
}

fn shows_counters(style: &ComputedStyle) -> bool {
    let shows = |ps: &ComputedStyle| ps.counters.as_ref().is_some_and(|c| !c.content.is_empty());
    pseudos(style).into_iter().flatten().any(shows)
}

/// Fill in the counters shown by the generated content in `styles`, those
/// of a whole tree.
pub fn resolve_counters(doc: &Document, styles: &mut [Option<SharedStyle>]) {
    if !styles.iter().flatten().any(|s| shows_counters(s)) {
        return;
    }
    let mut texts = Vec::new();
    walk(doc, doc.root, 0, styles, &mut Scopes::default(), &mut texts);
    for (node, after, text) in texts {
        let Some(style) = styles[node].as_deref_mut() else {
            continue;
        };
        let (own, pseudo) = if after {
            (&mut style.after_content, &mut style.after_style)
        } else {
            (&mut style.before_content, &mut style.before_style)
        };
        if let Some(pseudo) = pseudo {
            pseudo.content = Some(text.clone());
        }
        *own = Some(text);
    }
}

fn walk<'a>(
    doc: &Document,
    node: NodeId,
    depth: u32,
    styles: &'a [Option<SharedStyle>],
    scopes: &mut Scopes<'a>,
    texts: &mut Vec<(NodeId, bool, String)>,
) {
    let style = styles[node].as_deref();
    if style.is_some_and(|s| s.display == Display::None) {
        return;
    }
    let [before, after] = style.map(pseudos).unwrap_or_default();
    if let Some(style) = style {
        scopes.apply(style, depth);
        texts.extend(
            scopes
                .enter_pseudo(before, depth + 1)
                .map(|t| (node, false, t)),
        );
    }
    for &child in &doc.nodes[node].children {
        walk(doc, child, depth + 1, styles, scopes, texts);
    }
    texts.extend(
        scopes
            .enter_pseudo(after, depth + 1)
            .map(|t| (node, true, t)),
    );
    scopes.leave(depth);
}

/// Let `new`, a restyled `old` of the same element, show the counters
/// `old` did. Returns `false` when they may have changed, and
/// [`resolve_counters`] is due.
pub fn keep_counters(new: &mut ComputedStyle, old: &ComputedStyle) -> bool {
    let props = |s: Option<&ComputedStyle>| s.and_then(|s| s.counters.clone());
    let same = |a: Option<&ComputedStyle>, b: Option<&ComputedStyle>| props(a) == props(b);
    let ([b1, a1], [b2, a2]) = (pseudos(new), pseudos(old));
    let unchanged = same(Some(new), Some(old)) && same(b1, b2) && same(a1, a2);
    let displayed = |s: &ComputedStyle| s.display != Display::None;
    if !unchanged || displayed(new) != displayed(old) {
        // (Nothing counts, before or after.)
        let styles = [Some(&*new), Some(old), b1, a1, b2, a2];
        return styles.iter().all(|s| props(*s).is_none());
    }
    if shows_counters(new) {
        let pairs = [
            (&mut new.before_style, &old.before_style),
            (&mut new.after_style, &old.after_style),
        ];
        for (new, old) in pairs {
            if let (Some(new), Some(old)) = (new, old)
                && new.counters.as_ref().is_some_and(|c| !c.content.is_empty())
            {
                new.content.clone_from(&old.content);
            }
        }
        let content = |ps: &Option<Box<ComputedStyle>>| ps.as_ref()?.content.clone();
        new.before_content = content(&new.before_style);
        new.after_content = content(&new.after_style);
    }
    true
}

impl ComputedStyle {
    pub(crate) fn counters_mut(&mut self) -> &mut CounterProps {
        Arc::make_mut(self.counters.get_or_insert_default())
    }
}

/// The representation of a counter value in `style`. (`@counter-style`
/// names count in decimal here.)
fn counter_text(style: &ListStyleType, n: i32) -> String {
    let positive = usize::try_from(n).ok().filter(|n| *n > 0);
    match (style, positive) {
        (ListStyleType::None, _) => String::new(),
        (ListStyleType::Disc, _) => "\u{2022}".to_string(),
        (ListStyleType::Circle, _) => "\u{25CB}".to_string(),
        (ListStyleType::Square, _) => "\u{25A0}".to_string(),
        (ListStyleType::DecimalLeadingZero, _) if n < 0 => format!("-{:02}", n.unsigned_abs()),
        (ListStyleType::DecimalLeadingZero, _) => format!("{n:02}"),
        (ListStyleType::LowerAlpha, Some(n)) => to_alpha(n, false),
        (ListStyleType::UpperAlpha, Some(n)) => to_alpha(n, true),
        (ListStyleType::LowerRoman, Some(n)) => to_roman(n, false),
        (ListStyleType::UpperRoman, Some(n)) => to_roman(n, true),
        _ => n.to_string(),
    }
}

/// Convert a 1-based counter to alphabetic representation (a..z, aa..az, ..).
pub fn to_alpha(n: usize, upper: bool) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut result = String::new();
    let mut val = n;
    while val > 0 {
        val -= 1;
        let c = if upper {
            (b'A' + (val % 26) as u8) as char
        } else {
            (b'a' + (val % 26) as u8) as char
        };
        result.insert(0, c);
        val /= 26;
    }
    result
}

/// Convert a 1-based counter to roman numeral representation.
pub fn to_roman(n: usize, upper: bool) -> String {
    if n == 0 || n > 3999 {
        return n.to_string();
    }
    let table: &[(usize, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut result = String::new();
    let mut val = n;
    for &(value, symbol) in table {
        while val >= value {
            result.push_str(symbol);
            val -= value;
        }
    }
    if upper {
        result.make_ascii_uppercase();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cascade::{CascadeContext, style_tree};
    use crate::parser::Stylesheet;
    use oasis_html::tokenizer::Tokenizer;
    use oasis_html::tree_builder::TreeBuilder;

    /// The generated content of `html` styled by `css`, in tree order.
    fn generated(css: &str, html: &str) -> Vec<String> {
        let doc = TreeBuilder::build(Tokenizer::new(html).tokenize());
        let sheet = Stylesheet::parse(css);
        let styles = style_tree(&doc, &[&sheet], &[], &CascadeContext::default());
        let mut out = Vec::new();
        for style in styles.iter().flatten() {
            let ps = [&style.before_style, &style.after_style];
            out.extend(ps.into_iter().flatten().filter_map(|ps| ps.content.clone()));
        }
        out
    }

    #[test]
    fn counters_number_headings() {
        let css = "body{counter-reset:h} h2{counter-increment:h;counter-reset:sub} \
                   h3{counter-increment:sub} h2:before{content:counter(h) '. '} \
                   h3:before{content:counter(h) '.' counter(sub, lower-alpha) ' '}";
        let html = "<h2>a</h2><h3>b</h3><h3>c</h3><h2>d</h2><h3>e</h3>";
        assert_eq!(generated(css, html), ["1. ", "1.a ", "1.b ", "2. ", "2.a "]);
    }

    #[test]
    fn counters_nest() {
        let css = "ol{counter-reset:i} li{counter-increment:i} \
                   li::before{content:counters(i, '.')}";
        let html = "<ol><li>a<ol><li>b<li>c</ol><li>d<ol><li>e</ol></ol><ol><li>f</ol>";
        assert_eq!(generated(css, html), ["1", "1.1", "1.2", "2", "2.1", "1"]);
    }

    /// Without `counter-reset`, the first increment makes the counter for
    /// the element and its following siblings.
    #[test]
    fn increments_make_their_counter() {
        let css = "p{counter-increment:n 2} p::after{content:counter(n)} \
                   b{display:none;counter-increment:n} i::before{content:counter(n)}";
        let html = "<div><p>a</p><b>-</b><p>b</p></div><i>c</i>";
        assert_eq!(generated(css, html), ["2", "4", "0"]);
        // A pseudo-element counts itself.
        let css = "p::before{counter-increment:n;content:counter(n)} div{counter-reset:n 7} \
                   div{counter-set:n 3}";
        assert_eq!(generated(css, "<div><p>a</p><p>b</p></div>"), ["4", "5"]);
    }

    #[test]
    fn content_lists_hold_strings_and_attributes() {
        let css = "a::after{content:' [' attr(href) ']' / 'alt'} b::after{content:'x' 'y'} \
                   i::after{content:url(a.png)} u::after{content:none} s::after{content:''}";
        let html = "<a href=x>a</a><b>b</b><i>c</i><u>d</u><s>e</s>";
        assert_eq!(generated(css, html), [" [x]", "xy", ""]);
        let css = ":root{--c:counter(n)} p{counter-reset:n 14} p::before{content:'(' var(--c)}";
        assert_eq!(generated(css, "<p>"), ["(14"]);
    }

    #[test]
    fn counter_styles() {
        let shown = |style, n| counter_text(&ListStyleType::from_keyword(style), n);
        assert_eq!(shown("upper-roman", 14), "XIV");
        assert_eq!(shown("lower-alpha", 27), "aa");
        assert_eq!(shown("lower-alpha", 0), "0");
        assert_eq!(shown("decimal-leading-zero", -3), "-03");
        assert_eq!(shown("none", 3), "");
        assert_eq!(shown("mine", 3), "3");
    }

    #[test]
    fn hostile_counts_saturate() {
        let css = "p{counter-increment:n 2147483647} p::before{content:counter(n)}";
        let max = i32::MAX.to_string();
        assert_eq!(generated(css, "<p>a</p><p>b</p>"), [max.as_str(); 2]);
    }
}
