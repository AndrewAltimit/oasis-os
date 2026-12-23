//! In-page navigation: links, fragments, back / forward / home.

use super::*;
use crate::Landing;

impl BrowserWidget {
    /// Navigate to a URL the user chose (address bar, bookmarks),
    /// resolving relative references against the current page. For
    /// navigations the page itself asks for, see `follow_link`.
    pub fn navigate_to(&mut self, href: &str, vfs: &dyn Vfs) {
        let base = self.nav.current_url().and_then(Url::parse);
        self.navigate_resolved(href, base, vfs, None);
    }

    /// [`Self::navigate_to`] on behalf of the current page (a link, a
    /// script): a cross-site target does not get its `SameSite=Strict`
    /// cookies.
    pub(crate) fn follow_link(&mut self, href: &str, vfs: &dyn Vfs) {
        self.navigate_resolved(href, self.base_url(), vfs, self.nav.page_as_initiator());
    }

    /// What relative addresses in the page are relative to: its `<base>`, or
    /// its own address.
    pub(super) fn base_url(&self) -> Option<Url> {
        let page = Url::parse(self.nav.current_url()?)?;
        let doc = self.document.as_ref()?;
        let href = crate::forms::controls::within(doc, doc.root).find_map(|n| {
            let e = doc.element(n).filter(|e| e.tag.as_str() == "base")?;
            e.get_attribute("href")
        });
        href.and_then(|href| page.resolve(href)).or(Some(page))
    }

    /// Whether `href` is not for the browser, which the user is then told.
    pub(super) fn refuse_foreign(&mut self, href: &str) -> bool {
        let Some(scheme) = foreign_scheme(href) else {
            return false;
        };
        // (`href="javascript:void(0)"` is for doing nothing.)
        if scheme != "javascript" {
            self.show_notice(None, format!("Cannot open {scheme}: links"));
        }
        true
    }

    /// Remember an address for `:visited`, within limits: a page can go to a
    /// new one every frame.
    pub(super) fn mark_visited(&mut self, url: &str) {
        const MOST: usize = 10_000;
        const LONGEST: usize = 2048;
        if url.len() > LONGEST {
            return;
        }
        if self.visited_urls.len() >= MOST {
            self.visited_urls.clear();
        }
        self.visited_urls.insert(url.to_string());
    }

    fn navigate_resolved(
        &mut self,
        href: &str,
        base: Option<Url>,
        vfs: &dyn Vfs,
        initiator: Option<String>,
    ) {
        if self.refuse_foreign(href) {
            return;
        }
        let resolved = base
            .and_then(|base| base.resolve(href))
            .map_or_else(|| href.to_string(), |u| u.to_string());
        self.mark_visited(&resolved);

        // Remember where the user was on the page being left, so Back
        // returns to the same spot.
        self.nav.update_scroll(self.scroll.scroll_y);

        // Same-document fragment navigation (`#section` links): push a
        // history entry and scroll to the target without refetching or
        // re-running the page's scripts.
        if let Some((_, fragment)) = resolved.split_once('#')
            && self.is_same_document(self.nav.current_url(), &resolved)
        {
            let fragment = fragment.to_string();
            let from = self.nav.current_url().unwrap_or("").to_string();
            if from != resolved {
                self.push_same_document(&resolved, 0);
            }
            self.scroll_to_fragment(&fragment);
            self.tell_traversed(&from, &resolved, 0, false);
            return;
        }

        self.load_page(&resolved, vfs, Landing::New, initiator, 0);
    }

    /// A new history entry for the document being shown.
    pub(crate) fn push_same_document(&mut self, url: &str, state: u32) {
        let title = self.nav.current_title().unwrap_or("").to_string();
        // Still the same document, so still opened by the same page.
        let opener = self.nav.current_initiator().map(String::from);
        self.nav.navigate(url, &title);
        self.nav.set_initiator(opener);
        self.nav.set_document(self.document_id, state);
    }

