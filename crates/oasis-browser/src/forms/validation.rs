//! Constraint validation: what keeps a form from being submitted.

use super::controls::{self, Kind};
use crate::html::dom::{Document, NodeId};

/// What is wrong with a control, in the words to tell the user.
pub(crate) fn problem(doc: &Document, node: NodeId) -> Option<String> {
    let (kind, e) = (controls::kind(doc, node)?, doc.element(node)?);
    let barred = matches!(
        kind,
        Kind::Hidden | Kind::Reset | Kind::Button | Kind::Submit
    );
    if barred || controls::is_disabled(doc, node) || e.get_attribute("readonly").is_some() {
        return None;
    }
    if let Some(custom) = e.entered.as_ref().and_then(|e| e.invalid.clone()) {
        return Some(custom);
    }
    let required = e.get_attribute("required").is_some();
    match kind {
        Kind::Checkbox if required && !e.is_on() => {
            return Some("Please check this box to go on.".to_string());
        },
        Kind::Radio => {
            let group = controls::radio_group(doc, node);
            let has = |&n: &NodeId| {
                doc.element(n)
                    .is_some_and(|e| e.get_attribute("required").is_some())
            };
            let checked = group.iter().any(|&n| controls::is_checked(doc, n));
            return (group.iter().any(has) && !checked)
                .then(|| "Please select one of these.".to_string());
        },
        Kind::Select if required => {
            let options = controls::options(doc, node);
            let chosen = controls::selected(doc, node, &options);
            let empty = chosen
                .iter()
                .all(|&i| controls::value(doc, options[i]).is_empty());
            return empty.then(|| "Please select an item in the list.".to_string());
        },
        Kind::Text | Kind::TextArea => {},
        _ => return None,
    }

    let value = controls::value(doc, node);
    if value.is_empty() {
        return required.then(|| "Please fill out this field.".to_string());
    }
    let limit = |name: &str| e.get_attribute(name)?.trim().parse::<usize>().ok();
    let length = value.encode_utf16().count();
    // (What the page came with may be too short or too long.)
    if e.entered_value().is_some() {
        if let Some(min) = limit("minlength").filter(|m| length < *m) {
            return Some(format!("Please use at least {min} characters."));
        }
        if let Some(max) = limit("maxlength").filter(|m| length > *m) {
            return Some(format!("Please use at most {max} characters."));
        }
    }
    let kind = e.get_attribute("type").unwrap_or("").to_ascii_lowercase();
    match kind.as_str() {
        "email" => {
            let many = e.get_attribute("multiple").is_some();
            let mut each = value.split(',').map(str::trim);
            let ok = if many {
                each.all(is_email)
            } else {
                is_email(value.trim())
            };
            (!ok).then(|| "Please enter an email address.".to_string())
        },
        "url" => (!is_url(value.trim())).then(|| "Please enter a URL.".to_string()),
        "number" => number_problem(e, &value),
        "date" => (!is_date(&value)).then(|| "Please enter a date as YYYY-MM-DD.".to_string()),
        "time" => (!is_time(&value)).then(|| "Please enter a time as HH:MM.".to_string()),
        _ => None,
    }
}

/// The first control of `form` that keeps it from being submitted.
pub(crate) fn first_problem(doc: &Document, form: NodeId) -> Option<(NodeId, String)> {
    controls::of_form(doc, form)
        .into_iter()
        .find_map(|n| Some((n, problem(doc, n)?)))
}

