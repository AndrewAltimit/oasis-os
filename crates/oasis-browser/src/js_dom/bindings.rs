//! Rust-side DOM bindings: node access/mutation, navigation,
//! `location`, and `getComputedStyle()`.

use std::cell::RefCell;
use std::rc::Rc;

use oasis_js::rquickjs::{Ctx, Function, Result as JsResult};

use super::node_api::{
    ByteBudget, FreedLog, INSERT_INVALID, charge_bytes, connected_element_by_id,
    free_children_logged, has_room, insert_node, parse_into,
};
use super::serialize::serialize_node;
use super::{
    JsNavAction, NO_NODE, SharedCsp, SharedDirty, SharedDoc, SharedNavActions, SharedStyles,
    mark_dirty,
};
use crate::css::values::SharedStyle;
use crate::html::dom::{Document, ElementData, NodeId, NodeKind, TagName};
use crate::widget::pipeline::page_csp::style_attribute_refused;

/// Install the `__oasis_*` node-level helpers (tag name, attributes,
/// text, tree walking/mutation, innerHTML, selectors, classList, inline
/// style).
pub(super) fn install_dom_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    freed: &FreedLog,
    budget: &ByteBudget,
    csp: &SharedCsp,
) -> JsResult<()> {
    install_attribute_bindings(ctx, doc, dirty, budget, csp)?;
    install_text_bindings(ctx, doc, dirty, freed, budget)?;
    install_tree_bindings(ctx, doc, dirty, budget)?;
    install_document_bindings(ctx, doc, dirty, freed, budget)?;
    install_html_bindings(ctx, doc, dirty, freed, budget, csp)?;
    install_selector_and_style_bindings(ctx, doc, dirty, budget)
}

/// Install the tag name and attribute get / set / remove helpers.
fn install_attribute_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    budget: &ByteBudget,
    csp: &SharedCsp,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_tagname(nid) -> String --------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_tagname",
            Function::new(ctx.clone(), move |nid: i32| -> String {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return String::new();
                }
                match &doc.nodes[id].kind {
                    NodeKind::Element(e) => e.tag.as_str().to_ascii_uppercase(),
                    NodeKind::Text(_) => "#text".into(),
                    _ => String::new(),
                }
            })?,
        )?;
    }

    // -- __oasis_getattr(nid, name) -> String|"" ----------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_getattr",
            Function::new(
                ctx.clone(),
                move |nid: i32, name: String| -> Option<String> {
                    let doc = d.borrow();
                    let id = nid as NodeId;
                    if !doc.is_live(id) {
                        return None;
                    }
                    match &doc.nodes[id].kind {
                        NodeKind::Element(e) => e.get_attribute(&name).map(String::from),
                        _ => None,
                    }
                },
            )?,
        )?;
    }

    // -- __oasis_setattr(nid, name, value) ----------------------------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let budget = Rc::clone(budget);
        let csp = Rc::clone(csp);
        globals.set(
            "__oasis_setattr",
            Function::new(ctx.clone(), move |nid: i32, name: String, value: String| {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                if doc.is_live(id)
                    && charge_bytes(&doc, &budget, name.len() + value.len())
                    && let NodeKind::Element(ref mut e) = doc.nodes[id].kind
                {
                    // Skip dirty mark when value is identical — pages
                    // that re-assert the same `aria-expanded="true"`
                    // every frame shouldn't trigger a relayout.
                    let mut unchanged = e.get_attribute(&name) == Some(value.as_str());
                    // Update the ID index when the `id` attribute changes.
                    if name == "id" {
                        let old_id = e.id().map(String::from);
                        e.set_attribute(&name, &value);
                        doc.update_id_index(id, old_id.as_deref(), Some(&value));
                    } else {
                        e.set_attribute(&name, &value);
                    }
                    if name == "style" {
                        let refused = style_attribute_refused(csp.borrow().as_ref(), &value);
                        unchanged &= doc.is_style_refused(id) == refused;
                        doc.set_style_refused(id, refused);
                    }
                    if !unchanged {
                        mark_dirty(&dirty);
                    }
                }
            })?,
        )?;
    }

    // -- __oasis_rmattr(nid, name) -> bool ----------------------------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        globals.set(
            "__oasis_rmattr",
            Function::new(ctx.clone(), move |nid: i32, name: String| -> bool {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                if doc.is_live(id)
                    && let NodeKind::Element(ref mut e) = doc.nodes[id].kind
                {
                    // Update the ID index when the `id` attribute is removed.
                    if name == "id" {
                        let old_id = e.id().map(String::from);
                        let removed = e.remove_attribute(&name);
                        if removed {
                            doc.update_id_index(id, old_id.as_deref(), None);
                            mark_dirty(&dirty);
                        }
                        return removed;
                    }
                    let removed = e.remove_attribute(&name);
                    if removed {
                        mark_dirty(&dirty);
                    }
                    return removed;
                }
                false
            })?,
        )?;
    }
    Ok(())
}

