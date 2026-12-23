//! Clicks on links, form controls, labels and summaries.

use super::*;
use crate::forms::controls::{self, Kind};

impl BrowserWidget {
    /// Handle a pointer click at window-relative coordinates.
    pub fn handle_click(&mut self, x: i32, y: i32, vfs: &dyn Vfs) {
        if self.popup.is_some() && self.click_popup(x, y) {
            return;
        }
        let double = self.is_double_click(x, y);
        if y - self.window_y < self.config.url_bar_height as i32 {
            self.click_chrome(x - self.window_x, double, vfs);
            return;
        }
        self.leave_url_bar();
        let Some(node) = self.node_at(x, y) else {
            self.set_focus(None);
            return;
        };

        let age = self.node_age(node);
        if !self.fire_mouse(node, "mousedown", x, y) {
            let doc = self.document.as_ref();
            let focus = doc.and_then(|doc| {
                controls::around(doc, node).find(|&n| controls::is_focusable(doc, n))
            });
            // (Pressing a label leaves the focus to its click.)
            self.set_focus(focus);
            self.place_caret(x, y, double);
        }
        self.fire_mouse(node, "mouseup", x, y);
        // (The page can have moved or removed it.)
        let is_there = |browser: &Self| {
            let doc = browser.document.as_ref();
            doc.is_some_and(|d| d.is_live(node)) && browser.node_age(node) == age
        };
        if !is_there(self) {
            return;
        }
        self.click_node(node, Some((x, y)), vfs);
        if double && is_there(self) {
            self.fire_mouse(node, "dblclick", x, y);
        }
    }

    /// Whether a click is the second at the same place.
    fn is_double_click(&mut self, x: i32, y: i32) -> bool {
        let now = web_time::Instant::now();
        let double = self.last_click.is_some_and(|(then, lx, ly)| {
            now.duration_since(then).as_millis() < 400 && (x - lx).abs() < 4 && (y - ly).abs() < 4
        });
        self.last_click = (!double).then_some((now, x, y));
        double
    }

    /// Convert a screen-space `(x, y)` click position into the layout
    /// tree's coordinate space.
    ///
    /// Paint shifts the layout tree by `window_origin + url_bar_height
    /// − scroll_offset` before drawing. `hit_test` expects raw layout
    /// coords, so every click-into-layout path has to undo that
    /// transform. Without this the hit rectangle of every element is
    /// off by the URL-bar height and clicks on inputs miss.
    pub(super) fn screen_to_layout(&self, screen_x: i32, screen_y: i32) -> (f32, f32) {
        let lx = (screen_x - self.window_x) as f32 + self.scroll.scroll_x as f32;
        let ly = (screen_y - self.window_y - self.config.url_bar_height as i32) as f32
            + self.scroll.scroll_y as f32;
        (lx, ly)
    }

    /// The link shown at a screen position: its `<a>` element and target.
    pub(crate) fn link_at(&self, x: i32, y: i32) -> Option<(NodeId, &str)> {
        let Some(layout) = &self.layout_root else {
            // (Pages without boxes: only the regions are known.)
            let (x, y) = (x as f32, y as f32);
            let link = self.link_map.iter().find(|l| {
                let r = l.rect;
                x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
            })?;
            return Some((link.node, &link.href));
        };
        let (lx, ly) = self.screen_to_layout(x, y);
        let hit = layout.hit_in(lx, ly, &self.scroll_view())?;
        let doc = self.document.as_ref()?;
        let around = std::iter::successors(Some(hit.node), |&n| doc.nodes.get(n)?.parent);
        hit.link
            .into_iter()
            .chain(around)
            .find_map(|n| Some((n, self.href_map.get(&n)?.as_str())))
    }

    /// The deepest element shown at a screen position. (The one around a
    /// text: events have no text nodes as targets.)
    pub(crate) fn node_at(&self, x: i32, y: i32) -> Option<NodeId> {
        let (lx, ly) = self.screen_to_layout(x, y);
        let hit = self
            .layout_root
            .as_ref()?
            .hit_test_in(lx, ly, &self.scroll_view())?;
        let node = self.document.as_ref()?.nodes.get(hit)?;
        match node.kind {
            crate::html::dom::NodeKind::Text(_) => node.parent,
            _ => Some(hit),
        }
    }

