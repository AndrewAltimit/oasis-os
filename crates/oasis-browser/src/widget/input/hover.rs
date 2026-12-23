//! Cursor movement, `:hover` restyling, CSS transitions and applying
//! script DOM mutations.

use super::*;
use crate::css::values::Display;
use crate::layout::box_model::BorderEdge;

/// Whether layout has to decide again who draws what: an inline element
/// starts or stops having a box of its own on its lines (`a:hover {
/// background: ... }`), or a border that may be collapsed changes.
fn boxes_change(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    use crate::layout::{block::leaves_no_box, inline::has_inline_box};
    let part_of_table = matches!(
        new.display,
        Display::Table | Display::TableRowGroup | Display::TableRow | Display::TableCell
    );
    leaves_no_box(new) && has_inline_box(old) != has_inline_box(new)
        || part_of_table && BorderEdge::of(old) != BorderEdge::of(new)
}

impl BrowserWidget {
    /// Handle a cursor move at window-relative coordinates: tell the
    /// page, and restyle for `:hover` if another element is under it.
    pub(super) fn handle_cursor_move(&mut self, x: i32, y: i32) {
        if self.popup.is_some() {
            self.hover_popup(x, y);
            return;
        }
        let top = self.window_y + self.config.url_bar_height as i32;
        let inside = y >= top && y < top + self.config.content_height(self.window_h) as i32;
        let under = if inside { self.node_at(x, y) } else { None };
        #[cfg(feature = "javascript")]
        if under.is_some() || self.pointer_inside {
            self.pointer_inside = under.is_some();
            self.fire_pointer(under, x, y);
        }
        let link = self.link_at(x, y).filter(|_| inside);
        let href = link.map(|(_, href)| href.to_string());
        let link = link.map(|(node, _)| node);
        if href != self.hovered_href {
            self.hovered_href = href;
            self.full_repaint_needed = true;
        }
        // (Most pages style only links when hovered.)
        let any = self
            .cached_selector_index
            .as_ref()
            .is_some_and(|i| i.uses_hover());
        let new_hover = if any { under } else { link };
        let new_hover = new_hover.filter(|&n| self.document.as_ref().is_some_and(|d| d.is_live(n)));

        if new_hover != self.hover_node {
            // Throttle hover restyles to at most 20/sec.
            let now = web_time::Instant::now();
            if let Some(last) = self.last_hover_time
                && now.duration_since(last).as_millis() < 50
            {
                return;
            }
            self.last_hover_time = Some(now);
            let old_hover = std::mem::replace(&mut self.hover_node, new_hover);
            self.restyle_hover_affected(old_hover);
        }
    }

