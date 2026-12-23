//! HTML forms.
//!
//! The document is the only place that holds what a control contains
//! ([`oasis_html::dom::Entered`]), and controls are known by their node, so
//! a control needs no `name` and no `<form>` to be usable.
//!
//! - `controls` -- what the controls of a document are, contain and submit
//! - `validation` -- whether they may be submitted
//! - `edit` -- the text editor behind text controls, the URL bar and the
//!   find bar

pub(crate) mod controls;
pub(crate) mod edit;
pub(crate) mod validation;

pub(crate) use controls::Kind;
pub(crate) use edit::TextEdit;

/// HTTP method for form submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormMethod {
    /// Submit via query string (`GET`).
    Get,
    /// Submit via request body (`POST`).
    Post,
    /// Nothing is sent: `method="dialog"` closes the `<dialog>` around.
    Dialog,
}

/// Collected form data ready for submission.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FormData {
    /// Names and values, in tree order.
    pub fields: Vec<(String, String)>,
    pub method: FormMethod,
    /// The action URL.
    pub action: String,
}

impl FormData {
    /// Encode as `application/x-www-form-urlencoded`.
    pub fn encode(&self) -> String {
        let pair = |(k, v): &(String, String)| format!("{}={}", url_encode(k), url_encode(v));
        self.fields.iter().map(pair).collect::<Vec<_>>().join("&")
    }
}

/// Percent-encode for form data (space -> `+`, others -> `%XX`; a line
/// ends in CR LF).
pub(crate) fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(b as char);
            },
            b' ' => out.push('+'),
            b'\n' if last == b'\r' => out.push_str("%0A"),
            b'\n' => out.push_str("%0D%0A"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
        last = b;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_escapes_reserved_characters_and_line_ends() {
        let data = FormData {
            fields: vec![
                ("q".into(), "a b&c=d".into()),
                ("t".into(), "1\n2\r\n3".into()),
                ("\u{e9}".into(), String::new()),
            ],
            method: FormMethod::Get,
            action: String::new(),
        };
        assert_eq!(data.encode(), "q=a+b%26c%3Dd&t=1%0D%0A2%0D%0A3&%C3%A9=");
    }
}