/// Install the text content helpers.
fn install_text_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    freed: &FreedLog,
    budget: &ByteBudget,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_text(nid) -> String ----------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_text",
            Function::new(ctx.clone(), move |nid: i32| -> String {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return String::new();
                }
                doc.text_content(id)
            })?,
        )?;
    }

    // -- __oasis_settext(nid, text) -----------------------------------
    // Text/comment nodes get their data replaced; other nodes lose all
    // children (freed + logged) in favour of one text node (none when
    // `text` is empty, per the DOM spec).
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let freed = Rc::clone(freed);
        let budget = Rc::clone(budget);
        globals.set(
            "__oasis_settext",
            Function::new(ctx.clone(), move |nid: i32, text: String| {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                if !doc.is_live(id) || !charge_bytes(&doc, &budget, text.len()) {
                    return;
                }
                if let NodeKind::Text(s) | NodeKind::Comment(s) = &mut doc.nodes[id].kind {
                    *s = text;
                } else {
                    set_text_logged(&mut doc, id, &text, &freed);
                }
                mark_dirty(&dirty);
            })?,
        )?;
    }
    Ok(())
}

/// Install the child lists, `getElementById`, node creation and tree mutation helpers.
fn install_tree_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    budget: &ByteBudget,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_children(nid) -> Vec<i32> ----------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_children",
            Function::new(ctx.clone(), move |nid: i32| -> Vec<i32> {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return Vec::new();
                }
                doc.nodes[id]
                    .children
                    .iter()
                    .copied()
                    .filter(|&cid| matches!(doc.nodes[cid].kind, NodeKind::Element(_)))
                    .map(|cid| cid as i32)
                    .collect()
            })?,
        )?;
    }

    // -- __oasis_getbyid(id) -> i32 -----------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_getbyid",
            Function::new(ctx.clone(), move |id: String| -> i32 {
                connected_element_by_id(&d.borrow(), &id).map_or(NO_NODE, |nid| nid as i32)
            })?,
        )?;
    }

    // -- __oasis_create(tag) -> i32 -----------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_create",
            Function::new(ctx.clone(), move |tag: String| -> i32 {
                let mut doc = d.borrow_mut();
                if !has_room(&doc, 1) {
                    return NO_NODE;
                }
                let data = ElementData::new(TagName::from_str(&tag));
                doc.add_node(NodeKind::Element(data)) as i32
            })?,
        )?;
    }

    // -- __oasis_createtext(text) -> i32 ------------------------------
    {
        let d = Rc::clone(doc);
        let budget = Rc::clone(budget);
        globals.set(
            "__oasis_createtext",
            Function::new(ctx.clone(), move |text: String| -> i32 {
                let mut doc = d.borrow_mut();
                if !has_room(&doc, 1) || !charge_bytes(&doc, &budget, text.len()) {
                    return NO_NODE;
                }
                doc.add_node(NodeKind::Text(text)) as i32
            })?,
        )?;
    }

    // -- __oasis_append(parent_nid, child_nid) -> i32 (0 = ok) --------
    // Moves the child (detaching it from any old parent without freeing
    // its subtree); fragments contribute their children.
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_append",
            Function::new(ctx.clone(), {
                let dirty = dirty.clone();
                move |parent_nid: i32, child_nid: i32| -> i32 {
                    let mut doc = d.borrow_mut();
                    let (Ok(pid), Ok(cid)) =
                        (usize::try_from(parent_nid), usize::try_from(child_nid))
                    else {
                        return INSERT_INVALID;
                    };
                    if !doc.is_live(pid) || !doc.is_live(cid) {
                        return INSERT_INVALID;
                    }
                    let rc = insert_node(&mut doc, pid, cid, None);
                    if rc == 0 {
                        mark_dirty(&dirty);
                    }
                    rc
                }
            })?,
        )?;
    }

    // -- __oasis_remove(child_nid) -> i32 (former parent or -1) --------
    // Detaches without freeing: script may still hold the node and
    // re-insert it later (`el.remove(); other.appendChild(el)`).
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        globals.set(
            "__oasis_remove",
            Function::new(ctx.clone(), move |child_nid: i32| -> i32 {
                let mut doc = d.borrow_mut();
                let Ok(cid) = usize::try_from(child_nid) else {
                    return NO_NODE;
                };
                if !doc.is_live(cid) {
                    return NO_NODE;
                }
                let res = doc.detach_node(cid);
                if res.is_some() {
                    mark_dirty(&dirty);
                }
                res.map_or(NO_NODE, |pid| pid as i32)
            })?,
        )?;
    }

    // -- __oasis_insertbefore(parent_nid, new_nid, ref_nid) -> i32 ----
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        globals.set(
            "__oasis_insertbefore",
            Function::new(
                ctx.clone(),
                move |parent_nid: i32, new_nid: i32, ref_nid: i32| -> i32 {
                    let mut doc = d.borrow_mut();
                    let (Ok(pid), Ok(nid)) =
                        (usize::try_from(parent_nid), usize::try_from(new_nid))
                    else {
                        return INSERT_INVALID;
                    };
                    if !doc.is_live(pid) || !doc.is_live(nid) {
                        return INSERT_INVALID;
                    }
                    // ref_nid of -1 (or one that isn't a child) appends.
                    let reference = usize::try_from(ref_nid).ok();
                    let rc = insert_node(&mut doc, pid, nid, reference);
                    if rc == 0 {
                        mark_dirty(&dirty);
                    }
                    rc
                },
            )?,
        )?;
    }
    Ok(())
}

