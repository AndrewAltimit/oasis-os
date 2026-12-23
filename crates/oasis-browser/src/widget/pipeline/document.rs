//! Building a page from HTML source: parse, cascade, layout, form
//! state and the link map (`load_html`).

use super::*;

impl BrowserWidget {
    /// Parse HTML, run the CSS cascade, build layout, and prepare
    /// for painting.
    /// Maximum HTML source size accepted for parsing (10 MB).
    pub(super) const MAX_HTML_SOURCE_BYTES: usize = 10 * 1024 * 1024;

    pub fn load_html(&mut self, html_source: &str, url: &str) {
        self.diag(&format!(
            "[BR] load_html start: {} bytes",
            html_source.len()
        ));
        // Guard against oversized HTML input.
        let source = if html_source.len() > Self::MAX_HTML_SOURCE_BYTES {
            log::warn!(
                "HTML source too large ({} bytes), truncating to {} bytes",
                html_source.len(),
                Self::MAX_HTML_SOURCE_BYTES,
            );
            &html_source[..html_source.floor_char_boundary(Self::MAX_HTML_SOURCE_BYTES)]
        } else {
            html_source
        };
        self.release_page();

        // 1. Tokenize and build DOM, reusing the previous document's
        //    arena allocation when available to avoid reallocations.
        //    The tree builder drives the tokenizer (raw text only for HTML
        //    elements, CDATA in SVG); `<noscript>` is markup without JS.
        self.diag("[BR] html parse start");
        let options = html::tree_builder::ParseOptions {
            scripting: cfg!(feature = "javascript"),
        };
        let mut doc = if let Some(old_doc) = self.document.take() {
            html::tree_builder::TreeBuilder::parse_reuse(source, options, old_doc)
        } else {
            html::tree_builder::TreeBuilder::parse_with(source, options)
        };
        self.diag(&format!("[BR] tree build done: {} nodes", doc.nodes.len()));
        // The cascade below reads `hover_node`, so clear the previous
        // page's node references before it runs.
        self.clear_node_references();

        // 1a. The page's CSP, now that its <meta> policies are known.
        self.csp = PageCsp::new(self.page_csp.clone(), &doc);
        if self.csp.full().is_some() {
            let csp = &self.csp;
            page_csp::refuse_style_attributes(&mut doc, |doc, id| csp.at(doc, id));
        }

        // 1b. Execute inline <script> blocks (if JS enabled).
        #[cfg(feature = "javascript")]
        let doc = self.run_page_scripts(doc, url);

        // 2. Extract page title.
        let title = doc.title().unwrap_or_else(|| url.to_string());

        // 3. Collect <style> blocks and inline style="" attributes from DOM.
        //    Cache them so hover restyles don't re-parse.
        self.diag("[BR] collect stylesheets start");
        let media_viewport = self.media_viewport();
        let (author_sheets, author_sheet_positions) =
            Self::collect_style_sheets(&doc, media_viewport, &self.csp);
        let inline_styles = Self::collect_inline_styles(&doc);
        self.diag(&format!(
            "[BR] collect stylesheets done: {} sheets, {} inline",
            author_sheets.len(),
            inline_styles.len()
        ));

        // 3b. Collect `<link rel="stylesheet" href>` URLs and dispatch
        //     async fetches. The initial render applies only inline
        //     `<style>` sheets so the page appears immediately; external
        //     sheets are re-cascaded and relaid out as they arrive. This
        //     is the primary reason old.reddit.com renders as unstyled
        //     bullets without this pass — the site ships essentially no
        //     inline CSS.
        let (linked_urls, linked_positions) =
            Self::collect_linked_stylesheet_urls(&doc, url, &self.csp);
        self.external_stylesheets = vec![None; linked_urls.len()];
        self.external_stylesheet_sources = vec![None; linked_urls.len()];
        self.styled_viewport = (self.window_w, self.window_h);
        self.media_dependent_css = author_sheet_positions
            .iter()
            .any(|&nid| css_uses_media_queries(&doc.text_content(nid)));
        self.external_stylesheet_positions = linked_positions;
        #[cfg(native_net)]
        {
            self.pending_io_stylesheets.clear();
            self.pending_vfs_stylesheets.clear();
            self.imported_stylesheet_urls.clear();
        }
        self.pending_external_css_apply = false;
        if !linked_urls.is_empty() {
            self.submit_external_stylesheets(linked_urls, url);
        }

        // 4. CSS cascade: user-agent + author stylesheets + inline styles.
        self.diag("[BR] cascade start");
        let ua_sheet = css::default::default_stylesheet();
        let mut all_sheets: Vec<&css::parser::Stylesheet> = vec![ua_sheet];
        for sheet in &author_sheets {
            all_sheets.push(sheet);
        }
        let mut styles = {
            let ctx = css::cascade::CascadeContext {
                hover_node: self.hover_node,
                visited_urls: Some(&self.visited_urls),
                focused_node: None,
                containers: None,
                global_layers: None,
            };
            css::cascade::style_tree(&doc, &all_sheets, &inline_styles, &ctx)
        };
        self.diag("[BR] selector index start");
        let selector_index = css::cascade::SelectorIndex::build(&all_sheets);
        self.diag(&format!("[BR] cascade done: {} styles", styles.len()));

        // 4b. Web fonts: collect @font-face rules from stylesheets.
        //     Actual font data loading happens in `load_web_fonts()`
        //     which is called with VFS access before the first paint.
        #[cfg(feature = "web-fonts")]
        {
            let mut font_reg = self.font_registry.borrow_mut();
            // Clear previous page's fonts, and the glyph textures keyed
            // by their (now reused) font ids.
            *font_reg = crate::font::FontRegistry::new();
            self.glyph_tex_cache.clear_into(&mut self.retired_textures);
            self.fonts_load_attempted = false;

            // Collect @font-face rules from all stylesheets.
            for sheet in &all_sheets {
                font_reg.collect_font_faces(&sheet.font_faces);
            }
        }

        // 5. Build link href map from DOM.
        let href_map = Self::build_link_map(&doc);

        // 6. Build layout tree.
        self.diag("[BR] layout start");
        let content_h = self.config.content_height(self.window_h);
        self.refresh_image_info();
        layout_measurer!(self, measurer);
        let viewport_w = self.window_w as f32;
        let viewport_h = content_h as f32;
        let zoom = self.config.zoom_level;
        let mut layout_root = layout::block::build_layout_tree(
            &doc,
            &crate::zoomed(&styles, zoom),
            measurer,
            viewport_w,
            viewport_h,
            Some(url),
            &self.cached_image_info,
        );
        self.diag("[BR] layout done");

        // 6b. `@container` queries: if any author/UA rule is gated behind
        //     a container condition, do a second cascade+layout pass with
        //     the post-layout container sizes plumbed into cascade. Pages
        //     without container queries skip the work entirely.
        let container_lookup = if css::cascade::stylesheets_use_container_queries(&all_sheets) {
            let first_lookup =
                crate::layout::container_query::build_container_lookup(&layout_root, zoom);
            if !first_lookup.is_empty() {
                self.diag("[BR] container-query restyle");
                let ctx = css::cascade::CascadeContext {
                    hover_node: self.hover_node,
                    visited_urls: Some(&self.visited_urls),
                    focused_node: None,
                    containers: Some(&first_lookup),
                    global_layers: None,
                };
                styles = css::cascade::style_tree(&doc, &all_sheets, &inline_styles, &ctx);
                layout_root = layout::block::build_layout_tree(
                    &doc,
                    &crate::zoomed(&styles, zoom),
                    measurer,
                    viewport_w,
                    viewport_h,
                    Some(url),
                    &self.cached_image_info,
                );
                // Rebuild from the post-second-layout tree so the
                // cached lookup reflects the *final* container sizes.
                // Hover/focus restyles reuse this and would otherwise
                // see stale pre-restyle dimensions for nested
                // container-query cases.
                Some(crate::layout::container_query::build_container_lookup(
                    &layout_root,
                    zoom,
                ))
            } else {
                Some(first_lookup)
            }
        } else {
            None
        };

        // Update shared computed styles for JS getComputedStyle().
        #[cfg(feature = "javascript")]
        {
            *self.js_styles.borrow_mut() = styles.clone();
        }

        // 4b. Register CSS animations with the animation engine using
        //     the final styles (after any container-query restyle).
        self.start_page_animations(ua_sheet, &author_sheets, &styles);
        drop(all_sheets);

        // Cache parsed sheets and selector index for hover restyles.
        self.cached_author_sheets = author_sheets;
        self.cached_author_sheet_positions = author_sheet_positions;
        self.cached_inline_styles = inline_styles;
        self.cached_selector_index = Some(selector_index);
        self.container_lookup = container_lookup;

        // 7a. Collect canvas states from layout tree.
        #[cfg(feature = "javascript")]
        {
            self.canvas_states.borrow_mut().clear();
            crate::canvas::collect_canvas_states(&layout_root, &self.canvas_states);
        }

        // 7. Store results.
        self.body_node_id = doc.body();
        self.document = Some(doc);
        self.styles = styles;
        self.href_map = href_map;
        self.layout_root = Some(layout_root);
        self.image_assign_pending = true;
        self.link_map.clear();

        self.scroll.reset();
        // Seed the scrollable extent from the fresh layout right away:
        // history restores (`go_back`) and fragment scrolls position the
        // viewport before the first paint records the display list, and
        // `ScrollState` clamps against this height.
        if let Some(layout) = &self.layout_root {
            self.scroll
                .set_content_height(layout.scrollable_height() as i32);
        }
        self.nested_scroll_offsets.clear();
        self.state = LoadingState::Idle;
        self.layout_dirty = false;
        self.last_layout_w = self.window_w;
        // Invalidate the cached display list so it gets rebuilt on next paint.
        self.display_list.clear();
        self.display_list_stale = true;

        // 8. Update navigation (skip if restoring from history).
        let initiator = self.load_initiator.take();
        if !self.skip_nav_push {
            self.nav.navigate(url, &title);
            self.nav.set_initiator(initiator);
        }
        self.skip_nav_push = false;
        // The entry now shows this document, which has no script state.
        self.document_id = self.document_id.wrapping_add(1);
        self.nav.set_document(self.document_id, 0);
        #[cfg(feature = "javascript")]
        {
            self.js_boxes_stale.set(true);
            self.js_view = ((self.window_w, self.window_h), 0);
        }

        // 9. `page#fragment` loads land on the fragment target.
        if let Some((_, fragment)) = url.split_once('#') {
            let fragment = fragment.to_string();
            self.scroll_to_fragment(&fragment);
        }

        // 10. The first `autofocus` control gets the focus.
        let first = self.document.as_ref().and_then(|doc| {
            crate::forms::controls::within(doc, doc.root).find(|&n| {
                doc.element(n)
                    .is_some_and(|e| e.get_attribute("autofocus").is_some())
                    && crate::forms::controls::is_focusable(doc, n)
            })
        });
        #[cfg(feature = "javascript")]
        self.after_script();
        if first.is_some() && self.focused_node.is_none() {
            self.set_focus(first);
        }
        self.search_page();
        self.diag("[BR] load_html done");
    }

