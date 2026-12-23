//! The form controls of a document: what they are, contain and submit.

use super::{FormData, FormMethod};
use crate::html::dom::{Document, ElementData, NodeId, NodeKind, TagName};

/// What a control is and how it is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One line of text, of any `type` that is typed in.
    Text,
    /// `<textarea>`.
    TextArea,
    Checkbox,
    Radio,
    /// `type="range"`.
    Range,
    Select,
    Submit,
    Reset,
    /// A button that does nothing by itself.
    Button,
    Hidden,
}

impl Kind {
    /// What `elem` is, if a control.
    pub fn of(elem: &ElementData) -> Option<Self> {
        let is = |names: &[&str]| {
            let t = elem.get_attribute("type").unwrap_or("");
            names.iter().any(|n| t.eq_ignore_ascii_case(n))
        };
        Some(match elem.tag {
            TagName::Input if is(&["checkbox"]) => Self::Checkbox,
            TagName::Input if is(&["radio"]) => Self::Radio,
            TagName::Input if is(&["range"]) => Self::Range,
            TagName::Input if is(&["submit", "image"]) => Self::Submit,
            TagName::Input if is(&["reset"]) => Self::Reset,
            // (There are no files to choose, nor a colour picker.)
            TagName::Input if is(&["button", "file"]) => Self::Button,
            TagName::Input if is(&["hidden"]) => Self::Hidden,
            TagName::Input => Self::Text,
            TagName::Textarea => Self::TextArea,
            TagName::Select => Self::Select,
            TagName::Button if is(&["button"]) => Self::Button,
            TagName::Button if is(&["reset"]) => Self::Reset,
            TagName::Button => Self::Submit,
            _ => return None,
        })
    }

    pub fn takes_text(self) -> bool {
        matches!(self, Self::Text | Self::TextArea)
    }

    pub fn is_button(self) -> bool {
        matches!(self, Self::Submit | Self::Reset | Self::Button)
    }
}

/// What control `node` is, if one.
pub(crate) fn kind(doc: &Document, node: NodeId) -> Option<Kind> {
    if !doc.is_live(node) {
        return None;
    }
    Kind::of(doc.element(node)?)
}

fn element_mut(doc: &mut Document, node: NodeId) -> Option<&mut ElementData> {
    match &mut doc.nodes.get_mut(node)?.kind {
        NodeKind::Element(e) => Some(e),
        _ => None,
    }
}

fn is_tag(doc: &Document, node: NodeId, tag: &TagName) -> bool {
    doc.element(node).is_some_and(|e| e.tag == *tag)
}

/// `node` and what it is in, from the inside out.
pub(crate) fn around(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(node), |&n| doc.nodes.get(n)?.parent)
}

/// What is in `node`, in tree order.
pub(crate) fn within(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let children = |n: NodeId| doc.nodes[n].children.iter().rev().copied();
    let mut stack: Vec<NodeId> = children(node).collect();
    std::iter::from_fn(move || {
        let next = stack.pop()?;
        stack.extend(children(next));
        Some(next)
    })
}

/// Whether a control or anything around it disables it.
pub(crate) fn is_disabled(doc: &Document, node: NodeId) -> bool {
    crate::css::is_disabled(&doc.nodes, node)
}

/// Whether `node` can have the focus: controls, links and what the page
/// gives a `tabindex`.
pub(crate) fn is_focusable(doc: &Document, node: NodeId) -> bool {
    let Some(e) = doc.element(node).filter(|_| doc.is_live(node)) else {
        return false;
    };
    match Kind::of(e) {
        Some(Kind::Hidden) => false,
        Some(_) => !is_disabled(doc, node),
        None => {
            e.tag == TagName::A && e.href().is_some()
                || e.tag == TagName::Summary
                || tab_index(e).is_some()
        },
    }
}

/// The `tabindex` of an element.
pub(crate) fn tab_index(e: &ElementData) -> Option<i32> {
    e.get_attribute("tabindex")?.trim().parse().ok()
}

/// Whether the user may change the text of a control.
pub(crate) fn is_editable(doc: &Document, node: NodeId) -> bool {
    kind(doc, node).is_some_and(Kind::takes_text)
        && !is_disabled(doc, node)
        && doc
            .element(node)
            .is_some_and(|e| e.get_attribute("readonly").is_none())
}

/// The `<form>` a control belongs to.
pub(crate) fn owner(doc: &Document, node: NodeId) -> Option<NodeId> {
    let form = match doc.element(node)?.get_attribute("form") {
        Some(id) => doc.get_element_by_id(id),
        None => around(doc, node)
            .skip(1)
            .find(|&n| is_tag(doc, n, &TagName::Form)),
    };
    form.filter(|&f| is_tag(doc, f, &TagName::Form))
}

