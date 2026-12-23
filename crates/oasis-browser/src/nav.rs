//! Navigation controller: history stack, bookmarks, URL bar state.
//!
//! Page titles and URLs shown on the internal pages are page-controlled,
//! so they are HTML-escaped (`escape`); unescaped, a title such as
//! `</a><script>...` would run script inside them.

use crate::html::escape::escape;

/// Most back-history entries kept (older ones are dropped).
pub const MAX_HISTORY: usize = 100;

/// A single entry in the navigation history.
#[derive(Debug, Clone)]
pub struct BrowserHistoryEntry {
    pub url: String,
    pub title: String,
    pub scroll_y: i32,
    pub reader_mode: bool,
    pub timestamp: u64,
    /// The page whose link, form or script opened this one; `None` when
    /// the user did (URL bar, bookmark, home). Reloading the entry or
    /// returning to it repeats the request on that page's behalf, so
    /// `SameSite` cookies stay withheld.
    pub initiator: Option<String>,
    /// The loaded document that showed this entry, and by which number its
    /// scripts know the state they gave it (`history.pushState`).
    pub document: (u32, u32),
}

/// A bookmark.
#[derive(Debug, Clone, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
}

/// What `typed` in the URL bar asks for: an address, or with `search` (a URL
/// with `%s` for the words) a search for it. `None`: neither, so it is
/// relative to the current page. `secure`: whether `https` works.
pub(crate) fn typed_target(typed: &str, search: &str, secure: bool) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.starts_with(['/', '#', '.']) {
        return None;
    }
    let has_space = typed.contains(char::is_whitespace);
    // (With a space in it, too: an address can hold what is nobody's
    // business, like a token.)
    let scheme = typed.split_once(':').map_or("", |(scheme, _)| scheme);
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    let known = ["about", "data", "file", "javascript", "mailto", "vfs"];
    if is_scheme
        && (typed[scheme.len()..].starts_with("://")
            || known.iter().any(|k| scheme.eq_ignore_ascii_case(k)))
    {
        return Some(typed.to_string());
    }
    if is_foreign_path(typed) {
        return None;
    }
    let end = typed.find(['/', '?', '#']).unwrap_or(typed.len());
    let authority = &typed[..end];
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => (host, true),
        _ => (authority, false),
    };
    let is_name = |c: char| c.is_alphanumeric() || "-._[]:".contains(c);
    if !has_space && !host.is_empty() && host.chars().all(is_name) {
        let ip = host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok();
        let local = ip || host.eq_ignore_ascii_case("localhost");
        // (`notes.html` is a file next to the page.)
        let last = host.rsplit('.').next().unwrap_or("");
        let is_file = end == typed.len()
            && !port
            && matches!(
                last,
                "html" | "htm" | "txt" | "gmi" | "css" | "js" | "png" | "jpg"
            );
        // (`3.14` is a number.)
        let dotted = host.contains('.') && last.contains(|c: char| !c.is_ascii_digit());
        if local || port || dotted && !is_file {
            let scheme = if secure && !local && !port {
                "https"
            } else {
                "http"
            };
            return Some(format!("{scheme}://{typed}"));
        }
        if is_file {
            return None;
        }
    }
    let query = crate::forms::url_encode(typed);
    search.contains("%s").then(|| search.replace("%s", &query))
}

