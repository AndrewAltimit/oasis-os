//! Submitting and resetting forms.

use super::control::Notice;
use super::*;
use crate::forms::controls::{self, Kind};
use crate::forms::{FormData, FormMethod, validation};

impl BrowserWidget {
    /// Enter in a text field: use the button of its form, if any.
    pub(super) fn submit_from_field(&mut self, field: NodeId, vfs: &dyn Vfs) {
        self.commit_edit();
        let Some(doc) = &self.document else { return };
        let Some(form) = controls::owner(doc, field) else {
            return;
        };
        match controls::default_button(doc, form) {
            Some(button) => self.click_node(button, None, vfs),
            None if controls::has_one_field(doc, form) => self.submit(form, None, true, vfs),
            None => {},
        }
    }

    /// Submit `form`; `checked`: if it is valid and the page agrees.
    pub(crate) fn submit(
        &mut self,
        form: NodeId,
        submitter: Option<NodeId>,
        checked: bool,
        vfs: &dyn Vfs,
    ) {
        let Some(doc) = &self.document else { return };
        let has = |n: NodeId, name: &str| {
            doc.element(n)
                .is_some_and(|e| e.get_attribute(name).is_some())
        };
        let skip = has(form, "novalidate") || submitter.is_some_and(|b| has(b, "formnovalidate"));
        if checked {
            if !skip && let Some((node, text)) = validation::first_problem(doc, form) {
                self.fire(node, "invalid");
                self.set_focus(Some(node));
                self.scroll_to_node(node);
                self.show_notice(Some(node), text);
                return;
            }
            if self.fire_submit(form, submitter) {
                return;
            }
        }
        // (The page may have changed it.)
        let Some(doc) = &self.document else { return };
        if doc.element(form).is_none() {
            return;
        }
        let data = controls::submission(doc, form, submitter);
        if data.method == FormMethod::Dialog {
            let is_dialog =
                |n: &NodeId| matches!(doc.element(*n), Some(e) if e.tag.as_str() == "dialog");
            let dialog = controls::around(doc, form).find(is_dialog);
            if let Some(dialog) = dialog {
                self.toggle_open(dialog, false);
                self.fire(dialog, "close");
            }
            return;
        }
        self.send_form(&data, vfs);
    }

    /// Reset `form` if the page agrees.
    pub(super) fn reset_form(&mut self, form: NodeId) {
        if self.fire(form, "reset") {
            return;
        }
        self.edit_document(|doc| controls::reset(doc, form));
        self.sync_edit();
        self.restyle_all();
    }

    /// Set or remove the `open` attribute of a `<details>` or `<dialog>`.
    pub(super) fn toggle_open(&mut self, node: NodeId, open: bool) {
        self.edit_document(|doc| {
            if let Some(html::dom::Node {
                kind: html::dom::NodeKind::Element(e),
                ..
            }) = doc.nodes.get_mut(node)
            {
                if open {
                    e.set_attribute("open", "");
                } else {
                    e.remove_attribute("open");
                }
            }
        });
        self.restyle_all();
    }

    /// Tell the user something: below `node`, or in the status bar.
    pub(crate) fn show_notice(&mut self, node: Option<NodeId>, text: String) {
        self.notice = Some(Notice { node, text });
        self.full_repaint_needed = true;
    }

    /// Navigate to where a form is submitted to: with the fields in the
    /// query for GET, or in the body for POST.
    fn send_form(&mut self, data: &FormData, vfs: &dyn Vfs) {
        if self.refuse_foreign(&data.action) {
            return;
        }
        let encoded = data.encode();
        self.nav.update_scroll(self.scroll.scroll_y);
        let current = self.nav.current_url().unwrap_or("");
        // (No action is the page itself, not its base.)
        let action = if data.action.trim().is_empty() {
            current.split('#').next().unwrap_or("").to_string()
        } else {
            self.base_url()
                .and_then(|base| base.resolve(data.action.trim()))
                .map_or_else(|| data.action.clone(), |u| u.to_string())
        };
        if data.method == FormMethod::Post {
            self.mark_visited(&action);
            self.navigate_post(&action, encoded.into_bytes(), vfs);
        } else {
            let url = replace_query(&action, &encoded);
            self.mark_visited(&url);
            let initiator = self.nav.page_as_initiator();
            self.load_page(&url, vfs, crate::Landing::New, initiator, 0);
        }
    }

    /// The default action of a button.
    pub(super) fn press_button(&mut self, node: NodeId, kind: Kind, vfs: &dyn Vfs) {
        let Some(doc) = &self.document else { return };
        let form = controls::owner(doc, node);
        match (kind, form) {
            (Kind::Submit, Some(form)) => self.submit(form, Some(node), true, vfs),
            (Kind::Reset, Some(form)) => self.reset_form(form),
            _ => {},
        }
    }
}

/// A GET form's target: `action` with its query replaced by `query`
/// and its fragment kept (HTML "mutate action URL"). Appending instead
/// stacked `?q=a&q=b&...` on every resubmit of a results page, and put
/// the query after a `#fragment`.
fn replace_query(action: &str, query: &str) -> String {
    let (rest, fragment) = match action.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (action, None),
    };
    let base = rest.split_once('?').map_or(rest, |(base, _)| base);
    let mut url = base.to_string();
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    if let Some(fragment) = fragment {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::replace_query;

    #[test]
    fn get_form_replaces_the_action_query() {
        assert_eq!(replace_query("http://a/s", "q=x"), "http://a/s?q=x");
        assert_eq!(
            replace_query("http://a/s?q=old&p=2", "q=x"),
            "http://a/s?q=x"
        );
        assert_eq!(replace_query("http://a/s#top", "q=x"), "http://a/s?q=x#top");
        assert_eq!(replace_query("http://a/s?q=1", ""), "http://a/s");
    }
}