    /// Re-run the CSS cascade on hover-affected nodes only.
    ///
    /// Instead of re-parsing stylesheets and re-cascading the entire DOM,
    /// this uses cached sheets and only re-computes styles for the ancestors
    /// of the old and new hover nodes -- typically ~10-20 nodes.
    ///
    /// If only visual properties changed (color, background, opacity, etc.)
    /// the layout tree is reused and only a repaint is needed.
    pub(crate) fn restyle_hover_affected(&mut self, old_hover: Option<NodeId>) {
        let Some(doc) = &self.document else { return };

        let affected = state_change_affected(doc, old_hover, self.hover_node, false);
        if affected.is_empty() {
            return;
        }

        // Build sheet references from cache (no re-parsing).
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
        let mut geometry_changed = false;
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
                // Check if geometry-affecting properties changed.
                if let Some(old_style) = &self.styles[nid] {
                    // (The shapes of an `<svg>` are built with its color.)
                    let svg = matches!(&node.kind, html::dom::NodeKind::Element(e)
                        if e.tag == html::dom::TagName::Svg);
                    if !styles_geometry_equal(old_style, &new_style)
                        || !only_paint_style_differs(old_style, &new_style)
                        || (svg && old_style.color != new_style.color)
                        || boxes_change(old_style, &new_style)
                    {
                        geometry_changed = true;
                    }
                    // Start CSS transitions for numeric properties that
                    // changed, if the element declares transitions.
                    start_transitions_for_change(
                        &mut self.transition_engine,
                        nid,
                        old_style,
                        &new_style,
                    );
                } else {
                    geometry_changed = true;
                }
                self.styles[nid] = Some(new_style.into());
                any_changed = true;
            }
        }

        if counters_changed {
            css::content::resolve_counters(doc, &mut self.styles);
            geometry_changed = true;
        }
        if any_changed && geometry_changed {
            // Geometry changed: need full relayout.
            self.layout_dirty = true;
        } else if any_changed {
            self.refresh_paint_styles();
        }
    }

    /// Bring the layout tree's copies of the paint-only properties up to
    /// date with the styles and repaint, without laying out again.
    pub(crate) fn refresh_paint_styles(&mut self) {
        /// Whether positioned boxes got another containing block.
        fn refresh(
            b: &mut LayoutBox,
            doc: &html::dom::Document,
            styles: &[Option<SharedStyle>],
            repaint: &mut Repaint,
        ) -> bool {
            let held_fixed = crate::paint::contains_fixed_boxes(b);
            if let Some(node) = b.style_node.and_then(|id| doc.nodes.get(id)) {
                // A text box has the style of the element it is in.
                let element = matches!(node.kind, html::dom::NodeKind::Element(_));
                let id = if element { b.style_node } else { node.parent };
                if let Some(new) = id.and_then(|id| styles.get(id)?.as_ref()) {
                    let part = if element {
                        Part::Box
                    } else if crate::layout::block::leaves_no_box(new) {
                        Part::InlineText
                    } else {
                        // (The element's own box draws the rest.)
                        Part::Text
                    };
                    repaint.update(&mut b.style, new, part);
                }
            }
            let mut moved = held_fixed != crate::paint::contains_fixed_boxes(b)
                && b.children.iter().any(|c| c.layering.positioned);
            // (The next layout of this tree starts from the source.)
            let source = b.inline_source.iter_mut().flat_map(|s| s.iter_mut());
            let html = b.html.as_deref_mut();
            for child in b.children.iter_mut().chain(html).chain(source) {
                moved |= refresh(child, doc, styles, repaint);
            }
            moved
        }
        if let (Some(doc), Some(root)) = (&self.document, &mut self.layout_root) {
            self.layout_dirty |= refresh(
                root,
                doc,
                &crate::zoomed(&self.styles, self.config.zoom_level),
                &mut Repaint::default(),
            );
            crate::layout::positioning::assign_layering(root);
            root.measure_rows();
        }
        self.full_repaint_needed = true;
    }

    /// Re-run the CSS cascade and rebuild layout after a JS event
    /// handler mutated the DOM. No-op if the shared dirty flag is clear.
    ///
    /// The cheaper `restyle_hover_affected` / `relayout_if_dirty` paths
    /// assume stylesheets and the DOM tree haven't changed — after a
    /// `setAttribute`/`classList.add`/`innerHTML` the set of nodes
    /// matching rules like `.comment.collapsed .child` changes and the
    /// style vector needs a full re-cascade. We also sync `self.document`
    /// from the JS-shared document since mutations landed on the latter.
    #[cfg(feature = "javascript")]
    pub(crate) fn apply_js_dom_mutations(&mut self) {
        if !self.js_dom_dirty.get() {
            return;
        }
        self.js_dom_dirty.set(false);
        let Some(js_doc) = self.js_doc.as_ref() else {
            return;
        };
        // Clone the JS-shared (mutated) document into the widget's
        // authoritative slot so every downstream consumer — cascade,
        // layout, paint, link map, form manager — sees the new tree.
        let new_doc = js_doc.borrow().clone();
        self.body_node_id = new_doc.body();
        // `document.title = ...` shows up in the chrome / history.
        if let Some(title) = new_doc.title() {
            self.nav.update_title(&title);
        }
        self.document = Some(new_doc);
        self.restyle_all();
    }

    /// Run the cascade again for the whole document and lay it out.
    pub(crate) fn restyle_all(&mut self) {
        // Rebuild inline-style cache from the DOM. JS may have
        // overwritten `style=""` attributes via `element.style.prop = ...`
        // (`__oasis_style_set` in js_dom/bindings.rs) or inserted new nodes with
        // inline styles via `innerHTML`; the cached list was captured at
        // page load and is now stale.
        if let Some(doc) = &self.document {
            self.cached_inline_styles = Self::collect_inline_styles(doc);
        }

        // Build sheet references from cache (no re-parsing).
        let ua_sheet = css::default::default_stylesheet();
        let mut all_sheets: Vec<&css::parser::Stylesheet> = vec![ua_sheet];
        all_sheets.extend(Self::merge_author_sheets(
            &self.cached_author_sheets,
            &self.cached_author_sheet_positions,
            &self.external_stylesheets,
            &self.external_stylesheet_positions,
        ));
        let ctx = css::cascade::CascadeContext {
            hover_node: self.hover_node,
            visited_urls: Some(&self.visited_urls),
            focused_node: self.focused_node,
            containers: self.container_lookup.as_ref(),
            global_layers: None,
        };
        if let Some(doc) = &self.document {
            self.styles =
                css::cascade::style_tree(doc, &all_sheets, &self.cached_inline_styles, &ctx);
            #[cfg(feature = "javascript")]
            {
                *self.js_styles.borrow_mut() = self.styles.clone();
            }
            // Rebuild href_map (NodeId -> href) from the mutated DOM so
            // anchor fragment lookups see newly-inserted <a> elements.
            // Note: link_map (the Vec<LinkRegion> used by click hit-testing)
            // is rebuilt by the layout pass triggered via `layout_dirty`
            // below, not here.
            self.href_map = BrowserWidget::build_link_map(doc);
        }
        // Geometry may have changed (class toggles, display:none, new
        // nodes from innerHTML) — force both a fresh layout pass and a
        // full display-list rebuild on the next tick.
        self.layout_dirty = true;
        self.full_repaint_needed = true;
    }
}