fn number_problem(e: &crate::html::dom::ElementData, value: &str) -> Option<String> {
    let Some(v) = value.trim().parse::<f64>().ok().filter(|v| v.is_finite()) else {
        return Some("Please enter a number.".to_string());
    };
    let attr = |name: &str| e.get_attribute(name)?.trim().parse::<f64>().ok();
    let (min, max) = (attr("min"), attr("max"));
    let number = controls::format_number;
    if let Some(min) = min.filter(|m| v < *m) {
        return Some(format!("Please enter {} or more.", number(min)));
    }
    if let Some(max) = max.filter(|m| v > *m) {
        return Some(format!("Please enter {} or less.", number(max)));
    }
    if e.get_attribute("step")
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("any"))
    {
        return None;
    }
    let step = attr("step").filter(|s| *s > 0.0).unwrap_or(1.0);
    let steps = (v - min.unwrap_or(0.0)) / step;
    ((steps - steps.round()).abs() > 1e-6)
        .then(|| format!("Please enter a multiple of {}.", number(step)))
}

fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let atom = |c: char| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c);
    let label = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    !local.is_empty() && local.chars().all(atom) && domain.split('.').all(label)
}

fn is_url(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !rest.is_empty()
    })
}

/// The digits of `s` as a number, if exactly `len`.
fn digits(s: &str, len: usize) -> Option<u32> {
    (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

fn is_date(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split('-').collect();
    let [y, m, d] = parts[..] else {
        return false;
    };
    let (Some(y), Some(m), Some(d)) = (digits(y, 4), digits(m, 2), digits(d, 2)) else {
        return false;
    };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    y > 0 && (1..=days).contains(&d)
}

fn is_time(s: &str) -> bool {
    let mut parts = s.trim().split(':');
    let hour = parts.next().and_then(|h| digits(h, 2));
    let minute = parts.next().and_then(|m| digits(m, 2));
    let second = parts.next().map_or(Some(0), |s| digits(s, 2));
    let ok = |v: Option<u32>, max| v.is_some_and(|v| v < max);
    ok(hour, 24) && ok(minute, 60) && ok(second, 60) && parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::tree_builder::{ParseOptions, TreeBuilder};

    /// The problem of the element with id `x`, after entering `value`.
    fn check(html: &str, value: Option<&str>) -> Option<String> {
        let mut doc = TreeBuilder::parse_with(html, ParseOptions { scripting: true });
        let node = doc.get_element_by_id("x").expect("x");
        if let Some(v) = value {
            controls::set_value(&mut doc, node, v);
        }
        problem(&doc, node)
    }

    #[test]
    fn required_controls() {
        for html in [
            "<input id=x required>",
            "<textarea id=x required></textarea>",
            "<input id=x type=checkbox required>",
            "<input id=x type=radio name=r><input type=radio name=r required>",
            "<select id=x required><option value=''>Choose<option>a</select>",
        ] {
            assert!(check(html, None).is_some(), "{html}");
        }
        for html in [
            "<input id=x required disabled>",
            "<input id=x required value=a>",
            "<input id=x type=radio name=r><input type=radio name=r required checked>",
            "<fieldset disabled><input id=x required></fieldset>",
            "<input id=x type=hidden required>",
        ] {
            assert_eq!(check(html, None), None, "{html}");
        }
    }

    #[test]
    fn values_have_the_form_of_their_type() {
        let all = [
            ("type=email", "a.b@c.org", "a@"),
            ("type=email multiple", "a@b.c, d@e", "a@b.c d@e"),
            ("type=url", "http://x", "x.org"),
            ("type=number min=2 max=8 step=2", "4", "5"),
            ("type=number min=2", "2", "1"),
            ("type=number step=any", "1.5", "1e999"),
            ("type=number step=0.1", "0.3", "0.35"),
            ("type=date", "2024-02-29", "2023-02-29"),
            ("type=time", "23:59", "24:00"),
            ("minlength=3", "abc", "ab"),
            ("maxlength=3", "abc", "abcd"),
        ];
        for (attrs, good, bad) in all {
            let html = format!("<input id=x {attrs}>");
            assert_eq!(check(&html, Some(good)), None, "{attrs} {good}");
            assert!(check(&html, Some(bad)).is_some(), "{attrs} {bad}");
            assert_eq!(check(&html, Some("")), None, "{attrs} empty");
        }
    }
}
