//! Copy and paste in the URL bar, the find bar and form fields. The host
//! owns the clipboard and decides which keys mean what.

use crate::forms::controls::Kind;
use crate::{BrowserWidget, Focus};

impl BrowserWidget {
    /// Insert pasted `text` where typing goes, over what is selected. A URL
    /// loses its line breaks (long ones arrive wrapped), a one-line field
    /// gets spaces for them. Scripts see one `input` event.
    pub fn paste(&mut self, text: &str) {
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        let node = self.edit.as_ref().map(|e| e.node);
        if self.focus == Focus::Content && node.and_then(|n| self.usable(n)) != Some(Kind::TextArea)
        {
            text = text.trim_end_matches('\n').replace('\n', " ");
        }
        self.replace_selection(&text, "insertFromPaste");
    }

    /// The text to copy: what is selected, which `cut` also removes. With
    /// nothing selected all of the text is, except to cut it from a field. A
    /// password stays where it is.
    pub fn copy(&mut self, cut: bool) -> Option<String> {
        let in_page = self.focus == Focus::Content;
        // (Also one that is not on the screen now.)
        let is_password = |node| {
            let e = self.document.as_ref()?.element(node)?;
            Some(e.get_attribute("type")?.eq_ignore_ascii_case("password"))
        };
        let node = self.edit.as_ref().map(|e| e.node);
        if in_page && node.and_then(is_password) == Some(true) {
            return None;
        }
        let edit = self.text_with_focus()?;
        if edit.selection().is_none() {
            if cut && in_page {
                return None;
            }
            edit.select_all();
        }
        let text = edit.selected().to_string();
        self.full_repaint_needed = true;
        if text.is_empty() {
            return None;
        }
        if cut {
            self.replace_selection("", "deleteByCut");
        }
        Some(text)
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
        bw
    }

    #[test]
    fn urls_paste_over_the_selection_and_copy_back() {
        let mut bw = page("");
        bw.focus_url_bar();
        bw.paste(" http://b.test/\nlong \n");
        assert_eq!(bw.url_edit.text(), "http://b.test/long");
        assert_eq!(bw.copy(false).as_deref(), Some("http://b.test/long"));
        assert_eq!(bw.copy(true).as_deref(), Some("http://b.test/long"));
        assert_eq!(bw.url_edit.text(), "");
        assert_eq!(bw.copy(false), None);
    }

    #[test]
    fn fields_take_what_they_can_hold() {
        let mut bw = page("<input autofocus value=ab maxlength=6>");
        assert_eq!(bw.copy(true), None, "only a selection is cut");
        bw.paste("cd\r\nefgh\n");
        assert_eq!(bw.copy(false).as_deref(), Some("abcd e"));
        let mut bw = page("<textarea autofocus></textarea>");
        bw.paste("one\r\ntwo");
        assert_eq!(bw.copy(false).as_deref(), Some("one\ntwo"));
        let mut bw = page("<input type=password autofocus>");
        bw.paste("secret");
        assert_eq!(bw.copy(false), None);
    }
}