/// Most descendants of a hovered / focused node restyled with it; past
/// this the rest keep their styles until the next full cascade.
const MAX_STATE_RESTYLE_DESCENDANTS: usize = 4096;

/// The nodes a `:hover` / `:focus` change between `old` and `new` can
/// restyle, in an order where every parent precedes its children, so each
/// node cascades against its parent's *updated* style: the ancestors that
/// are not common to both, root-first, then what is in them (`a:hover
/// span`, `li:hover > ul`, and inherited properties such as `color`).
/// `exact`: only the nodes themselves have the state, not their ancestors.
pub(super) fn state_change_affected(
    doc: &html::dom::Document,
    old: Option<NodeId>,
    new: Option<NodeId>,
    exact: bool,
) -> Vec<NodeId> {
    let chain = |n: Option<NodeId>| {
        let n = n.filter(|&n| n < doc.nodes.len());
        let up = |&n: &NodeId| doc.nodes.get(n)?.parent;
        let mut chain: Vec<NodeId> = std::iter::successors(n, up).collect();
        chain.reverse();
        chain
    };
    let (old, new) = (chain(old), chain(new));
    let shared = if exact {
        0
    } else {
        old.iter().zip(&new).take_while(|(a, b)| a == b).count()
    };
    let mut seen = rustc_hash::FxHashSet::default();
    let mut out = Vec::new();
    for &nid in old[shared..].iter().chain(&new[shared..]) {
        if seen.insert(nid) {
            out.push(nid);
        }
    }
    for changed in [&old[shared..], &new[shared..]] {
        let start = if exact {
            changed.last()
        } else {
            changed.iter().find(|&&n| n != doc.root)
        };
        let Some(&start) = start else { continue };
        let mut budget = MAX_STATE_RESTYLE_DESCENDANTS;
        let mut stack: Vec<NodeId> = doc.nodes[start].children.iter().rev().copied().collect();
        while let Some(nid) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if seen.insert(nid) {
                out.push(nid);
            }
            if let Some(node) = doc.nodes.get(nid) {
                stack.extend(node.children.iter().rev().copied());
            }
        }
    }
    out
}