    /// The current scroll state of the page and the containers in it.
    pub(crate) fn scroll_view(&self) -> crate::layout::sticky::ScrollView<'_> {
        crate::layout::sticky::ScrollView {
            scroll: (self.scroll.scroll_x as f32, self.scroll.scroll_y as f32),
            size: (
                self.window_w as f32,
                self.config.content_height(self.window_h) as f32,
            ),
            nested: &self.nested_scroll_offsets,
        }
    }

    /// Click `node`, at a point or with the keyboard: tell the page, then
    /// do what the element does.
    pub(crate) fn click_node(&mut self, node: NodeId, at: Option<(i32, i32)>, vfs: &dyn Vfs) {
        // What a click does is known before the page can change it.
        let Some(doc) = &self.document else { return };
        let target = at
            .and_then(|(x, y)| self.link_at(x, y))
            .map(|(link, _)| Target::Link(link))
            .or_else(|| target_of(doc, node));
        // Boxes are toggled first, so that scripts see the new state.
        let mut before = None;
        if let Some(Target::Control(c, kind @ (Kind::Checkbox | Kind::Radio))) = target {
            if controls::is_disabled(doc, c) {
                return;
            }
            let group = controls::radio_group(doc, c);
            let checked = group.into_iter().find(|&n| controls::is_checked(doc, n));
            let was = controls::is_checked(doc, c);
            before = Some((c, was, checked.filter(|&n| n != c)));
            let on = kind == Kind::Radio || !was;
            if on != was {
                self.edit_document(|doc| controls::set_checked(doc, c, on));
                self.restyle_all();
            }
        } else if let Some(Target::Control(c, _)) = target
            && controls::is_disabled(doc, c)
        {
            return;
        }

        let subject = target.map_or(node, Target::node);
        let age = self.node_age(subject);
        let prevented = self.fire_click(node, at);
        if self.node_age(subject) != age {
            return;
        }
        if let Some((c, was, other)) = before {
            let is = self
                .document
                .as_ref()
                .is_some_and(|d| controls::is_checked(d, c));
            if prevented {
                self.edit_document(|doc| {
                    controls::set_checked(doc, c, was);
                    if let Some(other) = other {
                        controls::set_checked(doc, other, true);
                    }
                });
                self.restyle_all();
            } else if is != was {
                self.fire_input(c, "");
                self.fire(c, "change");
            }
            return;
        }
        if prevented {
            return;
        }
        match target {
            Some(Target::Link(link)) => {
                if let Some(href) = self.href_map.get(&link).cloned() {
                    self.follow_link(&href, vfs);
                }
            },
            Some(Target::Label(control)) if self.usable(control).is_some() => {
                self.set_focus(Some(control));
                if self.usable(control).is_some_and(|k| k != Kind::Select) {
                    self.click_node(control, None, vfs);
                }
            },
            Some(Target::Summary(details)) => {
                let open = self.document.as_ref().and_then(|d| d.element(details));
                let open = open.is_some_and(|e| e.get_attribute("open").is_some());
                self.toggle_open(details, !open);
                self.fire(details, "toggle");
            },
            Some(Target::Control(c, _)) => match self.usable(c) {
                Some(kind) if kind.is_button() => self.press_button(c, kind, vfs),
                Some(Kind::Select) => self.open_popup(c),
                Some(Kind::Range) => {
                    if let Some((x, _)) = at {
                        self.click_range(c, x);
                    }
                },
                _ => {},
            },
            _ => {},
        }
    }
}

/// What a click on an element is for.
#[derive(Debug, Clone, Copy)]
enum Target {
    Link(NodeId),
    Control(NodeId, Kind),
    /// A label, with its control.
    Label(NodeId),
    /// A `<summary>`, with its `<details>`.
    Summary(NodeId),
}

impl Target {
    fn node(self) -> NodeId {
        match self {
            Self::Link(n) | Self::Control(n, _) | Self::Label(n) | Self::Summary(n) => n,
        }
    }
}

fn target_of(doc: &html::dom::Document, node: NodeId) -> Option<Target> {
    use crate::html::dom::TagName;
    controls::around(doc, node).find_map(|n| {
        if let Some(kind) = controls::kind(doc, n) {
            return Some(Target::Control(n, kind));
        }
        let e = doc.element(n)?;
        match e.tag {
            TagName::A if e.href().is_some() => Some(Target::Link(n)),
            TagName::Label => controls::labeled(doc, n).map(Target::Label),
            TagName::Summary => {
                let details = doc.nodes[n].parent?;
                (doc.element(details)?.tag == TagName::Details).then_some(Target::Summary(details))
            },
            _ => None,
        }
    })
}
