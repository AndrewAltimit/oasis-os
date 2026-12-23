//! Telling the page's scripts what happens. Without JavaScript nothing is
//! told, and nothing prevented.
//!
//! Every call into the page goes through `JsEngine::with_context_guarded`,
//! so that a runaway handler (`onclick="while(1){}"`) is interrupted after
//! the engine's execution budget instead of freezing the OS.

use super::*;

/// How a key is called in `KeyboardEvent.key`.
fn key_name(key: Key) -> Option<String> {
    let name = match key {
        Key::Char(c) => return Some(c.to_string()),
        Key::F(n) => return Some(format!("F{n}")),
        Key::Space => " ",
        Key::Enter => "Enter",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(name.to_string())
}

/// How the physical key of `name` is called in `KeyboardEvent.code`.
fn key_code(name: &str) -> String {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(' '), None) => "Space".to_string(),
        (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
        (_, None) => String::new(),
        _ => name.to_string(),
    }
}

impl BrowserWidget {
    /// Dispatch an event to `node`, with the members of the JSON object
    /// `init`, and do what the page did in response. Returns whether it
    /// prevented the default action.
    #[cfg(feature = "javascript")]
    fn fire_with(&mut self, node: NodeId, kind: &str, init: &str) -> bool {
        let prevented = self.call_page("__oasis_fire", (node as i32, kind, init));
        self.after_script();
        prevented
    }

    #[cfg(not(feature = "javascript"))]
    fn fire_with(&mut self, _node: NodeId, _kind: &str, _init: &str) -> bool {
        false
    }

    /// Call one of the functions `bootstrap.js` has for the host.
    #[cfg(feature = "javascript")]
    pub(super) fn call_page<A>(&self, function: &str, args: A) -> bool
    where
        A: for<'js> oasis_js::rquickjs::function::IntoArgs<'js>,
    {
        use oasis_js::rquickjs;
        let Some(engine) = &self.js_engine else {
            return false;
        };
        self.tell_page();
        engine
            .with_context_guarded(|ctx| -> rquickjs::Result<bool> {
                let Ok(call) = ctx.globals().get::<_, rquickjs::Function>(function) else {
                    return Ok(false);
                };
                call.call(args)
            })
            .unwrap_or(false)
    }

    /// Follow what a script did to the document and the focus.
    #[cfg(feature = "javascript")]
    pub(crate) fn after_script(&mut self) {
        if self.js_engine.is_none() {
            return;
        }
        self.apply_js_dom_mutations();
        let focus = usize::try_from(self.js_page.focus.get()).ok();
        self.adopt_focus(focus);
        // (Something that cannot have it.)
        self.js_page
            .focus
            .set(self.focused_node.map_or(-1, |n| n as i32));
        self.sync_edit();
        if let Some((start, end)) = self.js_page.wanted_selection.take()
            && let Some(e) = &mut self.edit
        {
            let byte = |at: u32| {
                let mut units = 0;
                let past = |c: &(usize, char)| {
                    units += c.1.len_utf16() as u32;
                    units > at
                };
                let text = e.edit.text();
                text.char_indices().find(past).map_or(text.len(), |c| c.0)
            };
            let (start, end) = (byte(start), byte(end));
            e.edit.select(start, end);
            self.full_repaint_needed = true;
        }
    }

    /// Let scripts know what they can ask about the page: the selection in
    /// the edited control, the viewport and where elements are.
    #[cfg(feature = "javascript")]
    pub(crate) fn tell_page(&self) {
        let page = &self.js_page;
        let units =
            |e: &crate::forms::TextEdit, at: usize| e.text()[..at].encode_utf16().count() as u32;
        page.selection.set(self.edit.as_ref().map_or((0, 0), |e| {
            let caret = e.edit.caret();
            let (lo, hi) = e.edit.selection().unwrap_or((caret, caret));
            (units(&e.edit, lo), units(&e.edit, hi))
        }));
        let css = |v: i32| v as f32 / self.config.zoom_level;
        page.viewport.set(self.css_viewport());
        page.scroll
            .set((css(self.scroll.scroll_x), css(self.scroll.scroll_y)));
        page.max_scroll.set(css(self.scroll.max_scroll()));
        page.history_length.set(self.nav.len_after_load(false));
        if self.js_boxes_stale.replace(false) {
            fn collect(b: &LayoutBox, zoom: f32, out: &mut Vec<Option<[f32; 4]>>) {
                if let Some(slot) = b.node.and_then(|n| out.get_mut(n)) {
                    let r = b.dimensions.border_box();
                    let (x, y) = (r.x / zoom, r.y / zoom);
                    let (right, bottom) = (x + r.width / zoom, y + r.height / zoom);
                    // (An inline element can have several boxes.)
                    *slot = Some(match *slot {
                        None => [x, y, right - x, bottom - y],
                        Some([x0, y0, w, h]) => {
                            let (l, t) = (x.min(x0), y.min(y0));
                            [l, t, right.max(x0 + w) - l, bottom.max(y0 + h) - t]
                        },
                    });
                }
                b.children.iter().for_each(|c| collect(c, zoom, out));
            }
            let mut boxes = page.boxes.borrow_mut();
            boxes.clear();
            boxes.resize(self.styles.len(), None);
            if let Some(root) = &self.layout_root {
                collect(root, self.config.zoom_level, &mut boxes);
            }
        }
    }