/// Install the `document.body` and the title helpers.
fn install_document_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    freed: &FreedLog,
    budget: &ByteBudget,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_body() -> i32 ----------------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_body",
            Function::new(ctx.clone(), move || -> i32 {
                d.borrow().body().map_or(NO_NODE, |nid| nid as i32)
            })?,
        )?;
    }

    // -- __oasis_title() -> String ------------------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_title",
            Function::new(ctx.clone(), move || -> String {
                d.borrow().title().unwrap_or_default()
            })?,
        )?;
    }

    // -- __oasis_settitle(text) ---------------------------------------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let freed = Rc::clone(freed);
        let budget = Rc::clone(budget);
        globals.set(
            "__oasis_settitle",
            Function::new(ctx.clone(), move |val: String| {
                let mut doc = d.borrow_mut();
                if !charge_bytes(&doc, &budget, val.len()) {
                    return;
                }
                // Per HTML, setting document.title on a document without
                // a <title> creates one in <head>.
                let tid = doc.title_element().or_else(|| {
                    let head = doc.head()?;
                    let tid = doc.add_node(NodeKind::Element(ElementData::new(TagName::Title)));
                    doc.append_child(head, tid);
                    Some(tid)
                });
                if let Some(tid) = tid {
                    set_text_logged(&mut doc, tid, &val, &freed);
                    mark_dirty(&dirty);
                }
            })?,
        )?;
    }
    Ok(())
}

