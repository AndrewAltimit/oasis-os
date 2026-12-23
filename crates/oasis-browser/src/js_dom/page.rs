//! What scripts share with the widget: the focus, form controls, the
//! address and where things are on the screen.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use oasis_js::rquickjs::{Ctx, Function, Result as JsResult};
use rustc_hash::FxHashMap;

use super::bindings::queue_nav;
use super::node_api::{ByteBudget, charge_bytes};
use super::{
    JsNavAction, NO_NODE, SharedCsp, SharedDirty, SharedDoc, SharedNavActions, mark_dirty,
};
use crate::css::parser::Stylesheet;
use crate::forms::controls;
use crate::forms::validation;
use crate::html::dom::{Document, Entered, NodeId, NodeKind};
use crate::loader::Url;
use crate::loader::csp::InlineKind;

/// State of the page that both scripts and the widget read and change.
#[derive(Debug)]
pub struct PageState {
    /// The node with the focus, or -1.
    pub focus: Cell<i32>,
    /// The selection in the focused text control, in UTF-16 units.
    pub selection: Cell<(u32, u32)>,
    /// ... and one that a script asked for.
    pub wanted_selection: Cell<Option<(u32, u32)>>,
    /// The page's address.
    pub location: RefCell<String>,
    /// The size of the viewport in CSS pixels.
    pub viewport: Cell<(f32, f32)>,
    /// How far the page is scrolled, and how far it can be.
    pub scroll: Cell<(f32, f32)>,
    pub max_scroll: Cell<f32>,
    /// The border box of each node on the page as it was last laid out.
    pub boxes: RefCell<Vec<Option<[f32; 4]>>>,
    /// How many entries the history has.
    pub history_length: Cell<u32>,
    /// How often the node with an id was freed: another count, another
    /// node.
    pub freed: RefCell<FxHashMap<NodeId, u32>>,
}

impl Default for PageState {
    fn default() -> Self {
        Self {
            focus: Cell::new(NO_NODE),
            selection: Cell::default(),
            wanted_selection: Cell::default(),
            location: RefCell::default(),
            viewport: Cell::default(),
            scroll: Cell::default(),
            max_scroll: Cell::default(),
            boxes: RefCell::default(),
            history_length: Cell::new(1),
            freed: RefCell::default(),
        }
    }
}

pub type SharedPage = Rc<PageState>;

/// A script's node id as an index, if there is such a node.
fn live(doc: &Document, nid: i32) -> Option<NodeId> {
    usize::try_from(nid).ok().filter(|&id| doc.is_live(id))
}

/// Install the helpers about form controls.
pub(super) fn install_form_bindings(
    ctx: &Ctx<'_>,
    doc: &SharedDoc,
    dirty: &Option<SharedDirty>,
    budget: &ByteBudget,
) -> JsResult<()> {
    let globals = ctx.globals();
    // A helper that reads something about a node: `None` if there is none.
    macro_rules! read {
        ($name:literal, |$doc:ident, $id:ident| -> $t:ty $body:block) => {{
            let d = Rc::clone(doc);
            let read = move |nid: i32| -> Option<$t> {
                let $doc = &*d.borrow();
                let $id = live($doc, nid)?;
                $body
            };
            globals.set($name, Function::new(ctx.clone(), read)?)?;
        }};
    }
    read!("__oasis_value", |doc, id| -> String {
        Some(controls::value(doc, id))
    });
    read!("__oasis_is_on", |doc, id| -> bool {
        Some(controls::is_checked(doc, id))
    });
    read!("__oasis_label", |doc, id| -> String {
        Some(controls::option_label(doc, id))
    });
    read!("__oasis_selected", |doc, id| -> Vec<i32> {
        let options = controls::options(doc, id);
        let selected = controls::selected(doc, id, &options);
        Some(selected.into_iter().map(|i| i as i32).collect())
    });
    read!("__oasis_form", |doc, id| -> i32 {
        controls::owner(doc, id).map(|n| n as i32)
    });
    read!("__oasis_controls", |doc, id| -> Vec<i32> {
        let listed = |&n: &NodeId| {
            let e = doc.element(n);
            !e.is_some_and(|e| e.get_attribute("type").is_some_and(|t| t == "image"))
        };
        let of_form = controls::of_form(doc, id);
        Some(
            of_form
                .into_iter()
                .filter(listed)
                .map(|n| n as i32)
                .collect(),
        )
    });
    read!("__oasis_labeled", |doc, id| -> i32 {
        controls::labeled(doc, id).map(|n| n as i32)
    });
    read!("__oasis_disabled", |doc, id| -> bool {
        Some(controls::is_disabled(doc, id))
    });
    read!("__oasis_focusable", |doc, id| -> bool {
        Some(controls::is_focusable(doc, id))
    });
    read!("__oasis_problem", |doc, id| -> String {
        validation::problem(doc, id)
    });

    // -- __oasis_entries(form, submitter) -> [name, value, name, ..] ----
    let d = Rc::clone(doc);
    globals.set(
        "__oasis_entries",
        Function::new(ctx.clone(), move |form: i32, submitter: i32| {
            let doc = d.borrow();
            let Some(form) = live(&doc, form) else {
                return Vec::new();
            };
            let entries = controls::entries(&doc, form, live(&doc, submitter));
            entries
                .into_iter()
                .flat_map(|(k, v)| [k, v])
                .collect::<Vec<String>>()
        })?,
    )?;

    // A helper that changes something, by as much text as given.
    let change = |name: &str, change: fn(&mut Document, NodeId, i32, &str)| -> JsResult<()> {
        let (d, dirty, budget) = (Rc::clone(doc), dirty.clone(), Rc::clone(budget));
        let f = move |nid: i32, n: i32, text: String| {
            let mut doc = d.borrow_mut();
            if let Some(id) = live(&doc, nid)
                && charge_bytes(&doc, &budget, text.len())
            {
                change(&mut doc, id, n, &text);
                mark_dirty(&dirty);
            }
        };
        globals.set(name, Function::new(ctx.clone(), f)?)
    };
    change("__oasis_set_value", |doc, id, _, v| {
        controls::set_value(doc, id, v)
    })?;
    change("__oasis_set_on", |doc, id, on, _| {
        controls::set_checked(doc, id, on != 0)
    })?;
    change("__oasis_select_option", |doc, id, index, _| {
        controls::select_option(doc, id, usize::try_from(index).ok());
    })?;
    change("__oasis_reset_form", |doc, id, _, _| {
        controls::reset(doc, id)
    })?;
    change("__oasis_set_problem", |doc, id, _, text| {
        if let NodeKind::Element(e) = &mut doc.nodes[id].kind {
            let entered = e.entered.get_or_insert_with(Box::<Entered>::default);
            entered.invalid = (!text.is_empty()).then(|| text.to_string());
        }
    })
}