/// All CSS properties that can be smoothly transitioned as a single f32.
pub(super) const TRANSITIONABLE_PROPERTIES: &[&str] = &[
    "opacity",
    "font-size",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-radius",
    "border-spacing",
    "outline-width",
    "outline-offset",
    "text-indent",
    "gap",
    "column-gap",
    "row-gap",
    "flex-grow",
    "flex-shrink",
];

/// Extract a numeric value from a [`ComputedStyle`] for a transitionable
/// CSS property. Returns `None` for properties that are not numeric
/// (e.g. colors, enums) or not recognized.
pub(super) fn get_style_numeric_value(style: &ComputedStyle, property: &str) -> Option<f32> {
    match property {
        "opacity" => Some(style.opacity),
        "font-size" => Some(style.font_size),
        "line-height" => Some(style.line_height),
        "letter-spacing" => Some(style.letter_spacing),
        "word-spacing" => Some(style.word_spacing),
        "margin-top" => Some(style.margin_top),
        "margin-right" => Some(style.margin_right),
        "margin-bottom" => Some(style.margin_bottom),
        "margin-left" => Some(style.margin_left),
        "padding-top" => Some(style.padding_top),
        "padding-right" => Some(style.padding_right),
        "padding-bottom" => Some(style.padding_bottom),
        "padding-left" => Some(style.padding_left),
        "border-top-width" => Some(style.border_top_width),
        "border-right-width" => Some(style.border_right_width),
        "border-bottom-width" => Some(style.border_bottom_width),
        "border-left-width" => Some(style.border_left_width),
        // (A percentage is stored as a negative number.)
        "border-radius" if !style.border_radius.has_percentage() => {
            Some(style.border_radius.max_radius())
        },
        "border-spacing" => Some(style.border_spacing),
        "outline-width" => Some(style.outline_width),
        "outline-offset" => Some(style.outline_offset),
        "text-indent" => Some(style.text_indent),
        "gap" => Some(style.gap),
        "column-gap" => Some(style.column_gap),
        "row-gap" => Some(style.row_gap),
        "flex-grow" => Some(style.flex_grow),
        "flex-shrink" => Some(style.flex_shrink),
        _ => None,
    }
}

/// Try to start a single transition for `prop` between `old_style` and
/// `new_style` using the given [`Transition`] declaration.
pub(super) fn try_start_property_transition(
    engine: &mut TransitionEngine,
    nid: NodeId,
    prop: &str,
    old_style: &ComputedStyle,
    new_style: &ComputedStyle,
    trans: &Transition,
) {
    if trans.duration_ms <= 0.0 {
        return;
    }
    if let (Some(from), Some(to)) = (
        get_style_numeric_value(old_style, prop),
        get_style_numeric_value(new_style, prop),
    ) && (from - to).abs() > f32::EPSILON
    {
        engine.start_transition(nid, prop, from, to, trans);
    }
}