/// Whether `typed` is a path of the computer the shell runs on (`C:\x`,
/// `\\server\x`, `~/x`): neither the browser's to open nor for a search
/// engine or the site shown to know.
pub(crate) fn is_foreign_path(typed: &str) -> bool {
    let typed = typed.trim_start();
    let drive = matches!(typed.as_bytes(), [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic());
    drive || typed.starts_with("\\\\") || typed.starts_with("~/")
}

/// Navigation controller managing history and bookmarks.
pub struct NavigationController {
    back_stack: Vec<BrowserHistoryEntry>,
    forward_stack: Vec<BrowserHistoryEntry>,
    current: Option<BrowserHistoryEntry>,
    home_url: String,
    bookmarks: Vec<Bookmark>,
}

impl NavigationController {
    pub fn new(home_url: &str) -> Self {
        Self {
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            current: None,
            home_url: home_url.to_string(),
            bookmarks: Vec::new(),
        }
    }

    /// Navigate to a new URL. Pushes current page to back stack,
    /// clears forward stack.
    pub fn navigate(&mut self, url: &str, title: &str) {
        if let Some(entry) = self.current.take() {
            self.back_stack.push(entry);
            // A script location loop navigates every tick; keep the
            // most recent entries only.
            if self.back_stack.len() > MAX_HISTORY {
                self.back_stack.remove(0);
            }
        }
        self.forward_stack.clear();
        self.current = Some(BrowserHistoryEntry {
            url: url.to_string(),
            title: title.to_string(),
            scroll_y: 0,
            reader_mode: false,
            timestamp: 0,
            initiator: None,
            document: (0, 0),
        });
    }

    /// The entry before the current one.
    pub(crate) fn peek_back(&self) -> Option<&BrowserHistoryEntry> {
        self.back_stack.last()
    }

    /// The entry after the current one.
    pub(crate) fn peek_forward(&self) -> Option<&BrowserHistoryEntry> {
        self.forward_stack.last()
    }

    /// Go back in history. Returns the URL to load, or None.
    pub fn go_back(&mut self) -> Option<BrowserHistoryEntry> {
        let prev = self.back_stack.pop()?;
        if let Some(current) = self.current.take() {
            self.forward_stack.push(current);
        }
        self.current = Some(prev.clone());
        Some(prev)
    }

    /// Go forward in history. Returns the URL to load, or None.
    pub fn go_forward(&mut self) -> Option<BrowserHistoryEntry> {
        let next = self.forward_stack.pop()?;
        if let Some(current) = self.current.take() {
            self.back_stack.push(current);
        }
        self.current = Some(next.clone());
        Some(next)
    }

    /// Get the current URL, if any.
    pub fn current_url(&self) -> Option<&str> {
        self.current.as_ref().map(|e| e.url.as_str())
    }

    /// Get the current page title, if any.
    pub fn current_title(&self) -> Option<&str> {
        self.current.as_ref().map(|e| e.title.as_str())
    }

    /// The current entry's [`BrowserHistoryEntry::document`].
    pub fn current_document(&self) -> (u32, u32) {
        self.current.as_ref().map_or((0, 0), |e| e.document)
    }

    /// Set the current entry's [`BrowserHistoryEntry::document`].
    pub fn set_document(&mut self, document: u32, state: u32) {
        if let Some(entry) = self.current.as_mut() {
            entry.document = (document, state);
        }
    }

    /// Change the current entry's address (`history.replaceState`).
    pub fn replace_url(&mut self, url: &str) {
        if let Some(entry) = self.current.as_mut() {
            entry.url = url.to_string();
        }
    }

    /// Where the current page was scrolled to when it was left.
    pub fn current_scroll(&self) -> i32 {
        self.current.as_ref().map_or(0, |e| e.scroll_y)
    }

    /// How many entries there are, after a page was loaded: into a new
    /// entry (`push`) or the current one.
    #[cfg(feature = "javascript")]
    pub(crate) fn len_after_load(&self, push: bool) -> u32 {
        let back = self.back_stack.len() + usize::from(self.current.is_some());
        (if push {
            back + 1
        } else {
            back + self.forward_stack.len()
        }) as u32
    }

    /// The current entry's [`BrowserHistoryEntry::initiator`].
    pub fn current_initiator(&self) -> Option<&str> {
        self.current.as_ref()?.initiator.as_deref()
    }

    /// Set the current entry's [`BrowserHistoryEntry::initiator`].
    pub fn set_initiator(&mut self, initiator: Option<String>) {
        if let Some(entry) = self.current.as_mut() {
            entry.initiator = initiator;
        }
    }

    /// The current page as the initiator of a navigation it starts. The
    /// browser's own bookmarks and history pages act for the user.
    pub fn page_as_initiator(&self) -> Option<String> {
        const OWN_PAGES: [&str; 4] = [
            "vfs://bookmarks",
            "oasis://bookmarks",
            "vfs://history",
            "oasis://history",
        ];
        self.current_url()
            .filter(|url| !OWN_PAGES.contains(url))
            .map(String::from)
    }

    /// Update the current page's scroll position (for restoring
    /// on back-nav).
    pub fn update_scroll(&mut self, scroll_y: i32) {
        if let Some(entry) = self.current.as_mut() {
            entry.scroll_y = scroll_y;
        }
    }

    /// Update the current page's reader mode state.
    pub fn update_reader_mode(&mut self, reader_mode: bool) {
        if let Some(entry) = self.current.as_mut() {
            entry.reader_mode = reader_mode;
        }
    }

    /// Update the current page's title (after page load completes).
    pub fn update_title(&mut self, title: &str) {
        if let Some(entry) = self.current.as_mut() {
            entry.title = title.to_string();
        }
    }

    /// Check if back navigation is possible.
    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    /// Check if forward navigation is possible.
    pub fn can_go_forward(&self) -> bool {
        !self.forward_stack.is_empty()
    }

    /// Add a bookmark for the current page.
    pub fn add_bookmark(&mut self) {
        if let Some(entry) = &self.current
            && !self.is_bookmarked()
        {
            self.bookmarks.push(Bookmark {
                url: entry.url.clone(),
                title: entry.title.clone(),
            });
        }
    }

    /// Replace the bookmarks, e.g. with those a host saved.
    pub fn set_bookmarks(&mut self, bookmarks: Vec<Bookmark>) {
        self.bookmarks = bookmarks;
    }

    /// Remove a bookmark by URL.
    pub fn remove_bookmark(&mut self, url: &str) {
        self.bookmarks.retain(|bm| bm.url != url);
    }

    /// Check if the current URL is bookmarked.
    pub fn is_bookmarked(&self) -> bool {
        let Some(entry) = &self.current else {
            return false;
        };
        self.bookmarks.iter().any(|bm| bm.url == entry.url)
    }

    /// Get all bookmarks.
    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    /// Get history entries (most recent first).
    ///
    /// Returns the current page followed by back-stack entries in
    /// reverse chronological order.
    pub fn history(&self) -> Vec<&BrowserHistoryEntry> {
        let mut entries: Vec<&BrowserHistoryEntry> = Vec::new();
        if let Some(current) = &self.current {
            entries.push(current);
        }
        for entry in self.back_stack.iter().rev() {
            entries.push(entry);
        }
        entries
    }

    /// Set the home URL.
    pub fn set_home(&mut self, url: &str) {
        self.home_url = url.to_string();
    }

    /// Get the home URL.
    pub fn home_url(&self) -> &str {
        &self.home_url
    }

    /// Generate HTML for the bookmarks page.
    pub fn bookmarks_page_html(&self) -> String {
        let mut html = String::from(
            "<html><head><title>Bookmarks</title></head><body>\
             <h1>Bookmarks</h1><ul>",
        );
        for bm in &self.bookmarks {
            let label = if bm.title.is_empty() {
                &bm.url
            } else {
                &bm.title
            };
            html.push_str(&format!(
                "<li><a href=\"{}\">{}</a></li>",
                escape(&bm.url),
                escape(label)
            ));
        }
        html.push_str("</ul></body></html>");
        html
    }

    /// Generate HTML for the history page.
    pub fn history_page_html(&self) -> String {
        let mut html = String::from(
            "<html><head><title>History</title></head><body>\
             <h1>History</h1><ul>",
        );
        for entry in self.history() {
            let label = if entry.title.is_empty() {
                &entry.url
            } else {
                &entry.title
            };
            html.push_str(&format!(
                "<li><a href=\"{}\">{}</a></li>",
                escape(&entry.url),
                escape(label)
            ));
        }
        html.push_str("</ul></body></html>");
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_pages_escape_page_controlled_text() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("http://a.test/?q=\"x\"", "</a><script>alert(1)</script>");
        nav.navigate("http://b.test/", "B");
        let html = nav.history_page_html();
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;/a&gt;&lt;script&gt;"), "{html}");
        assert!(html.contains("q=&quot;x&quot;"), "{html}");
    }

    /// Regression: the back stack grew without bound (a script
    /// `location` loop navigates every tick).
    #[test]
    fn back_history_is_capped() {
        let mut nav = NavigationController::new("about:home");
        for i in 0..(MAX_HISTORY * 3) {
            nav.navigate(&format!("https://a.test/{i}"), "p");
        }
        assert_eq!(nav.back_stack.len(), MAX_HISTORY);
        let prev = nav.go_back().expect("has history");
        assert_eq!(prev.url, format!("https://a.test/{}", MAX_HISTORY * 3 - 2));
    }

    #[test]
    fn navigate_pushes_to_back_stack() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.navigate("https://b.com", "B");

        assert!(nav.can_go_back());
        assert_eq!(nav.current_url(), Some("https://b.com"));
    }

    #[test]
    fn go_back_restores_previous_entry() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.navigate("https://b.com", "B");

        let entry = nav.go_back().unwrap();
        assert_eq!(entry.url, "https://a.com");
        assert_eq!(entry.title, "A");
        assert_eq!(nav.current_url(), Some("https://a.com"));
    }

    #[test]
    fn go_forward_after_go_back() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.navigate("https://b.com", "B");
        nav.go_back();

        assert!(nav.can_go_forward());
        let entry = nav.go_forward().unwrap();
        assert_eq!(entry.url, "https://b.com");
        assert_eq!(nav.current_url(), Some("https://b.com"));
    }

    #[test]
    fn forward_stack_cleared_on_new_navigation() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.navigate("https://b.com", "B");
        nav.go_back();
        assert!(nav.can_go_forward());

        nav.navigate("https://c.com", "C");
        assert!(!nav.can_go_forward());
    }

    #[test]
    fn can_go_back_and_forward() {
        let mut nav = NavigationController::new("about:home");
        assert!(!nav.can_go_back());
        assert!(!nav.can_go_forward());

        nav.navigate("https://a.com", "A");
        assert!(!nav.can_go_back());

        nav.navigate("https://b.com", "B");
        assert!(nav.can_go_back());
        assert!(!nav.can_go_forward());

        nav.go_back();
        assert!(!nav.can_go_back());
        assert!(nav.can_go_forward());
    }

    #[test]
    fn add_remove_bookmarks() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.add_bookmark();

        assert_eq!(nav.bookmarks().len(), 1);
        assert_eq!(nav.bookmarks()[0].url, "https://a.com");
        assert_eq!(nav.bookmarks()[0].title, "A");

        nav.remove_bookmark("https://a.com");
        assert!(nav.bookmarks().is_empty());
    }

    #[test]
    fn is_bookmarked_check() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        assert!(!nav.is_bookmarked());

        nav.add_bookmark();
        assert!(nav.is_bookmarked());

        // Duplicate add is a no-op.
        nav.add_bookmark();
        assert_eq!(nav.bookmarks().len(), 1);
    }

    #[test]
    fn update_scroll_position_on_current_entry() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.update_scroll(150);

        nav.navigate("https://b.com", "B");
        let entry = nav.go_back().unwrap();
        assert_eq!(entry.scroll_y, 150);
    }

    #[test]
    fn what_is_typed_is_an_address_or_a_search() {
        let to = |typed| typed_target(typed, "https://s.test/?q=%s", true);
        for (typed, want) in [
            ("https://a.com/x?key=1 2", "https://a.com/x?key=1 2"),
            ("vfs:/home/x y", "vfs:/home/x y"),
            ("data:text/html,a b", "data:text/html,a b"),
            ("Localhost", "http://Localhost"),
            ("3.14", "https://s.test/?q=3.14"),
            ("std::vec", "https://s.test/?q=std%3A%3Avec"),
            (
                "why http://a.com",
                "https://s.test/?q=why+http%3A%2F%2Fa.com",
            ),
            (" gemini://a.space/ ", "gemini://a.space/"),
            ("about:blank", "about:blank"),
            ("a.com", "https://a.com"),
            ("a.com/b?c=1.2", "https://a.com/b?c=1.2"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("10.0.0.1", "http://10.0.0.1"),
            ("[::1]:80", "http://[::1]:80"),
            ("nas:8000", "http://nas:8000"),
            ("rust", "https://s.test/?q=rust"),
            ("what is 1.5?", "https://s.test/?q=what+is+1.5%3F"),
            ("a & b", "https://s.test/?q=a+%26+b"),
        ] {
            assert_eq!(to(typed).as_deref(), Some(want), "{typed}");
        }
        for relative in [
            "",
            "/x",
            "#top",
            "../a.html",
            "page2.html",
            "C:\\a b.txt",
            "~/a",
        ] {
            assert_eq!(to(relative), None, "{relative}");
        }
        assert_eq!(
            typed_target("a.com", "", false).as_deref(),
            Some("http://a.com")
        );
        assert_eq!(typed_target("some words", "", true), None);
    }

    #[test]
    fn history_listing() {
        let mut nav = NavigationController::new("about:home");
        nav.navigate("https://a.com", "A");
        nav.navigate("https://b.com", "B");
        nav.navigate("https://c.com", "C");

        let history = nav.history();
        assert_eq!(history.len(), 3);
        // Most recent first.
        assert_eq!(history[0].url, "https://c.com");
        assert_eq!(history[1].url, "https://b.com");
        assert_eq!(history[2].url, "https://a.com");
    }

    mod prop {
        use super::*;
        use proptest::prelude::*;

        fn arb_url() -> impl Strategy<Value = String> {
            "[a-z]{3,10}".prop_map(|s| format!("https://{s}.com"))
        }

        fn arb_urls(min: usize, max: usize) -> impl Strategy<Value = Vec<String>> {
            proptest::collection::vec(arb_url(), min..max)
        }

        proptest! {
            #[test]
            fn current_url_equals_last_navigated(urls in arb_urls(1, 20)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                prop_assert_eq!(nav.current_url(), Some(urls.last().unwrap().as_str()));
            }

            #[test]
            fn back_then_forward_returns_to_same(urls in arb_urls(2, 10)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                let before_back = nav.current_url().unwrap().to_string();
                nav.go_back().unwrap();
                nav.go_forward().unwrap();
                prop_assert_eq!(nav.current_url().unwrap(), before_back.as_str());
            }

            #[test]
            fn history_length_equals_navigations(urls in arb_urls(1, 20)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                let history = nav.history();
                prop_assert_eq!(history.len(), urls.len());
            }

            #[test]
            fn navigate_clears_forward_stack(urls in arb_urls(3, 10)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                nav.go_back();
                prop_assert!(nav.can_go_forward());
                nav.navigate("https://new.com", "New");
                prop_assert!(!nav.can_go_forward());
            }

            #[test]
            fn can_go_back_all_the_way(urls in arb_urls(1, 20)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                // Go back urls.len()-1 times (first navigate sets current, rest push to back).
                let mut back_count = 0;
                while nav.can_go_back() {
                    nav.go_back();
                    back_count += 1;
                }
                prop_assert_eq!(back_count, urls.len() - 1);
                // Now current should be the first URL.
                prop_assert_eq!(nav.current_url().unwrap(), urls[0].as_str());
            }

            #[test]
            fn can_go_forward_all_the_way(urls in arb_urls(2, 10)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                // Go all the way back.
                while nav.can_go_back() {
                    nav.go_back();
                }
                // Now go all the way forward.
                let mut fwd_count = 0;
                while nav.can_go_forward() {
                    nav.go_forward();
                    fwd_count += 1;
                }
                prop_assert_eq!(fwd_count, urls.len() - 1);
                prop_assert_eq!(nav.current_url().unwrap(), urls.last().unwrap().as_str());
            }

            #[test]
            fn bookmark_add_is_idempotent(url in arb_url()) {
                let mut nav = NavigationController::new("about:home");
                nav.navigate(&url, "Title");
                nav.add_bookmark();
                nav.add_bookmark();
                nav.add_bookmark();
                prop_assert_eq!(nav.bookmarks().len(), 1);
            }

            #[test]
            fn scroll_position_preserved_on_back(
                urls in arb_urls(2, 5),
                scroll in 0i32..10000,
            ) {
                let mut nav = NavigationController::new("about:home");
                nav.navigate(&urls[0], "A");
                nav.update_scroll(scroll);
                nav.navigate(&urls[1], "B");
                let entry = nav.go_back().unwrap();
                prop_assert_eq!(entry.scroll_y, scroll);
            }

            /// History length is always bounded by the number of
            /// navigations performed.
            #[test]
            fn history_length_bounded_by_navigations(urls in arb_urls(1, 50)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                let history = nav.history();
                prop_assert!(
                    history.len() <= urls.len(),
                    "history length {} should be <= navigations {}",
                    history.len(), urls.len()
                );
            }

            /// Multiple back-then-forward navigations always return
            /// to the same URL.
            #[test]
            fn repeated_back_forward_is_stable(urls in arb_urls(3, 10)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                let original = nav.current_url().unwrap().to_string();
                // Go back and forward multiple times.
                for _ in 0..3 {
                    nav.go_back().unwrap();
                    nav.go_forward().unwrap();
                    prop_assert_eq!(
                        nav.current_url().unwrap(), original.as_str(),
                        "back+forward should return to same URL"
                    );
                }
            }

            /// After going back n times and forward n times, we end
            /// at the last URL again.
            #[test]
            fn back_n_forward_n_returns_to_end(urls in arb_urls(2, 10)) {
                let mut nav = NavigationController::new("about:home");
                for url in &urls {
                    nav.navigate(url, "");
                }
                let last_url = nav.current_url().unwrap().to_string();
                let n = urls.len() - 1;
                for _ in 0..n {
                    nav.go_back();
                }
                for _ in 0..n {
                    nav.go_forward();
                }
                prop_assert_eq!(
                    nav.current_url().unwrap(), last_url.as_str()
                );
            }

            /// go_back returns None when back stack is empty.
            #[test]
            fn go_back_none_when_empty(url in arb_url()) {
                let mut nav = NavigationController::new("about:home");
                nav.navigate(&url, "");
                prop_assert!(nav.go_back().is_none());
            }
        }
    }
}