/// Install the helpers about the page as a whole.
pub(super) fn install_page_bindings(
    ctx: &Ctx<'_>,
    page: &SharedPage,
    doc: &SharedDoc,
    nav: &SharedNavActions,
    csp: &SharedCsp,
) -> JsResult<()> {
    let globals = ctx.globals();
    macro_rules! page_fn {
        ($name:literal, |$page:ident $(, $arg:ident: $t:ty)*| $(-> $r:ty)? $body:block) => {{
            let $page = Rc::clone(page);
            let f = move |$($arg: $t),*| $(-> $r)? { $body };
            globals.set($name, Function::new(ctx.clone(), f)?)?;
        }};
    }
    page_fn!("__oasis_focus", |page| -> i32 { page.focus.get() });
    page_fn!("__oasis_focus_set", |page, nid: i32| {
        page.focus.set(nid)
    });
    page_fn!("__oasis_selection", |page| -> Vec<u32> {
        let (start, end) = page.wanted_selection.get().unwrap_or(page.selection.get());
        vec![start, end]
    });
    page_fn!("__oasis_select", |page, start: u32, end: u32| {
        page.wanted_selection.set(Some((start.min(end), end)));
    });
    page_fn!("__oasis_location", |page| -> String {
        page.location.borrow().clone()
    });
    page_fn!("__oasis_history_length", |page| -> u32 {
        page.history_length.get()
    });
    // Viewport width and height, scroll x and y, height of the page.
    page_fn!("__oasis_view", |page| -> Vec<f32> {
        let ((w, h), (x, y)) = (page.viewport.get(), page.scroll.get());
        vec![w, h, x, y, page.max_scroll.get() + h]
    });
    page_fn!("__oasis_box", |page, nid: i32| -> Vec<f32> {
        let boxes = page.boxes.borrow();
        let found = usize::try_from(nid).ok().and_then(|n| *boxes.get(n)?);
        found.unwrap_or_default().to_vec()
    });

    // -- __oasis_url(url, base) -> [scheme, host, port, path, query, fragment]
    // An empty `base` is none. Absent parts are "", present ones start
    // with their delimiter.
    globals.set(
        "__oasis_url",
        Function::new(
            ctx.clone(),
            |url: String, base: String| -> Option<Vec<String>> {
                let u = if base.is_empty() {
                    Url::parse(url.trim())?
                } else {
                    Url::parse(base.trim())?.resolve(url.trim())?
                };
                let with = |mark: char, part: Option<String>| match part {
                    Some(p) if !p.is_empty() => format!("{mark}{p}"),
                    _ => String::new(),
                };
                // (As it is sent, with spaces and the like encoded.)
                let (path, query) = match u.scheme.as_str() {
                    "http" | "https" => {
                        let target = u.request_target();
                        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                        (path.to_string(), Some(query.to_string()))
                    },
                    _ => (u.path, u.query),
                };
                Some(vec![
                    u.scheme,
                    u.host,
                    u.port.map(|p| p.to_string()).unwrap_or_default(),
                    path,
                    with('?', query),
                    with('#', u.fragment),
                ])
            },
        )?,
    )?;

    // -- __oasis_utf8(bytes) -> string -----------------------------------
    globals.set(
        "__oasis_utf8",
        Function::new(ctx.clone(), |bytes: Vec<u8>| -> String {
            let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            String::from_utf8_lossy(text).into_owned()
        })?,
    )?;

    // -- __oasis_media(query) -> bool -----------------------------------
    {
        let page = Rc::clone(page);
        globals.set(
            "__oasis_media",
            Function::new(ctx.clone(), move |query: String| -> bool {
                let (width, height) = page.viewport.get();
                let viewport = crate::media_viewport(width, height);
                let css = format!("@media {query} {{ a {{ color: red }} }}");
                let one_rule = !query.contains(['{', '}', ';', '"', '\'', '/']);
                one_rule
                    && !Stylesheet::parse_with_viewport(&css, viewport)
                        .rules
                        .is_empty()
            })?,
        )?;
    }

    // -- __oasis_push_state(url, id, replace) -> 0 ok, 1 not allowed ----
    // The address may change only within the page's own origin: it is what
    // the user sees and what a reload asks for.
    {
        let (page, nav) = (Rc::clone(page), Rc::clone(nav));
        globals.set(
            "__oasis_push_state",
            Function::new(
                ctx.clone(),
                move |url: String, id: u32, replace: bool| -> i32 {
                    let here = page.location.borrow().clone();
                    let to = match Url::parse(&here) {
                        Some(base) if !url.is_empty() => match base.resolve(&url) {
                            // (`http://bank.example@this.host/` is, too.)
                            Some(to) if to.same_origin(&base) && to.userinfo == base.userinfo => {
                                to.to_string()
                            },
                            _ => return 1,
                        },
                        _ => here,
                    };
                    let action = JsNavAction::State {
                        url: to.clone(),
                        id,
                        replace,
                    };
                    if !queue_nav(&nav, action) {
                        return 1;
                    }
                    if !replace {
                        page.history_length
                            .set(page.history_length.get().saturating_add(1));
                    }
                    *page.location.borrow_mut() = to;
                    0
                },
            )?,
        )?;
    }

    // -- __oasis_ask(kind, node, x) -- something for the widget to do ----
    {
        let nav = Rc::clone(nav);
        globals.set(
            "__oasis_ask",
            Function::new(
                ctx.clone(),
                move |kind: String, n: i32, text: String| -> bool {
                    let node = usize::try_from(n).unwrap_or(usize::MAX);
                    let action = match kind.as_str() {
                        "submit" => JsNavAction::Submit {
                            form: node,
                            submitter: text.parse().ok(),
                            checked: true,
                        },
                        "send" => JsNavAction::Submit {
                            form: node,
                            submitter: None,
                            checked: false,
                        },
                        "show" => JsNavAction::ScrollToNode(node),
                        "scroll" => JsNavAction::ScrollTo(n),
                        "notice" => {
                            let end = text.floor_char_boundary(200);
                            JsNavAction::Notice(text[..end].to_string())
                        },
                        _ => return false,
                    };
                    queue_nav(&nav, action)
                },
            )?,
        )?;
    }

    // -- __oasis_handler(nid, attribute) -> function|undefined -----------
    // Compile an event handler attribute, if the page's CSP allows it.
    {
        let (d, csp) = (Rc::clone(doc), Rc::clone(csp));
        globals.set(
            "__oasis_handler",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, nid: i32, name: String| -> JsResult<()> {
                    let source = {
                        let doc = d.borrow();
                        let e = live(&doc, nid).and_then(|id| doc.element(id));
                        e.and_then(|e| e.get_attribute(&name)).map(str::to_string)
                    };
                    let Some(source) = source else { return Ok(()) };
                    let refused = csp.borrow().as_ref().is_some_and(|p| {
                        !p.allows_inline(InlineKind::ScriptAttribute, None, &source)
                    });
                    if refused {
                        log::warn!("CSP script-src blocked an inline {name} handler");
                        return Ok(());
                    }
                    // (Left in a global, which takes no lifetimes.)
                    ctx.eval(handler_source(&source, "__oasis_compiled"))
                },
            )?,
        )?;
    }
    Ok(())
}

/// JavaScript that assigns a function with the body `source` to a global.
pub(super) fn handler_source(source: &str, global: &str) -> String {
    format!("globalThis.{global} = function(event) {{ {source}\n}}; undefined")
}