/// Start CSS transitions for all numeric properties that changed between
/// `old_style` and `new_style`, based on the transition declarations in
/// both styles.
///
/// The new style's transitions are checked first (entering a state like
/// `:hover`). The old style's transitions are also checked for properties
/// not covered by the new style (leaving a state).
pub(super) fn start_transitions_for_change(
    engine: &mut TransitionEngine,
    nid: NodeId,
    old_style: &ComputedStyle,
    new_style: &ComputedStyle,
) {
    // Transitions declared on the new style (e.g. entering :hover).
    for trans in &new_style.transitions {
        if trans.property == "all" {
            for &prop in TRANSITIONABLE_PROPERTIES {
                try_start_property_transition(engine, nid, prop, old_style, new_style, trans);
            }
        } else {
            try_start_property_transition(
                engine,
                nid,
                &trans.property,
                old_style,
                new_style,
                trans,
            );
        }
    }

    // Transitions declared on the old style that are not covered by the
    // new style (e.g. leaving :hover -- the base style may not redeclare
    // the transition, but the old hover style's transition should still
    // animate back).
    for trans in &old_style.transitions {
        let prop_name = &trans.property;
        let already_covered = if prop_name == "all" {
            // If new_style already has an "all" transition, skip.
            new_style.transitions.iter().any(|t| t.property == "all")
        } else {
            new_style
                .transitions
                .iter()
                .any(|t| t.property == *prop_name || t.property == "all")
        };
        if already_covered {
            continue;
        }

        if *prop_name == "all" {
            for &prop in TRANSITIONABLE_PROPERTIES {
                // Skip properties already started from new_style.
                if new_style.transitions.iter().any(|t| t.property == prop) {
                    continue;
                }
                try_start_property_transition(engine, nid, prop, old_style, new_style, trans);
            }
        } else {
            try_start_property_transition(engine, nid, prop_name, old_style, new_style, trans);
        }
    }
}

/// Which of its element's paint-only properties a box shows.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// All: the box of the element.
    Box,
    /// Those that are not decorations: text of an inline element.
    InlineText,
    /// Those of text: text of any other element.
    Text,
}

/// Brings the paint-only properties of the boxes' styles up to date, one
/// box after the other. The boxes of one element (each word of its text is
/// one) go on sharing a style.
#[derive(Default)]
struct Repaint {
    /// The last update: the style a box had, the one of its element, what
    /// it shows of that, and what the box got.
    last: Option<(SharedStyle, SharedStyle, Part, SharedStyle)>,
}

impl Repaint {
    fn update(&mut self, style: &mut SharedStyle, new: &SharedStyle, part: Part) {
        if SharedStyle::ptr_eq(style, new)
            || part == Part::Text
                && style.color == new.color
                && style.text_decoration == new.text_decoration
        {
            return;
        }
        if let Some((old, from, of, result)) = &self.last
            && *of == part
            && SharedStyle::ptr_eq(old, style)
            && SharedStyle::ptr_eq(from, new)
        {
            *style = result.clone();
            return;
        }
        let mut updated = ComputedStyle::clone(style);
        match part {
            Part::Box => copy_paint_style(&mut updated, new),
            Part::InlineText => {
                copy_paint_style(&mut updated, new);
                crate::layout::block::strip_decorations(&mut updated);
            },
            Part::Text => {
                updated.color = new.color;
                updated.text_decoration = new.text_decoration;
            },
        }
        let result = if updated == **style {
            style.clone()
        } else if updated == **new {
            new.clone()
        } else {
            updated.into()
        };
        let old = std::mem::replace(style, result.clone());
        self.last = Some((old, new.clone(), part, result));
    }
}

/// Whether [`copy_paint_style`] carries over all that changed and shows.
fn only_paint_style_differs(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    let mut updated = old.clone();
    copy_paint_style(&mut updated, new);
    updated.cursor = new.cursor;
    updated == *new
}

/// Copy the properties that change how a box looks but not where it is.
/// (`styles_geometry_equal` compares the others.)
fn copy_paint_style(to: &mut ComputedStyle, from: &ComputedStyle) {
    to.color = from.color;
    to.text_decoration = from.text_decoration;
    to.background_color = from.background_color;
    to.border_top_color = from.border_top_color;
    to.border_right_color = from.border_right_color;
    to.border_bottom_color = from.border_bottom_color;
    to.border_left_color = from.border_left_color;
    to.border_radius = from.border_radius;
    to.outline_color = from.outline_color;
    to.outline_style = from.outline_style;
    to.outline_width = from.outline_width;
    to.outline_offset = from.outline_offset;
    to.box_shadow.clone_from(&from.box_shadow);
    to.opacity = from.opacity;
    to.filters.clone_from(&from.filters);
    to.transforms.clone_from(&from.transforms);
}
