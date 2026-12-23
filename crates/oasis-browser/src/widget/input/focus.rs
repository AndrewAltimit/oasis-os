//! Keyboard link selection, Tab focus traversal and focus-driven
//! restyling.

use super::*;
use crate::forms::controls;

impl BrowserWidget {
    /// Go to the next link.
    pub fn select_next_link(&mut self) {
        self.step_focus(true, true);
    }

    /// Go to the previous link.
    pub fn select_prev_link(&mut self) {
        self.step_focus(false, true);
    }

    /// Give the focus to the next or previous element that takes it, around
    /// the ends of the page.
    pub(super) fn step_focus(&mut self, forward: bool, links_only: bool) {
        let mut all = self.tab_order();
        if links_only {
            all.retain(|n| self.href_map.contains_key(n));
        }
        if all.is_empty() {
            return;
        }
        let at = self
            .focused_node
            .and_then(|f| all.iter().position(|&n| n == f));
        let to = match (forward, at) {
            (true, at) => at.map_or(0, |i| (i + 1) % all.len()),
            (false, None | Some(0)) => all.len() - 1,
            (false, Some(i)) => i - 1,
        };
        self.set_focus(Some(all[to]));
        if let Some(e) = &mut self.edit {
            e.edit.select_all();
        }
        self.scroll_to_node(all[to]);
    }

    /// The elements Tab goes to, in order.
    fn tab_order(&self) -> Vec<NodeId> {
        fn shown(b: &LayoutBox, out: &mut rustc_hash::FxHashSet<NodeId>) {
            out.extend(b.node.into_iter().chain(b.link));
            b.children.iter().for_each(|c| shown(c, out));
        }
        let (Some(doc), Some(root)) = (&self.document, &self.layout_root) else {
            return Vec::new();
        };
        let mut boxes = Default::default();
        shown(root, &mut boxes);
        let index = |n: NodeId| doc.element(n).and_then(controls::tab_index).unwrap_or(0);
        let mut order: Vec<NodeId> = controls::within(doc, doc.root)
            .filter(|&n| boxes.contains(&n) && controls::is_focusable(doc, n) && index(n) >= 0)
            .filter(|&n| {
                let visible = |s: &ComputedStyle| s.visibility == css::values::Visibility::Visible;
                self.styles
                    .get(n)
                    .and_then(Option::as_ref)
                    .is_none_or(|s| visible(s))
            })
            .collect();
        // Of radio buttons that belong together, only the checked one.
        order.retain(|&n| {
            if controls::kind(doc, n) != Some(controls::Kind::Radio) {
                return true;
            }
            let group = controls::radio_group(doc, n);
            let checked = group
                .iter()
                .copied()
                .find(|&g| controls::is_checked(doc, g));
            checked.or(group.first().copied()) == Some(n)
        });
        // (Those with a positive index come first.)
        order.sort_by_key(|&n| match index(n) {
            0 => i32::MAX,
            i => i,
        });
        order
    }

    /// Scroll the page so that `node` shows.
    pub(crate) fn scroll_to_node(&mut self, node: NodeId) {
        let region = self
            .link_map
            .iter()
            .find(|l| l.node == node)
            .map(|l| l.rect);
        let Some(rect) = self.shown_box(node).or(region) else {
            return;
        };
        let (_, y) = self.screen_to_layout(0, rect.y as i32);
        self.scroll.scroll_to_visible(y as i32, rect.height as i32);
    }

    /// Give `node` the focus, or take it from what has it, and tell the
    /// page.
    pub(crate) fn set_focus(&mut self, node: Option<NodeId>) {
        if node == self.focused_node {
            return;
        }
        self.commit_edit();
        self.fire_focus(node);
    }