    /// Free what the page on display takes (all but its DOM arena, which the
    /// next document is built in), so that a small device never has to hold
    /// two pages at once.
    fn release_page(&mut self) {
        self.layout_root = None;
        self.styles = Vec::new();
        self.display_list = crate::paint::display_list::DisplayList::new();
        #[cfg(feature = "javascript")]
        {
            self.js_engine = None;
            self.js_doc = None;
            self.js_styles.replace(Vec::new());
            self.canvas_states.borrow_mut().clear();
        }
    }

    /// Run the page's inline scripts against `doc` and keep the engine
    /// (and its shared document) for event dispatch; returns the
    /// document as the scripts left it. A page without scripts and event
    /// handlers gets no engine.
    ///
    /// The document is wrapped in `Rc<RefCell<>>` so JS closures can
    /// mutate it. After the engine is dropped (freeing all JS-side `Rc`
    /// clones), the `Rc` unwraps to an owned `Document` again.
    #[cfg(feature = "javascript")]
    fn run_page_scripts(&mut self, doc: html::dom::Document, url: &str) -> html::dom::Document {
        // Drop any previously retained engine before loading a new page.
        self.js_engine = None;
        self.js_doc = None;
        self.js_page = js_dom::SharedPage::default();
        self.js_nav_actions.borrow_mut().clear();
        let (scripts, deferred) = Self::collect_scripts(&doc, &self.csp);
        // Most pages of plain HTML have nothing to run: an engine would
        // cost them its start, its heap and a second copy of the document.
        if scripts.is_empty() && deferred.is_empty() && !js_dom::has_handlers(&doc) {
            self.deferred_scripts.clear();
            self.js_dom_dirty.set(false);
            return doc;
        }
        // Deferred scripts run after parsing: under the full policy.
        self.deferred_scripts = deferred.into_iter().map(|(_, text)| text).collect();
        // Each script runs under the policies of the metas before it.
        let scripts: Vec<(Option<CspPolicy>, NodeId, String)> = scripts
            .into_iter()
            .map(|(id, text)| (self.csp.at(&doc, id).cloned(), id, text))
            .collect();
        let live_csp = js_dom::SharedCsp::default();
        let shared: js_dom::SharedDoc = std::rc::Rc::new(std::cell::RefCell::new(doc));
        match oasis_js::JsEngine::new(self.config.js_memory_limit_bytes) {
            Ok(mut engine) => {
                engine.set_max_exec_ms(self.config.js_max_exec_ms);
                let s = std::rc::Rc::clone(&shared);
                let nav = std::rc::Rc::clone(&self.js_nav_actions);
                let js_sty = std::rc::Rc::clone(&self.js_styles);
                let ls = std::rc::Rc::clone(&self.js_local_storage);
                let dirty = std::rc::Rc::clone(&self.js_dom_dirty);
                let page = std::rc::Rc::clone(&self.js_page);
                page.viewport.set(self.css_viewport());
                page.history_length
                    .set(self.nav.len_after_load(!self.skip_nav_push));
                // Reset between page loads so a previous page's
                // mutation doesn't force an extra relayout here.
                dirty.set(false);
                if let Err(e) = engine.with_context(|ctx| {
                    js_dom::install_document_global_with_csp(
                        &ctx,
                        &s,
                        url,
                        &nav,
                        &js_sty,
                        &live_csp,
                        self.tls.clone(),
                        Some(&ls),
                        Some(&dirty),
                        &page,
                    )
                }) {
                    log::warn!("JS DOM install failed: {}", e.message);
                    self.record_error(
                        crate::BrowserErrorKind::Script,
                        format!("JS DOM install: {}", e.message),
                    );
                }
                // Install canvas 2D context bindings.
                #[cfg(feature = "canvas")]
                {
                    let cm = std::rc::Rc::clone(&self.canvas_states);
                    if let Err(e) =
                        engine.with_context(|ctx| js_dom::install_canvas_bindings(&ctx, &cm))
                    {
                        log::warn!("Canvas bindings install failed: {}", e.message);
                    }
                }
                let enforce = |policy: Option<CspPolicy>| {
                    let allows_eval = policy.as_ref().is_none_or(CspPolicy::allows_eval);
                    if !allows_eval && let Err(e) = engine.disable_string_compilation() {
                        log::error!("cannot enforce CSP on eval: {}", e.message);
                    }
                    live_csp.replace(policy);
                };
                for (policy, id, script) in scripts {
                    enforce(policy);
                    let _ = engine.eval(&format!("__oasis_script({id})"));
                    let _ = engine.eval(&script);
                }
                let _ = engine.eval("__oasis_script(-1)");
                enforce(self.csp.full().cloned());
                // Install site-compat shims (togglecomment, etc.)
                // before wiring inline handlers, so onclick bodies
                // that reference them find defined globals. User
                // scripts already ran and can override if they
                // defined their own versions.
                js_dom::install_site_compat_shims(&engine);
                // Register inline event handlers (onclick, etc.)
                // after scripts so Element class is available. CSP
                // `script-src-attr` judges each handler's own text.
                {
                    let doc_borrow = shared.borrow();
                    let allowed = |id: NodeId, body: &str| {
                        self.csp.at(&doc_borrow, id).is_none_or(|p| {
                            p.allows_inline(InlineKind::ScriptAttribute, None, body)
                        })
                    };
                    js_dom::register_inline_handlers(&engine, &doc_borrow, &allowed);
                }
                // readystatechange -> DOMContentLoaded -> window load.
                js_dom::fire_document_lifecycle(&engine);
                // Retain engine + shared doc for event dispatch.
                self.js_engine = Some(engine);
                self.js_doc = Some(std::rc::Rc::clone(&shared));
            },
            Err(e) => {
                log::warn!("JS engine init failed: {}", e.message);
                self.record_error(
                    crate::BrowserErrorKind::Script,
                    format!("JS engine init: {}", e.message),
                );
            },
        }
        // Mutations made while the page loaded are already in the
        // document we are about to lay out; don't replay them on the
        // first tick.
        self.js_dom_dirty.set(false);
        // Try to take ownership without cloning. This succeeds when
        // no JS engine was retained (init failure or no scripts).
        // When the engine holds a clone via js_doc, fall back to clone.
        match std::rc::Rc::try_unwrap(shared) {
            Ok(cell) => cell.into_inner(),
            Err(shared) => shared.borrow().clone(),
        }
    }