/// The controls of `form`, in tree order.
pub(crate) fn of_form(doc: &Document, form: NodeId) -> Vec<NodeId> {
    within(doc, doc.root)
        .filter(|&n| kind(doc, n).is_some() && owner(doc, n) == Some(form))
        .collect()
}

/// What a text control, button or `<option>` contains.
pub(crate) fn value(doc: &Document, node: NodeId) -> String {
    let Some(e) = doc.element(node) else {
        return String::new();
    };
    if let Some(entered) = e.entered_value() {
        return entered.to_string();
    }
    match (&e.tag, e.get_attribute("value")) {
        (TagName::Textarea, _) => doc.text_content(node),
        (_, Some(value)) => value.to_string(),
        (TagName::Option, None) => option_label(doc, node),
        _ => match Kind::of(e) {
            Some(Kind::Checkbox | Kind::Radio) => "on".to_string(),
            Some(Kind::Range) => format_number(range(e).middle()),
            _ => String::new(),
        },
    }
}

/// What an `<option>` shows.
pub(crate) fn option_label(doc: &Document, node: NodeId) -> String {
    let label = doc.element(node).and_then(|e| e.get_attribute("label"));
    match label.filter(|l| !l.is_empty()) {
        Some(label) => label.to_string(),
        None => {
            let text = doc.text_content(node);
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        },
    }
}

/// Enter `value`, as far as the control can hold it: a single line has no
/// line ends, a range only its steps.
pub(crate) fn set_value(doc: &mut Document, node: NodeId, value: &str) {
    let Some(e) = element_mut(doc, node) else {
        return;
    };
    match Kind::of(e) {
        Some(Kind::Text) if value.contains(['\n', '\r']) => {
            e.enter_value(&value.replace(['\n', '\r'], ""));
        },
        Some(Kind::Range) => {
            let r = range(e);
            let v = value.trim().parse().ok().filter(|v: &f64| v.is_finite());
            let v = v.unwrap_or_else(|| r.middle());
            e.enter_value(&format_number(r.nearest(v)));
        },
        // Buttons, checkboxes and options have no value but the attribute.
        Some(Kind::Text | Kind::TextArea) => e.enter_value(value),
        _ => e.set_attribute("value", value),
    }
}

/// The numbers a `type="range"` input goes over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

pub(crate) fn range(e: &ElementData) -> Range {
    let number = |name: &str| {
        let v = e.get_attribute(name)?.trim().parse::<f64>().ok()?;
        v.is_finite().then_some(v)
    };
    let min = number("min").unwrap_or(0.0);
    Range {
        min,
        max: number("max").unwrap_or(100.0).max(min),
        step: number("step").filter(|s| *s > 0.0).unwrap_or(1.0),
    }
}

impl Range {
    fn middle(&self) -> f64 {
        self.nearest(self.min + (self.max - self.min) / 2.0)
    }

    pub fn nearest(&self, v: f64) -> f64 {
        let steps = ((self.max - self.min) / self.step + 1e-9).floor();
        let n = ((v - self.min) / self.step).round();
        self.min + n.clamp(0.0, steps.max(0.0)) * self.step
    }