    /// Take over what has the focus now.
    pub(super) fn adopt_focus(&mut self, node: Option<NodeId>) {
        let node = node.filter(|&n| {
            let doc = self.document.as_ref();
            doc.is_some_and(|doc| {
                // (Not what a script took out of the page.)
                let top = controls::around(doc, n).last();
                controls::is_focusable(doc, n) && top == Some(doc.root)
            })
        });
        let age = node.map_or(0, |n| self.node_age(n));
        if node == self.focused_node && age == self.focused_age {
            return;
        }
        self.focused_age = age;
        self.close_popup();
        let old = std::mem::replace(&mut self.focused_node, node);
        let text = node.filter(|&n| self.usable(n).is_some_and(controls::Kind::takes_text));
        self.edit = match (text, &self.document) {
            (Some(n), Some(doc)) => Some(super::control::ControlEdit::new(doc, n)),
            _ => None,
        };
        self.select_focused_link();
        self.restyle_focus_affected(old);
        self.full_repaint_needed = true;
    }

    /// Differs for nodes that had the same id one after the other. Compare
    /// it to find out whether a script replaced a node.
    #[cfg(feature = "javascript")]
    pub(super) fn node_age(&self, node: NodeId) -> u32 {
        self.js_page.freed.borrow().get(&node).copied().unwrap_or(0)
    }

    #[cfg(not(feature = "javascript"))]
    pub(super) fn node_age(&self, _node: NodeId) -> u32 {
        0
    }

    /// Bring `selected_link` in line with the focus.
    pub(crate) fn select_focused_link(&mut self) {
        let is_focused = |l: &crate::paint::LinkRegion| Some(l.node) == self.focused_node;
        let at = self.link_map.iter().position(is_focused);
        self.selected_link = at.map_or(-1, |i| i as i32);
    }

    /// Re-run the CSS cascade on focus-affected nodes only.
    ///
    /// Similar to `restyle_hover_affected`, but updates the `focused_node`
    /// in the cascade context so `:focus` / `:focus-visible` rules apply.
    pub(super) fn restyle_focus_affected(&mut self, old_focus: Option<NodeId>) {
        let Some(doc) = &self.document else { return };

        let affected = super::hover::state_change_affected(doc, old_focus, self.focused_node, true);
        if affected.is_empty() {
            return;
        }

        let ua_sheet = css::default::default_stylesheet();
        let mut all_sheets: Vec<&css::parser::Stylesheet> = vec![ua_sheet];
        all_sheets.extend(Self::merge_author_sheets(
            &self.cached_author_sheets,
            &self.cached_author_sheet_positions,
            &self.external_stylesheets,
            &self.external_stylesheet_positions,
        ));

        // Reuse cached selector index if available, otherwise build fresh.
        let fresh_index;
        let index = if let Some(ref cached) = self.cached_selector_index {
            cached
        } else {
            fresh_index = css::cascade::SelectorIndex::build(&all_sheets);
            &fresh_index
        };
        let inline_map: FxHashMap<NodeId, &[css::parser::Declaration]> = self
            .cached_inline_styles
            .iter()
            .map(|(nid, decls)| (*nid, decls.as_slice()))
            .collect();
        let ctx = css::cascade::CascadeContext {
            hover_node: self.hover_node,
            visited_urls: Some(&self.visited_urls),
            focused_node: self.focused_node,
            containers: self.container_lookup.as_ref(),
            global_layers: None,
        };

        let mut any_changed = false;
        let mut counters_changed = false;
        let mut tag_cache = FxHashMap::<String, String>::default();
        for &nid in &affected {
            let node = &doc.nodes[nid];
            if !matches!(node.kind, html::dom::NodeKind::Element(_)) {
                continue;
            }
            let parent_style = node.parent.and_then(|pid| self.styles[pid].as_deref());
            let mut new_style = css::cascade::compute_style(
                doc,
                nid,
                parent_style,
                &all_sheets,
                index,
                &inline_map,
                &ctx,
                &mut tag_cache,
            );
            if let Some(old) = &self.styles[nid] {
                counters_changed |= !css::content::keep_counters(&mut new_style, old);
            }
            if self.styles[nid].as_deref() != Some(&new_style) {
                self.styles[nid] = Some(new_style.into());
                any_changed = true;
            }
        }

        if counters_changed {
            css::content::resolve_counters(doc, &mut self.styles);
        }
        if any_changed {
            self.layout_dirty = true;
        }
    }

    /// Follow the link with the focus.
    pub fn activate_selected_link(&mut self, vfs: &dyn Vfs) {
        if let Some(node) = self.focused_node {
            self.click_node(node, None, vfs);
        }
    }
}