    /// Restart the animation engine with every `animation` the final
    /// styles declare, resolved against the UA and author `@keyframes`.
    fn start_page_animations(
        &mut self,
        ua_sheet: &css::parser::Stylesheet,
        author_sheets: &[css::parser::Stylesheet],
        styles: &[Option<css::values::SharedStyle>],
    ) {
        self.animation_engine = css::animation::AnimationEngine::new();
        // Cloned once per page, not once per animated node.
        let mut keyframes: Vec<css::parser::KeyframesRule> = Vec::new();
        for sheet in std::iter::once(ua_sheet).chain(author_sheets) {
            keyframes.extend(sheet.keyframes.iter().cloned());
        }
        for (node_id, maybe_style) in styles.iter().enumerate() {
            if let Some(computed) = maybe_style
                && !computed.animations.is_empty()
            {
                self.animation_engine
                    .start_animations(node_id, &computed.animations, &keyframes);
            }
        }
    }

    /// Walk the DOM to build a map of `<a>` element NodeIds to their
    /// `href` attribute values.
    pub fn build_link_map(doc: &html::dom::Document) -> HashMap<NodeId, String> {
        let mut map = HashMap::new();
        for (id, node) in doc.nodes.iter().enumerate() {
            if let html::dom::NodeKind::Element(elem) = &node.kind
                && elem.tag == html::dom::TagName::A
                && let Some(href) = elem.get_attribute("href")
            {
                map.insert(id, href.to_string());
            }
        }
        map
    }
}