/// Install the `innerHTML` get / set helpers.
fn install_html_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    freed: &FreedLog,
    budget: &ByteBudget,
    csp: &SharedCsp,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_inner_html(nid) -> String -----------------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_inner_html",
            Function::new(ctx.clone(), move |nid: i32| -> String {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return String::new();
                }
                let mut out = String::new();
                for &child in &doc.nodes[id].children {
                    serialize_node(&doc, child, &mut out);
                }
                out
            })?,
        )?;
    }

    // -- __oasis_set_inner_html(nid, html) ----------------------------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let freed = Rc::clone(freed);
        let budget = Rc::clone(budget);
        let csp = Rc::clone(csp);
        globals.set(
            "__oasis_set_inner_html",
            Function::new(ctx.clone(), move |nid: i32, html: String| {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                // Only elements / fragments have an innerHTML setter; a
                // write on a text or comment node (reachable via the raw
                // global or `setter.call(text, ..)`) is a no-op, so leaves
                // can't grow children past the depth cap.
                if !doc.is_live(id)
                    || !matches!(
                        doc.nodes[id].kind,
                        NodeKind::Element(_) | NodeKind::Document
                    )
                {
                    return;
                }
                // The markup length bounds the text + attributes it
                // parses to; refuse before freeing the old children.
                if !charge_bytes(&doc, &budget, html.len()) {
                    return;
                }
                // Serialize existing children so we can detect no-op writes
                // (e.g. animation loops setting innerHTML to the same string
                // each frame). Mirrors the guard pattern in
                // `__oasis_setattr`.
                let mut old_html = String::new();
                for &child in &doc.nodes[id].children {
                    serialize_node(&doc, child, &mut old_html);
                }
                // Recursively free existing children and all descendants
                // (ID index entries, arena slots), logging the freed ids
                // so the JS wrapper cache can evict them.
                free_children_logged(&mut doc, id, &freed);

                // Parse and transplant unconditionally — the before/after
                // serialize comparison below uses the post-transplant state
                // to detect no-ops. The DOM is always updated to the parsed
                // result; only mark_dirty (cascade + relayout) is skipped
                // when old_html == new_html.
                parse_into(&mut doc, id, &html, csp.borrow().as_ref());

                // Re-serialize the freshly-transplanted subtree and compare
                // against the pre-mutation serialization. Only trigger a
                // cascade/relayout when the effective DOM actually changed.
                let mut new_html = String::new();
                for &child in &doc.nodes[id].children {
                    serialize_node(&doc, child, &mut new_html);
                }
                if old_html != new_html {
                    mark_dirty(&dirty);
                }
            })?,
        )?;
    }
    Ok(())
}

/// Install the selectors and inline style helpers.
fn install_selector_and_style_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    budget: &ByteBudget,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_query_selector(nid, sel) -> i32 ----------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_query_selector",
            Function::new(ctx.clone(), move |nid: i32, sel: String| -> i32 {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return NO_NODE;
                }
                let Some(parsed) = crate::css::parser::parse_selector_string(&sel) else {
                    return NO_NODE;
                };
                find_matching(&doc, id, &parsed, true)
                    .into_iter()
                    .next()
                    .map_or(NO_NODE, |n| n as i32)
            })?,
        )?;
    }

    // -- __oasis_query_selector_all(nid, sel) -> Vec<i32> -------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_query_selector_all",
            Function::new(ctx.clone(), move |nid: i32, sel: String| -> Vec<i32> {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return Vec::new();
                }
                let Some(parsed) = crate::css::parser::parse_selector_string(&sel) else {
                    return Vec::new();
                };
                find_matching(&doc, id, &parsed, false)
                    .into_iter()
                    .map(|n| n as i32)
                    .collect()
            })?,
        )?;
    }

    // -- __oasis_style_set(nid, prop, value) --------------------------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let budget = Rc::clone(budget);
        globals.set(
            "__oasis_style_set",
            Function::new(ctx.clone(), move |nid: i32, prop: String, value: String| {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                // `prop: value; ` grows the `style` attribute by at most this.
                if !doc.is_live(id) || !charge_bytes(&doc, &budget, prop.len() + value.len() + 3) {
                    return;
                }
                let mut decls = parse_style_attr(applied_style(&doc, id));
                let prop = prop.to_ascii_lowercase();
                match decls.iter_mut().find(|(p, _)| *p == prop) {
                    Some(existing) => existing.1 = value,
                    None => decls.push((prop, value)),
                }
                let decls: Vec<String> = decls.iter().map(|(p, v)| format!("{p}: {v}")).collect();
                if write_applied_style(&mut doc, id, &decls.join("; ")) {
                    mark_dirty(&dirty);
                }
            })?,
        )?;
    }

    // -- __oasis_style_set_text(nid, css) (the `cssText` setter) ------
    {
        let d = Rc::clone(doc);
        let dirty = dirty.clone();
        let budget = Rc::clone(budget);
        globals.set(
            "__oasis_style_set_text",
            Function::new(ctx.clone(), move |nid: i32, css: String| {
                let mut doc = d.borrow_mut();
                let id = nid as NodeId;
                if doc.is_live(id)
                    && charge_bytes(&doc, &budget, css.len())
                    && write_applied_style(&mut doc, id, &css)
                {
                    mark_dirty(&dirty);
                }
            })?,
        )?;
    }

    // -- __oasis_style_text(nid) -> String (the `cssText` getter) -----
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_style_text",
            Function::new(ctx.clone(), move |nid: i32| -> String {
                let doc = d.borrow();
                let id = nid as NodeId;
                if doc.is_live(id) {
                    applied_style(&doc, id).to_string()
                } else {
                    String::new()
                }
            })?,
        )?;
    }

    // -- __oasis_style_get(nid, prop) -> String -----------------------
    {
        let d = Rc::clone(doc);
        globals.set(
            "__oasis_style_get",
            Function::new(ctx.clone(), move |nid: i32, prop: String| -> String {
                let doc = d.borrow();
                let id = nid as NodeId;
                if !doc.is_live(id) {
                    return String::new();
                }
                let prop = prop.to_ascii_lowercase();
                parse_style_attr(applied_style(&doc, id))
                    .into_iter()
                    .find_map(|(p, v)| (p == prop).then_some(v))
                    .unwrap_or_default()
            })?,
        )?;
    }
    Ok(())
}