    /// The `resize` and `scroll` events.
    #[cfg(feature = "javascript")]
    pub(crate) fn tell_view_changes(&mut self) {
        let now = ((self.window_w, self.window_h), self.scroll.scroll_y);
        let before = std::mem::replace(&mut self.js_view, now);
        if self.js_engine.is_none() || before == now {
            return;
        }
        if before.0 != now.0 {
            self.call_page("__oasis_fire", (-1, "resize", "{}"));
        }
        if before.1 != now.1 {
            let root = self.document.as_ref().map_or(-1, |d| d.root as i32);
            self.call_page("__oasis_fire", (root, "scroll", "{}"));
        }
        self.after_script();
    }

    pub(super) fn fire(&mut self, node: NodeId, kind: &str) -> bool {
        self.fire_with(node, kind, "{}")
    }

    /// The `input` event of a control. `kind`: the `inputType`.
    pub(super) fn fire_input(&mut self, node: NodeId, kind: &str) {
        self.fire_with(node, "input", &format!("{{\"inputType\":\"{kind}\"}}"));
    }

    pub(super) fn fire_submit(&mut self, form: NodeId, submitter: Option<NodeId>) -> bool {
        let submitter = submitter.map_or(-1, |n| n as i32);
        self.fire_with(form, "submit", &format!("{{\"submitter\":{submitter}}}"))
    }

    /// A point of the screen for scripts: from the corner of the viewport,
    /// in CSS pixels.
    fn client_point(&self, x: i32, y: i32) -> (i32, i32) {
        let css = |v: i32| (v as f32 / self.config.zoom_level) as i32;
        let top = self.window_y + self.config.url_bar_height as i32;
        (css(x - self.window_x), css(y - top))
    }

    /// `node`, or the element a text is in: pointer events go to elements.
    fn element_at(&self, node: NodeId) -> NodeId {
        let doc = self.document.as_ref();
        doc.filter(|doc| doc.element(node).is_none())
            .and_then(|doc| doc.nodes.get(node)?.parent)
            .unwrap_or(node)
    }

    pub(super) fn fire_mouse(&mut self, node: NodeId, kind: &str, x: i32, y: i32) -> bool {
        let (x, y) = self.client_point(x, y);
        self.fire_with(
            self.element_at(node),
            kind,
            &format!("{{\"clientX\":{x},\"clientY\":{y},\"detail\":1}}"),
        )
    }

    pub(super) fn fire_click(&mut self, node: NodeId, at: Option<(i32, i32)>) -> bool {
        match at {
            Some((x, y)) => self.fire_mouse(node, "click", x, y),
            None => self.fire(node, "click"),
        }
    }

    /// A key event at what has the focus, or the body.
    fn fire_key_event(&mut self, kind: &str, name: &str, mods: Modifiers) -> bool {
        let Some(node) = self.focused_node.or(self.body_node_id) else {
            return false;
        };
        let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let (key, code) = (quote(name), quote(&key_code(name)));
        let held = |m: Modifiers| mods.intersects(m);
        let init = format!(
            "{{\"key\":\"{key}\",\"code\":\"{code}\",\"ctrlKey\":{},\"shiftKey\":{},\
             \"altKey\":{},\"metaKey\":{}}}",
            held(Modifiers::CTRL),
            held(Modifiers::SHIFT),
            held(Modifiers::ALT),
            held(Modifiers::SUPER),
        );
        self.fire_with(node, kind, &init)
    }

    /// Let the page have a key that types nothing. Returns whether it
    /// prevented what the key does.
    pub(super) fn fire_key(&mut self, key: Key, mods: Modifiers) -> bool {
        let Some(name) = key_name(key) else {
            return false;
        };
        let prevented = self.fire_key_event("keydown", &name, mods);
        self.fire_key_event("keyup", &name, mods);
        prevented
    }

    /// Let the page have a typed character, `then` do what it does.
    pub(super) fn fire_char(&mut self, c: char, then: impl FnOnce(&mut Self)) {
        if c.is_control() {
            return then(self);
        }
        let name = c.to_string();
        if !self.fire_key_event("keydown", &name, Modifiers::NONE) {
            then(self);
        }
        self.fire_key_event("keyup", &name, Modifiers::NONE);
    }

    /// Move the focus with its `blur` and `focus` events.
    pub(super) fn fire_focus(&mut self, node: Option<NodeId>) {
        #[cfg(feature = "javascript")]
        if self.js_engine.is_some() {
            self.call_page("__oasis_set_focus", (node.map_or(-1, |n| n as i32),));
            self.after_script();
            return;
        }
        self.adopt_focus(node);
    }

    /// The pointer moved over `node`: `mouseover`, `mousemove`, ...
    #[cfg(feature = "javascript")]
    pub(super) fn fire_pointer(&mut self, node: Option<NodeId>, x: i32, y: i32) {
        if self.js_engine.is_none() {
            return;
        }
        let (x, y) = self.client_point(x, y);
        let node = node.map(|n| self.element_at(n));
        self.call_page("__oasis_pointer", (node.map_or(-1, |n| n as i32), x, y));
        self.after_script();
    }
}