    /// How far along `v` is, from 0 to 1.
    pub fn fraction(&self, v: f64) -> f64 {
        if self.max > self.min {
            ((v - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// A number without the noise of adding up steps (`0.30000000000000004`).
pub(crate) fn format_number(v: f64) -> String {
    let short = format!("{v:.10}");
    let short = short.trim_end_matches('0').trim_end_matches('.');
    if short == "-0" { "0" } else { short }.to_string()
}

/// How far along its range a `type="range"` input is, from 0 to 1.
pub(crate) fn range_fraction(doc: &Document, node: NodeId) -> f32 {
    doc.element(node).map_or(0.0, |e| {
        let r = range(e);
        let v = value(doc, node)
            .parse()
            .ok()
            .filter(|v: &f64| v.is_finite());
        let v = v.unwrap_or_else(|| r.middle());
        r.fraction(r.nearest(v)) as f32
    })
}

/// The `<option>`s of a `<select>`, also those in an `<optgroup>`.
pub(crate) fn options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    within(doc, select)
        .filter(|&n| is_tag(doc, n, &TagName::Option))
        .collect()
}

pub(crate) fn is_option_disabled(doc: &Document, option: NodeId) -> bool {
    let disabled = |n| {
        doc.element(n)
            .is_some_and(|e| e.get_attribute("disabled").is_some())
    };
    let group = doc.nodes[option]
        .parent
        .filter(|&p| !is_tag(doc, p, &TagName::Select));
    disabled(option) || group.is_some_and(disabled)
}

pub(crate) fn is_multiple(doc: &Document, select: NodeId) -> bool {
    doc.element(select)
        .is_some_and(|e| e.get_attribute("multiple").is_some())
}

/// Which of the `options` of `select` are selected. A dropdown without any
/// shows its first usable one.
pub(crate) fn selected(doc: &Document, select: NodeId, options: &[NodeId]) -> Vec<usize> {
    let on = |i: &usize| doc.element(options[*i]).is_some_and(ElementData::is_on);
    let mut found: Vec<usize> = (0..options.len()).filter(on).collect();
    if is_multiple(doc, select) {
        return found;
    }
    // (The last one, if the page selects several.)
    let shown = found.pop().or_else(|| {
        let entered = |&o: &NodeId| doc.element(o).is_some_and(|e| e.entered.is_some());
        if options.iter().any(entered) {
            return None;
        }
        options.iter().position(|&o| !is_option_disabled(doc, o))
    });
    shown.into_iter().collect()
}

/// Select one option of a `<select>` only, or none.
pub(crate) fn select_option(doc: &mut Document, select: NodeId, index: Option<usize>) {
    for (i, o) in options(doc, select).into_iter().enumerate() {
        if let Some(e) = element_mut(doc, o) {
            e.set_on(Some(i) == index);
        }
    }
}

pub(crate) fn is_checked(doc: &Document, node: NodeId) -> bool {
    doc.element(node).is_some_and(ElementData::is_on)
}

/// The radio buttons of which only one can be checked with `node`.
pub(crate) fn radio_group(doc: &Document, node: NodeId) -> Vec<NodeId> {
    let name = |n| {
        doc.element(n)
            .and_then(|e| e.get_attribute("name"))
            .unwrap_or("")
    };
    let (group, form) = (name(node), owner(doc, node));
    if group.is_empty() {
        return vec![node];
    }
    let root = around(doc, node).last().unwrap_or(node);
    std::iter::once(root)
        .chain(within(doc, root))
        .filter(|&n| kind(doc, n) == Some(Kind::Radio) && name(n) == group && owner(doc, n) == form)
        .collect()
}

/// Check or uncheck a box; checking a radio button unchecks its group.
pub(crate) fn set_checked(doc: &mut Document, node: NodeId, on: bool) {
    if on && kind(doc, node) == Some(Kind::Radio) {
        for other in radio_group(doc, node) {
            if other != node
                && let Some(e) = element_mut(doc, other)
            {
                e.set_on(false);
            }
        }
    }
    if let Some(e) = element_mut(doc, node) {
        e.set_on(on);
    }
}

/// Back to what the page came with.
pub(crate) fn reset(doc: &mut Document, form: NodeId) {
    for control in of_form(doc, form) {
        for node in std::iter::once(control).chain(options(doc, control)) {
            if let Some(e) = element_mut(doc, node) {
                e.entered = None;
            }
        }
    }
}

/// The names and values `form` submits, in tree order. `submitter` is the
/// button that was used.
pub(crate) fn entries(
    doc: &Document,
    form: NodeId,
    submitter: Option<NodeId>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for node in of_form(doc, form) {
        let (Some(kind), Some(e)) = (kind(doc, node), doc.element(node)) else {
            continue;
        };
        let name = e.get_attribute("name").unwrap_or("");
        let used = match kind {
            Kind::Checkbox | Kind::Radio => e.is_on(),
            Kind::Submit | Kind::Reset | Kind::Button => submitter == Some(node),
            _ => true,
        };
        if name.is_empty() || !used || is_disabled(doc, node) {
            continue;
        }
        if kind != Kind::Select {
            out.push((name.to_string(), value(doc, node)));
            continue;
        }
        let options = options(doc, node);
        for i in selected(doc, node, &options) {
            if !is_option_disabled(doc, options[i]) {
                out.push((name.to_string(), value(doc, options[i])));
            }
        }
    }
    out
}

/// What submitting `form` sends. A button can have its own target.
pub(crate) fn submission(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> FormData {
    let attr = |own: &str, name: &str| {
        let of = |n: NodeId, name: &str| doc.element(n)?.get_attribute(name).map(str::to_string);
        submitter
            .and_then(|b| of(b, own))
            .or_else(|| of(form, name))
            .unwrap_or_default()
    };
    FormData {
        fields: entries(doc, form, submitter),
        method: match attr("formmethod", "method").to_ascii_lowercase().as_str() {
            "post" => FormMethod::Post,
            "dialog" => FormMethod::Dialog,
            _ => FormMethod::Get,
        },
        action: attr("formaction", "action"),
    }
}

/// The button Enter in a text field uses.
pub(crate) fn default_button(doc: &Document, form: NodeId) -> Option<NodeId> {
    of_form(doc, form)
        .into_iter()
        .find(|&n| kind(doc, n) == Some(Kind::Submit))
}

/// Whether Enter in a field submits `form`, when it has no button to use:
/// only with a single field (HTML, implicit submission).
pub(crate) fn has_one_field(doc: &Document, form: NodeId) -> bool {
    let text = |&n: &NodeId| kind(doc, n) == Some(Kind::Text);
    of_form(doc, form).iter().filter(|n| text(n)).count() <= 1
}

/// The control a `<label>` is for.
pub(crate) fn labeled(doc: &Document, label: NodeId) -> Option<NodeId> {
    let usable = |n: &NodeId| kind(doc, *n).is_some_and(|k| k != Kind::Hidden);
    match doc.element(label)?.get_attribute("for") {
        Some(id) => doc.get_element_by_id(id).filter(usable),
        None => within(doc, label).find(usable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::tree_builder::{ParseOptions, TreeBuilder};

    fn doc(html: &str) -> Document {
        TreeBuilder::parse_with(html, ParseOptions { scripting: true })
    }

    fn id(doc: &Document, id: &str) -> NodeId {
        doc.get_element_by_id(id).expect(id)
    }

    fn sent(doc: &Document, form: &str, by: Option<&str>) -> String {
        submission(doc, id(doc, form), by.map(|b| id(doc, b))).encode()
    }

    #[test]
    fn only_what_is_on_named_and_enabled_is_submitted() {
        let d = doc(
            "<form id=f><input name=a value=1><input value=x><input name=b type=checkbox \
             checked><input name=c type=checkbox><input name=d disabled value=2>\
             <fieldset disabled><legend><input name=l value=3></legend><input name=e value=4>\
             </fieldset><select name=s><option>no<option selected>  two  words</select>\
             <select name=m multiple><option selected>1<option>2<option selected value=t>3</select>\
             <textarea name=t>\nhello</textarea><button name=go id=go value=1>Go</button>\
             <button name=no value=1>No</button></form><input form=f name=out value=5>",
        );
        assert_eq!(
            sent(&d, "f", Some("go")),
            "a=1&b=on&l=3&s=two+words&m=1&m=t&t=hello&go=1&out=5"
        );
        assert_eq!(
            sent(&d, "f", None),
            "a=1&b=on&l=3&s=two+words&m=1&m=t&t=hello&out=5"
        );
    }

    #[test]
    fn reset_goes_back_to_the_attributes() {
        let mut d = doc(
            "<form id=f><input id=a name=a value=1><input id=b type=radio name=r \
             value=1 checked><input id=c type=radio name=r value=2><select id=s name=s>\
             <option>x<option>y</select></form>",
        );
        let (a, c, s) = (id(&d, "a"), id(&d, "c"), id(&d, "s"));
        set_value(&mut d, a, "2");
        set_checked(&mut d, c, true);
        select_option(&mut d, s, Some(1));
        assert_eq!(sent(&d, "f", None), "a=2&r=2&s=y");
        assert_eq!(d.element(a).unwrap().get_attribute("value"), Some("1"));
        let f = id(&d, "f");
        reset(&mut d, f);
        assert_eq!(sent(&d, "f", None), "a=1&r=1&s=x");
    }

    #[test]
    fn radio_groups_are_by_form() {
        let mut d = doc("<form><input type=radio id=a name=r checked></form>\
             <form><input type=radio id=b name=r></form><input type=radio id=c name=r>");
        let (a, b, c) = (id(&d, "a"), id(&d, "b"), id(&d, "c"));
        set_checked(&mut d, b, true);
        set_checked(&mut d, c, true);
        assert!([a, b, c].iter().all(|&n| is_checked(&d, n)));
    }

    #[test]
    fn ranges_hold_their_steps() {
        let mut d = doc("<input id=r type=range min=0 max=1 step=0.1><input id=q type=range>");
        let (r, q) = (id(&d, "r"), id(&d, "q"));
        assert_eq!(
            (value(&d, r).as_str(), value(&d, q).as_str()),
            ("0.5", "50")
        );
        for (entered, held) in [("0.32", "0.3"), ("7", "1"), ("-1", "0"), ("x", "0.5")] {
            set_value(&mut d, r, entered);
            assert_eq!(value(&d, r), held);
        }
        // Nothing to divide by.
        let mut d = doc("<input id=r type=range min=5 max=1 step=0>");
        let r = id(&d, "r");
        set_value(&mut d, r, "NaN");
        assert_eq!((value(&d, r).as_str(), range_fraction(&d, r)), ("5", 0.0));
    }
}
