//! Copy and paste in the URL bar and form fields. The host owns the
//! clipboard and decides which keys mean what.

use crate::BrowserWidget;
use crate::forms::{FormElement, FormKey, InputType};

impl BrowserWidget {
    /// Insert pasted `text` where typing goes. A URL loses its line breaks
    /// (long ones arrive wrapped), a one-line field gets spaces for them.
    /// Scripts see one `input` event.
    pub fn paste(&mut self, text: &str) {
        if self.url_bar_focused() {
            let text: String = text.trim().chars().filter(|c| !c.is_control()).collect();
            self.url_delete_selection();
            self.url_input.insert_str(self.url_cursor, &text);
            self.url_cursor += text.len();
            return;
        }
        let multiline = match self.form_manager.focused_field() {
            Some(FormElement::TextArea { .. }) => true,
            Some(FormElement::TextInput { .. }) => false,
            _ => return,
        };
        let text = text.replace("\r\n", "\n");
        let text = if multiline {
            text.as_str()
        } else {
            text.trim_end_matches('\n')
        };
        for c in text.chars() {
            let c = match c {
                '\n' if !multiline => ' ',
                '\n' | '\t' => c,
                c if c.is_control() => continue,
                c => c,
            };
            self.form_manager.handle_input(FormKey::Char(c));
        }
        self.sync_form_values_to_dom();
        #[cfg(feature = "javascript")]
        {
            if let (Some(engine), Some(nid)) = (&self.js_engine, self.focused_node) {
                Self::dispatch_js_event(engine, nid, "input");
            }
            self.apply_js_dom_mutations();
        }
    }

    /// The text to copy: the selected part of the URL (all of it when
    /// nothing is selected), which `cut` also removes, or the focused
    /// field's value. A password stays where it is.
    pub fn copy(&mut self, cut: bool) -> Option<String> {
        let text = if self.url_bar_focused() {
            if self.url_selection_range().is_none() {
                self.url_selection_anchor = Some(0);
                self.url_cursor = self.url_input.len();
            }
            let (lo, hi) = self.url_selection_range()?;
            let text = self.url_input[lo..hi].to_string();
            if cut {
                self.url_delete_selection();
            }
            text
        } else {
            match self.form_manager.focused_field()? {
                FormElement::TextInput {
                    input_type: InputType::Password,
                    ..
                } => return None,
                FormElement::TextInput { value, .. } | FormElement::TextArea { value, .. } => {
                    value.clone()
                },
                _ => return None,
            }
        };
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use crate::BrowserWidget;
    use crate::config::BrowserConfig;

    fn page(field: &str) -> BrowserWidget {
        let mut bw = BrowserWidget::new(BrowserConfig::default());
        bw.set_window(0, 0, 480, 272);
        bw.load_html(
            &format!("<form action=\"/s\">{field}</form>"),
            "http://t.test/",
        );
        bw.form_manager.focus_element(0, "q");
        bw
    }

    #[test]
    fn urls_paste_over_the_selection_and_copy_back() {
        let mut bw = page("");
        bw.focus_url_bar();
        bw.paste(" http://b.test/\nlong \n");
        assert_eq!(bw.url_input, "http://b.test/long");
        assert_eq!(bw.copy(false).as_deref(), Some("http://b.test/long"));
        assert_eq!(bw.copy(true).as_deref(), Some("http://b.test/long"));
        assert_eq!(bw.url_input, "");
        assert_eq!(bw.copy(false), None);
    }

    #[test]
    fn fields_take_what_they_can_hold() {
        let mut bw = page("<input name=q value=ab maxlength=6>");
        bw.paste("c\td\r\nefgh\n");
        assert_eq!(bw.copy(false).as_deref(), Some("abc\td "));
        let mut bw = page("<textarea name=q></textarea>");
        bw.paste("one\r\ntwo\u{7}");
        assert_eq!(bw.copy(false).as_deref(), Some("one\ntwo"));
        let mut bw = page("<input type=password name=q>");
        bw.paste("secret");
        assert_eq!(bw.copy(false), None);
    }
}