/// Replace `id`'s children with a single text node (none for empty
/// `text`), logging the freed subtree ids.
fn set_text_logged(doc: &mut Document, id: NodeId, text: &str, freed: &FreedLog) {
    free_children_logged(doc, id, freed);
    if !text.is_empty() {
        let text_id = doc.add_node(NodeKind::Text(text.to_string()));
        doc.append_child(id, text_id);
    }
}

/// Longest address scripts can go to or put in the history, in bytes. The
/// history keeps a hundred, outside of the JS heap limit.
const MAX_SCRIPT_URL_BYTES: usize = 128 * 1024;

/// Most actions other than loading a page queued between drains.
pub(super) const MAX_PENDING_ACTIONS: usize = 16;

/// Queue `action`, keeping the queue bounded. The queue lives outside the
/// JS heap limit and every queued `Navigate` used to be loaded in turn,
/// so `for (;;) location.href = big + i` both grew host memory and
/// queued unbounded page loads. As in a browser, a new navigation
/// cancels the pending ones; the others are capped at
/// [`MAX_PENDING_ACTIONS`]. Returns whether it was queued.
pub(super) fn queue_nav(nav: &SharedNavActions, action: JsNavAction) -> bool {
    if let JsNavAction::Navigate(url) | JsNavAction::State { url, .. } = &action
        && url.len() > MAX_SCRIPT_URL_BYTES
    {
        log::warn!("a script's address of {} bytes is ignored", url.len());
        return false;
    }
    let mut queue = nav.borrow_mut();
    if matches!(action, JsNavAction::Navigate(_)) {
        // (What does not load a page stays.)
        queue.retain(|a| {
            !matches!(
                a,
                JsNavAction::Navigate(_) | JsNavAction::Back | JsNavAction::Forward
            )
        });
    }
    // Only the last position counts.
    if matches!(action, JsNavAction::ScrollTo(_)) {
        queue.retain(|a| !matches!(a, JsNavAction::ScrollTo(_)));
    }
    let is_load = matches!(action, JsNavAction::Navigate(_));
    if !is_load && queue.len() >= MAX_PENDING_ACTIONS {
        return false;
    }
    queue.push(action);
    true
}

/// Install `location.assign()` / `history.back()` / `history.forward()`
/// helpers that push onto the shared navigation queue.
pub(super) fn install_nav_bindings(ctx: &Ctx<'_>, nav_actions: &SharedNavActions) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_location_assign(url) ---------------------------------
    {
        let nav = Rc::clone(nav_actions);
        globals.set(
            "__oasis_location_assign",
            Function::new(ctx.clone(), move |url: String| {
                queue_nav(&nav, JsNavAction::Navigate(url));
            })?,
        )?;
    }

    // -- __oasis_history_back() ---------------------------------------
    {
        let nav = Rc::clone(nav_actions);
        globals.set(
            "__oasis_history_back",
            Function::new(ctx.clone(), move || {
                queue_nav(&nav, JsNavAction::Back);
            })?,
        )?;
    }

    // -- __oasis_history_forward() ------------------------------------
    {
        let nav = Rc::clone(nav_actions);
        globals.set(
            "__oasis_history_forward",
            Function::new(ctx.clone(), move || {
                queue_nav(&nav, JsNavAction::Forward);
            })?,
        )?;
    }

    Ok(())
}