    /// Whether `url` addresses the currently loaded document (whose URL
    /// is `loaded`), ignoring any `#fragment` on either side.
    pub(super) fn is_same_document(&self, loaded: Option<&str>, url: &str) -> bool {
        if self.document.is_none() || self.loading_url().is_some() {
            return false;
        }
        let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
        loaded.is_some_and(|current| strip(current) == strip(url))
    }

    /// Scroll the page so the element targeted by `fragment` (an `id`,
    /// or a legacy `<a name>`) sits at the top of the viewport. An empty
    /// fragment or `#top` scrolls to the top. Returns `false` when no
    /// target exists (the scroll position is then left alone, as
    /// browsers do).
    pub(crate) fn scroll_to_fragment(&mut self, fragment: &str) -> bool {
        use crate::html::dom::{NodeKind, TagName};

        if fragment.is_empty() || fragment.eq_ignore_ascii_case("top") {
            self.scroll.scroll_to(0);
            return true;
        }
        let (Some(doc), Some(layout)) = (&self.document, &self.layout_root) else {
            return false;
        };
        let target = doc.get_element_by_id(fragment).or_else(|| {
            doc.nodes.iter().position(|n| {
                matches!(&n.kind, NodeKind::Element(e)
                    if e.tag == TagName::A && e.get_attribute("name") == Some(fragment))
            })
        });
        let Some(rect) = target.and_then(|nid| Self::find_node_rect(layout, nid)) else {
            return false;
        };
        let content_h = layout.scrollable_height() as i32;
        self.scroll.set_content_height(content_h);
        self.scroll.scroll_to(rect.y as i32);
        true
    }

    /// Go back in history.
    ///
    /// Prefers loading from cache when available to avoid re-fetching.
    pub fn go_back(&mut self, vfs: &dyn Vfs) {
        self.traverse(vfs, Landing::Back);
    }

    /// Go forward in history.
    ///
    /// Prefers loading from cache when available to avoid re-fetching.
    pub fn go_forward(&mut self, vfs: &dyn Vfs) {
        self.traverse(vfs, Landing::Forward);
    }

    fn traverse(&mut self, vfs: &dyn Vfs, to: Landing) {
        let entry = match to {
            Landing::Back => self.nav.peek_back(),
            _ => self.nav.peek_forward(),
        };
        let Some(entry) = entry.cloned() else { return };
        self.nav.update_scroll(self.scroll.scroll_y);
        if self.document.is_some() && entry.document.0 == self.document_id {
            // Another entry of the page being shown.
            self.cancel_loading();
            let from = self.nav.current_url().unwrap_or("").to_string();
            self.land(to);
            self.scroll.scroll_to(entry.scroll_y);
            self.tell_traversed(&from, &entry.url, entry.document.1, true);
        } else if !self.load_cached(&entry.url, to, entry.scroll_y) {
            self.load_page(&entry.url, vfs, to, entry.initiator, entry.scroll_y);
        }
    }

    /// Tell scripts that the page shows another history entry.
    #[allow(unused_variables)]
    pub(super) fn tell_traversed(&mut self, from: &str, to: &str, state: u32, popped: bool) {
        #[cfg(feature = "javascript")]
        if self.js_engine.is_some() {
            *self.js_page.location.borrow_mut() = to.to_string();
            self.call_page("__oasis_traversed", (from, to, state, popped));
            self.after_script();
        }
    }

    /// Navigate to the home page.
    pub fn go_home(&mut self, vfs: &dyn Vfs) {
        let url = self.nav.home_url().to_string();
        self.nav.update_scroll(self.scroll.scroll_y);
        self.navigate_vfs(&url, vfs);
    }
}

/// The scheme of an address that is not for the browser (`mailto:`).
fn foreign_scheme(href: &str) -> Option<String> {
    let (scheme, rest) = href.trim_start().split_once(':')?;
    let starts = scheme.starts_with(|c: char| c.is_ascii_alphabetic());
    if !starts
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    // (`localhost:8080` has none.)
    let is_port = rest.starts_with(|c: char| c.is_ascii_digit()) && scheme != "tel";
    let ours = [
        "http", "https", "gemini", "vfs", "oasis", "about", "data", "file",
    ];
    (!is_port && !ours.contains(&scheme.as_str())).then_some(scheme)
}