/// Install `__oasis_computed_style` backing `getComputedStyle()`.
pub(super) fn install_computed_style_binding(
    ctx: &Ctx<'_>,
    styles: Option<&SharedStyles>,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- __oasis_computed_style(nid, prop) -> String ---------------------
    {
        let styles_ref: SharedStyles = match styles {
            Some(s) => Rc::clone(s),
            None => Rc::new(RefCell::new(Vec::new())),
        };
        globals.set(
            "__oasis_computed_style",
            Function::new(ctx.clone(), move |nid: i32, prop: String| -> String {
                let styles_borrow: std::cell::Ref<'_, Vec<Option<SharedStyle>>> =
                    styles_ref.borrow();
                let id = nid as NodeId;
                if id < styles_borrow.len()
                    && let Some(ref style) = styles_borrow[id]
                {
                    return style.get_property_value(&prop);
                }
                String::new()
            })?,
        )?;
    }

    Ok(())
}

// ------------------------------------------------------------------
// CSS selector matching for querySelector / querySelectorAll
// ------------------------------------------------------------------

/// Walk the subtree rooted at `root` (excluding `root` itself)
/// and collect element node IDs that match any selector in `sel_list`.
/// If `first_only` is true, stop after the first match.
fn find_matching(
    doc: &Document,
    root: NodeId,
    sel_list: &crate::css::parser::SelectorList,
    first_only: bool,
) -> Vec<NodeId> {
    use crate::css::cascade::CascadeContext;
    use crate::css::cascade::matching::matches_selector;

    let ctx = CascadeContext::default();
    let mut results = Vec::new();
    let mut stack: Vec<NodeId> = doc.nodes[root].children.clone();
    // Reverse so we process in document order (left to right).
    stack.reverse();
    while let Some(nid) = stack.pop() {
        if matches!(doc.nodes[nid].kind, NodeKind::Element(_))
            && sel_list
                .selectors
                .iter()
                .any(|sel| matches_selector(doc, nid, sel, &ctx))
        {
            results.push(nid);
            if first_only {
                return results;
            }
        }
        // Push children in reverse order for DFS document order.
        let children = &doc.nodes[nid].children;
        // (What a `<template>` holds is not in the document.)
        if doc.element(nid).is_some_and(|e| e.tag == TagName::Template) {
            continue;
        }
        for &child in children.iter().rev() {
            stack.push(child);
        }
    }
    results
}

// ------------------------------------------------------------------
// Inline style helpers
// ------------------------------------------------------------------

/// The text of element `id`'s `style` attribute as far as it is applied:
/// empty when a CSP refused it.
fn applied_style(doc: &Document, id: NodeId) -> &str {
    if doc.is_style_refused(id) {
        return "";
    }
    doc.element(id)
        .and_then(|e| e.get_attribute("style"))
        .unwrap_or("")
}

/// Replace element `id`'s inline style through the CSSOM, which
/// `style-src` does not govern. Returns whether the applied style changed.
fn write_applied_style(doc: &mut Document, id: NodeId, css: &str) -> bool {
    if applied_style(doc, id) == css {
        return false;
    }
    let NodeKind::Element(e) = &mut doc.nodes[id].kind else {
        return false;
    };
    e.set_attribute("style", css);
    doc.set_style_refused(id, false);
    true
}

/// Parse an inline `style` attribute value into property/value pairs.
fn parse_style_attr(style: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for decl in style.split(';') {
        let decl = decl.trim();
        if decl.is_empty() {
            continue;
        }
        if let Some((prop, val)) = decl.split_once(':') {
            result.push((prop.trim().to_ascii_lowercase(), val.trim().to_string()));
        }
    }
    result
}
