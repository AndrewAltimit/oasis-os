//! Rendering and paint methods for [`BrowserWidget`].

use oasis_types::backend::{Color, SdiBackend};
use oasis_types::error::Result;
use oasis_vfs::Vfs;

use crate::css::values::ComputedStyle;
use crate::forms::controls;
use crate::forms::edit::{TextEdit, TextShape};
use crate::html::dom::NodeId;
use crate::layout::box_model::{LayoutBox, Rect};
use crate::paint;
use crate::widget::input::chrome::FindBar;
use crate::widget::input::control::Notice;
use crate::widget::input::control::{POPUP_FONT, POPUP_ROW};
use crate::{BrowserWidget, Focus, LoadingState};

/// Behind selected text.
const SELECTION_BG: Color = Color::rgb(66, 133, 244);

/// How far text edited in a bar `width` wide is scrolled to show the caret.
fn edit_scroll(edit: &TextEdit, shape: TextShape, width: i32) -> i32 {
    let caret = shape.width(&edit.text()[..edit.caret()]);
    // (The end of a long text is kept at the end of the bar.)
    let most = (shape.width(edit.text()) + 2 - width).max(0);
    (caret + 2 - width * 3 / 4).clamp(0, most)
}

/// Draw text being edited, with its selection and caret, in a bar.
fn paint_edit(
    backend: &mut dyn SdiBackend,
    edit: &TextEdit,
    (x, y, width): (i32, i32, i32),
    font_size: u16,
    color: Color,
) -> Result<()> {
    if width <= 0 {
        return Ok(());
    }
    let shape = TextShape::plain(font_size);
    let text = edit.text();
    let scroll = edit_scroll(edit, shape, width);
    let at = |i: usize| x + shape.width(&text[..i]) - scroll;
    let h = u32::from(font_size) + 2;
    backend.push_clip_rect(x, y - 2, width as u32, h + 2)?;
    if let Some((lo, hi)) = edit.selection() {
        let (from, to) = (at(lo), at(hi));
        backend.fill_rect(from, y - 1, (to - from).max(0) as u32, h, SELECTION_BG)?;
    }
    // (Only what shows: a pasted text can be long.)
    let from = shape.at(text, scroll);
    let from = text[..from].char_indices().next_back().map_or(0, |c| c.0);
    let shown = truncate_to_pixels(&text[from..], font_size, width + 2 * i32::from(font_size));
    backend.draw_text(shown, at(from), y, font_size, color)?;
    backend.fill_rect(at(edit.caret()), y - 1, 2, h, color)?;
    backend.pop_clip_rect()
}

/// A star of `size` around `(cx, cy)`, filled if the page is bookmarked.
fn paint_star(
    backend: &mut dyn SdiBackend,
    (cx, cy, size): (f32, f32, f32),
    filled: bool,
    color: Color,
) -> Result<()> {
    let point = |i: usize| {
        let angle = (i as f32 * 36.0 - 90.0).to_radians();
        let r = if i.is_multiple_of(2) {
            size
        } else {
            size * 0.43
        };
        (
            (cx + r * angle.cos()).round() as i32,
            (cy + r * angle.sin()).round() as i32,
        )
    };
    let color = if filled {
        Color::rgb(231, 176, 43)
    } else {
        color
    };
    let (mx, my) = (cx as i32, cy as i32);
    for i in 0..10 {
        let ((x1, y1), (x2, y2)) = (point(i), point((i + 1) % 10));
        if filled {
            backend.fill_triangle(mx, my, x1, y1, x2, y2, color)?;
        }
        backend.draw_line(x1, y1, x2, y2, 1, color)?;
    }
    Ok(())
}

/// Truncate `text` to the longest UTF-8 prefix that renders in
/// `max_width_px` or fewer pixels at the given font size.
///
/// Binary search over character boundaries keeps the cost O(log n) in
/// string length and avoids the "cut through a multi-byte codepoint"
/// panic that a naive byte slice would hit. Used by the URL bar so
/// long URLs clip at a legible glyph edge instead of a garbled
/// half-character.
fn truncate_to_pixels(text: &str, font_size: u16, max_width_px: i32) -> &str {
    use oasis_types::backend::bitmap_measure_text;
    if max_width_px <= 0 {
        return "";
    }
    if bitmap_measure_text(text, font_size) as i32 <= max_width_px {
        return text;
    }
    // Binary-search for the largest char-boundary end offset that fits.
    let mut lo = 0;
    let mut hi = text.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mid = text.floor_char_boundary(mid);
        if mid == lo {
            break;
        }
        if bitmap_measure_text(&text[..mid], font_size) as i32 <= max_width_px {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    &text[..text.floor_char_boundary(lo)]
}

impl BrowserWidget {
    // ---------------------------------------------------------------
    // Painting
    // ---------------------------------------------------------------

    /// Paint the browser to the backend.
    ///
    /// Draws chrome (URL bar, navigation buttons, status bar) and
    /// the page content viewport.
    /// Per-frame update: process pending image loads within a time budget,
    /// advance CSS animations and transitions.
    ///
    /// Call this once per frame before `paint()`. Images stream in
    /// progressively so the page is never blocked waiting for all images.
    pub fn tick(&mut self, vfs: &dyn Vfs) {
        // Drain any VFS-scheme `<link rel=stylesheet>` entries queued
        // during the previous `load_html`. VFS access requires the
        // caller's handle, which only the tick path holds.
        #[cfg(native_net)]
        self.load_pending_vfs_stylesheets(vfs);

        // Poll the I/O thread for completed network requests.
        #[cfg(native_net)]
        self.poll_io_thread();

        // Re-cascade + relayout if external stylesheets arrived since
        // the last tick. Must run before `load_next_image_batch()` so
        // background-image URLs introduced by fresh CSS participate in
        // the same image fetch pass.
        self.apply_external_stylesheets_if_pending();

        self.load_next_image_batch(vfs, 8);

        // Load pending web fonts (first tick after page load).
        #[cfg(feature = "web-fonts")]
        self.load_web_fonts(vfs);

        // Advance smooth scrolling (a no-op unless `smooth_scroll`).
        self.scroll.tick();

        // Compute frame delta for animations/transitions.
        let now = web_time::Instant::now();
        let dt_ms = self
            .last_tick_time
            .map_or(16.0, |prev| prev.elapsed().as_secs_f32() * 1000.0);
        self.last_tick_time = Some(now);

        // Advance CSS animations and transitions.
        let anim_active = self.animation_engine.tick(dt_ms);
        let trans_active = self.transition_engine.tick(dt_ms);

        // Apply transition overrides to styles so layout and paint see
        // the interpolated values.
        if trans_active {
            for (nid, prop) in self.transition_engine.active_node_properties() {
                if let Some(val) = self.transition_engine.get_node_value(nid, prop)
                    && let Some(Some(style)) = self.styles.get_mut(nid)
                {
                    apply_transition_value(style, prop, val);
                }
            }
        }

        // Apply animation overrides to styles. The animation engine
        // interpolates numeric keyframe values each frame — feed them
        // into ComputedStyle so layout and paint see the animated state.
        if anim_active {
            for (nid, _) in self.animation_engine.active_node_properties() {
                let overrides = self.animation_engine.get_overrides(nid);
                for (prop, val) in &overrides {
                    if let Some(Some(style)) = self.styles.get_mut(nid) {
                        apply_transition_value(style, prop, *val);
                    }
                }
            }
        }

        if anim_active || trans_active {
            // Check if all animated properties are visual-only (color changes
            // that don't affect layout). If so, re-record the display list
            // instead of a full layout rebuild.
            let mut all_visual = true;
            let mut nodes: Vec<usize> = Vec::new();

            for (nid, props) in self.animation_engine.active_node_properties() {
                if props.iter().all(|p| is_visual_only_property(p)) {
                    nodes.push(nid);
                } else {
                    all_visual = false;
                    break;
                }
            }
            if all_visual {
                for (nid, prop) in self.transition_engine.active_node_properties() {
                    if is_visual_only_property(prop) {
                        nodes.push(nid);
                    } else {
                        all_visual = false;
                        break;
                    }
                }
            }

            if all_visual && !nodes.is_empty() {
                self.refresh_paint_styles();
            } else {
                self.layout_dirty = true;
            }
        }

        // Tick JS timers (setTimeout / setInterval).
        #[cfg(feature = "javascript")]
        if let Some(engine) = &self.js_engine {
            self.tell_page();
            let fired = engine.tick_timers(dt_ms as f64);
            if fired > 0 {
                self.layout_dirty = true;
            }
        }
        #[cfg(feature = "javascript")]
        self.tell_view_changes();

        // Execute deferred scripts after first paint.
        #[cfg(feature = "javascript")]
        if !self.deferred_scripts.is_empty() && !self.display_list_stale {
            self.execute_deferred_scripts();
        }

        // Timer callbacks and deferred scripts mutate the JS-side
        // document; pull those mutations into the rendered document
        // (re-cascade + relayout) or they never reach the screen.
        #[cfg(feature = "javascript")]
        self.after_script();

        // Process pending JS navigation actions.
        #[cfg(feature = "javascript")]
        {
            use crate::js_dom;
            let actions = js_dom::drain_nav_actions(&self.js_nav_actions);
            let document = self.document_id;
            for action in actions {
                // (The rest is about the page before.)
                if self.document_id != document || self.document.is_none() {
                    break;
                }
                match action {
                    js_dom::JsNavAction::State { url, id, replace } => {
                        if replace {
                            self.nav.replace_url(&url);
                            self.nav.set_document(self.document_id, id);
                        } else {
                            self.nav.update_scroll(self.scroll.scroll_y);
                            self.push_same_document(&url, id);
                        }
                    },
                    js_dom::JsNavAction::Submit {
                        form,
                        submitter,
                        checked,
                    } => {
                        self.submit(form, submitter, checked, vfs);
                    },
                    js_dom::JsNavAction::ScrollTo(y) => {
                        let y = y as f32 * self.config.zoom_level;
                        self.scroll.scroll_to(y as i32);
                    },
                    js_dom::JsNavAction::ScrollToNode(node) => self.scroll_to_node(node),
                    js_dom::JsNavAction::Notice(text) => {
                        self.show_notice(None, format!("The page says: {text}"));
                    },
                    js_dom::JsNavAction::Navigate(url) => {
                        self.follow_link(&url, vfs);
                    },
                    js_dom::JsNavAction::Back => {
                        self.go_back(vfs);
                    },
                    js_dom::JsNavAction::Forward => {
                        self.go_forward(vfs);
                    },
                }
            }
        }
    }

    /// Paint the browser: its chrome and the page.
    pub fn paint(&mut self, backend: &mut dyn SdiBackend) -> Result<()> {
        // Rebuild layout if the viewport was resized since last paint.
        let layout_changed = self.relayout_if_dirty();

        // Set clip to our window area.
        backend.set_clip_rect(self.window_x, self.window_y, self.window_w, self.window_h)?;

        // Paint chrome (URL bar + buttons).
        self.paint_chrome(backend)?;

        // Close the window clip before opening a tighter content clip.
        backend.reset_clip_rect()?;

        // Content viewport.
        let content_y = self.window_y + self.config.url_bar_height as i32;
        let content_h = self.config.content_height(self.window_h);

        backend.set_clip_rect(self.window_x, content_y, self.window_w, content_h)?;

        // Paint page background.
        backend.fill_rect(
            self.window_x,
            content_y,
            self.window_w,
            content_h,
            self.config.default_bg_color,
        )?;

        // Upload decoded images as GPU textures and assign to layout
        // nodes (first paint after navigation).
        self.ensure_image_textures(backend);

        // Collect @counter-style rules from author stylesheets for
        // list-marker rendering.
        let counter_styles: Vec<_> = self
            .cached_author_sheets
            .iter()
            .flat_map(|s| s.counter_styles.iter().cloned())
            .collect();

        // Paint layout tree via cached display list.
        if self.layout_root.is_some() {
            // Rebuild display list when layout changed or on first paint.
            // The display list is also cleared by load_html on navigation.
            let needs_rebuild = layout_changed
                || self.display_list_stale
                || self.display_list.is_empty()
                || self.full_repaint_needed;

            if needs_rebuild {
                self.record_display_list(content_y, content_h, &counter_styles);
                // Walks the whole tree, so only when the layout may have
                // changed, not on every scroll step.
                if let Some(layout) = &self.layout_root {
                    self.scroll
                        .set_content_height(layout.scrollable_height() as i32);
                }

                // Replay from the freshly built display list.
                self.replay_display_list(
                    backend,
                    0,
                    0,
                    Some((self.window_x, content_y, self.window_w, content_h)),
                )?;
            } else {
                // Scroll changed but layout didn't — replay with scroll delta.
                let dy = self.display_list_scroll_y - self.scroll.scroll_y;
                let dx = self.display_list_scroll_x - self.scroll.scroll_x;

                if dx != 0 || dy != 0 {
                    // Check if we can reuse the cached display list by replaying
                    // with a translation offset instead of re-recording.
                    //
                    // This is safe when the scroll delta is within the buffer
                    // zone (items beyond the visible area were already recorded).
                    // Sticky elements are handled via PushSticky/PopSticky
                    // which recompute their offset during replay.
                    let abs_dy = dy.unsigned_abs() as f32;
                    let abs_dx = dx.unsigned_abs() as f32;
                    let can_reuse =
                        abs_dy <= self.scroll.buffer_zone as f32 && abs_dx <= self.window_w as f32;

                    if can_reuse {
                        // Shift link_map regions by the per-frame scroll delta
                        // so hit testing remains accurate without re-recording.
                        // link_map_scroll_y/x tracks what the link positions
                        // are currently adjusted to; the per-frame delta is the
                        // difference between the current scroll and that value.
                        let link_dy = self.link_map_scroll_y - self.scroll.scroll_y;
                        let link_dx = self.link_map_scroll_x - self.scroll.scroll_x;
                        if link_dx != 0 || link_dy != 0 {
                            let at = |x: i32, y: i32| (x as f32, y as f32);
                            let from = at(self.link_map_scroll_x, self.link_map_scroll_y);
                            let to = at(self.scroll.scroll_x, self.scroll.scroll_y);
                            for link in &mut self.link_map {
                                link.rect.x += link_dx as f32;
                                link.rect.y += link_dy as f32;
                                if let Some(index) = link.sticky {
                                    let then = self.display_list.sticky_shift(index, from);
                                    let now = self.display_list.sticky_shift(index, to);
                                    link.rect.x += (now.0 - then.0) as f32;
                                    link.rect.y += (now.1 - then.1) as f32;
                                }
                            }
                            self.link_map_scroll_y = self.scroll.scroll_y;
                            self.link_map_scroll_x = self.scroll.scroll_x;
                        }

                        // Replay the cached display list with the TOTAL scroll
                        // delta from recording time applied as a translation
                        // offset. display_list_scroll_y/x is NOT updated here
                        // — it stays at the recording-time value so the
                        // cumulative offset remains correct across frames.
                        self.replay_display_list(
                            backend,
                            dx,
                            dy,
                            Some((self.window_x, content_y, self.window_w, content_h)),
                        )?;
                    } else {
                        // Scroll exceeded the buffer zone — re-record.
                        self.record_display_list(content_y, content_h, &counter_styles);

                        self.replay_display_list(
                            backend,
                            0,
                            0,
                            Some((self.window_x, content_y, self.window_w, content_h)),
                        )?;
                    }
                } else {
                    // Same scroll, same layout — replay cached display list.
                    self.replay_display_list(
                        backend,
                        0,
                        0,
                        Some((self.window_x, content_y, self.window_w, content_h)),
                    )?;
                }
            }
        }

        // Whatever path ran above, the display list now matches the
        // current layout.
        if self.layout_root.is_some() {
            self.display_list_stale = false;
        }
        self.full_repaint_needed = false;

        self.paint_matches(backend, content_y)?;
        self.paint_popup(backend)?;
        self.paint_bubble(backend)?;

        // Paint scrollbar when content overflows viewport.
        if self.scroll.max_scroll() > 0 {
            let sb_w: u32 = 6;
            let sb_x = self.window_x + self.window_w as i32 - sb_w as i32 - 1;
            let track_y = content_y;
            let track_h = content_h;

            // Track.
            // (Grey shows on light and dark pages.)
            backend.fill_rect(sb_x, track_y, sb_w, track_h, Color::rgba(128, 128, 128, 40))?;

            // Thumb: proportional to viewport/content ratio.
            let ratio = self.scroll.viewport_height as f32 / self.scroll.content_height as f32;
            let thumb_h = ((track_h as f32 * ratio) as u32).max(12).min(track_h);
            let scrollable = track_h - thumb_h;
            let frac = self.scroll.scroll_fraction();
            let thumb_y = track_y + (scrollable as f32 * frac) as i32;
            backend.fill_rect(
                sb_x,
                thumb_y,
                sb_w,
                thumb_h,
                Color::rgba(128, 128, 128, 180),
            )?;
        }

        // Paint status bar, below the content viewport.
        backend.set_clip_rect(self.window_x, self.window_y, self.window_w, self.window_h)?;
        self.paint_status_bar(backend)?;

        backend.reset_clip_rect()?;

        Ok(())
    }

    /// Record the layout tree into `self.display_list` for the content
    /// viewport at `content_y` (height `content_h`), refresh the link
    /// map, and remember the scroll position the list was recorded at.
    ///
    /// The recorded area extends `scroll.buffer_zone` pixels past the
    /// visible bottom so small scrolls can replay the cached list with a
    /// translation instead of re-recording.
    fn record_display_list(
        &mut self,
        content_y: i32,
        content_h: u32,
        counter_styles: &[crate::css::parser::CounterStyleRule],
    ) {
        let Some(layout) = &self.layout_root else {
            return;
        };
        let viewport = paint::PaintViewport {
            scroll_y: self.scroll.scroll_y as f32,
            scroll_x: self.scroll.scroll_x as f32,
            x: self.window_x,
            y: content_y,
            width: self.window_w as f32,
            height: content_h as f32 + self.scroll.buffer_zone as f32,
            visible_height: content_h as f32,
            editing: self.editing(),
            counter_styles: counter_styles.to_vec(),
        };
        self.link_map = paint::build_display_list(
            layout,
            viewport,
            &self.href_map,
            &mut self.display_list,
            &self.nested_scroll_offsets,
        );
        self.display_list_scroll_y = self.scroll.scroll_y;
        self.display_list_scroll_x = self.scroll.scroll_x;
        self.select_focused_link();
        self.link_map_scroll_y = self.scroll.scroll_y;
        self.link_map_scroll_x = self.scroll.scroll_x;
    }

    /// Helper: replay the display list with web font support when available.
    #[cfg(feature = "web-fonts")]
    fn replay_display_list(
        &mut self,
        backend: &mut dyn SdiBackend,
        dx: i32,
        dy: i32,
        clip: Option<(i32, i32, u32, u32)>,
    ) -> Result<()> {
        if self.font_registry.borrow().has_fonts() {
            let mut renderer = crate::font::BrowserWebFontRenderer {
                registry: &self.font_registry,
                tex_cache: &mut self.glyph_tex_cache,
            };
            self.display_list
                .replay_with_fonts(backend, dx, dy, clip, &mut renderer)
        } else {
            self.display_list.replay(backend, dx, dy, clip)
        }
    }

    /// Helper: replay the display list (no web font support).
    #[cfg(not(feature = "web-fonts"))]
    fn replay_display_list(
        &mut self,
        backend: &mut dyn SdiBackend,
        dx: i32,
        dy: i32,
        clip: Option<(i32, i32, u32, u32)>,
    ) -> Result<()> {
        self.display_list.replay(backend, dx, dy, clip)
    }

    /// Paint only the browser chrome (URL bar + status bar), skipping page
    /// content. Used when an external iframe is rendering the page.
    pub fn paint_chrome_only(&mut self, backend: &mut dyn SdiBackend) -> Result<()> {
        backend.set_clip_rect(self.window_x, self.window_y, self.window_w, self.window_h)?;
        self.paint_chrome(backend)?;
        self.paint_status_bar(backend)?;
        backend.reset_clip_rect()?;
        Ok(())
    }

    /// Width of the text in the URL bar.
    fn url_text_width(&self) -> i32 {
        let bar = self.window_w as i32 - 4 * self.config.button_width as i32;
        let star = if bar > crate::STAR_WIDTH * 3 {
            crate::STAR_WIDTH
        } else {
            4
        };
        (bar - 4 - star).max(0)
    }

    /// The character `x` pixels from the start of the text in the URL bar.
    pub(crate) fn url_index_at(&self, x: i32) -> usize {
        let shape = TextShape::plain(self.config.chrome_font_size());
        let scroll = edit_scroll(&self.url_edit, shape, self.url_text_width());
        shape.at(self.url_edit.text(), x + scroll)
    }

    /// Paint the URL bar and navigation buttons.
    pub fn paint_chrome(&self, backend: &mut dyn SdiBackend) -> Result<()> {
        use oasis_types::backend::bitmap_measure_text;

        let h = self.config.url_bar_height;
        let bw = self.config.button_width;
        let themed = self.config.use_themed_chrome;
        let r: u16 = 4; // Chrome element border radius.

        let label_fs = self.config.chrome_font_size();
        let label_h = i32::from(label_fs);

        // Vertical center for label baselines inside the chrome bar.
        let label_y = self.window_y + (h as i32 - label_h) / 2;

        // Right-edge button layout: star (bookmark) + home.
        let home_x = self.window_x + self.window_w as i32 - bw as i32;
        let bookmark_x = home_x - bw as i32;

        // Chrome background.
        if themed {
            backend.fill_rounded_rect(
                self.window_x,
                self.window_y,
                self.window_w,
                h,
                r,
                self.config.chrome_bg,
            )?;
        } else {
            backend.fill_rect(
                self.window_x,
                self.window_y,
                self.window_w,
                h,
                self.config.chrome_bg,
            )?;
        }

        // Helper: paint a chrome button with a centered text label.
        let paint_button = |backend: &mut dyn SdiBackend,
                            x: i32,
                            label: &str,
                            enabled: bool,
                            highlight: Option<Color>|
         -> Result<()> {
            let fill = if let Some(hi) = highlight {
                hi
            } else if enabled {
                self.config.chrome_button_bg
            } else {
                self.config.chrome_bg
            };
            if themed {
                backend.fill_rounded_rect(x, self.window_y + 2, bw, h - 4, r, fill)?;
            } else {
                backend.fill_rect(x, self.window_y, bw, h, fill)?;
            }
            let label_w = bitmap_measure_text(label, label_fs) as i32;
            let tx = x + (bw as i32 - label_w) / 2;
            let text_color = if enabled {
                self.config.chrome_text
            } else {
                // Dim disabled labels so their grey-on-grey doesn't
                // look like a rendering bug.
                Color::rgba(
                    self.config.chrome_text.r,
                    self.config.chrome_text.g,
                    self.config.chrome_text.b,
                    110,
                )
            };
            backend.draw_text(label, tx, label_y, label_fs, text_color)?;
            Ok(())
        };

        // Back / Forward buttons.
        paint_button(backend, self.window_x, "<", self.nav.can_go_back(), None)?;
        paint_button(
            backend,
            self.window_x + bw as i32,
            ">",
            self.nav.can_go_forward(),
            None,
        )?;

        // URL bar, up to the bookmark and home buttons.
        let url_x = self.window_x + (bw * 2) as i32;
        let url_w = self.window_w.saturating_sub(bw * 4);

        if themed {
            let (y, h) = (self.window_y + 2, h - 4);
            backend.fill_rounded_rect(url_x, y, url_w, h, r, self.config.url_bar_bg)?;
            let edge = if self.focus == Focus::UrlBar {
                SELECTION_BG
            } else {
                Color::rgba(255, 255, 255, 30)
            };
            backend.stroke_rounded_rect(url_x, y, url_w, h, r, 1, edge)?;
        } else {
            let (y, h) = (self.window_y + 2, h - 4);
            backend.fill_rect(url_x, y, url_w, h, self.config.url_bar_bg)?;
        }

        // The edited text, or the address of the page shown or coming.
        let text_x = url_x + 4;
        let text_w = self.url_text_width();
        let text_color = self.config.url_bar_text;
        if self.focus == Focus::UrlBar {
            let area = (text_x, label_y, text_w);
            paint_edit(backend, &self.url_edit, area, label_fs, text_color)?;
        } else {
            let url = self
                .loading_url()
                .or(self.nav.current_url())
                .unwrap_or("about:blank");
            let shown = truncate_to_pixels(url, label_fs, text_w);
            backend.draw_text(shown, text_x, label_y, label_fs, text_color)?;
        }

        // The mark that bookmarks the page, at the end of the bar.
        if url_w as i32 > crate::STAR_WIDTH * 3 {
            let marked = self.nav.is_bookmarked();
            let center = (
                (url_x + url_w as i32 - crate::STAR_WIDTH / 2) as f32,
                (self.window_y + h as i32 / 2) as f32,
                (h as f32 / 2.0 - 2.0).clamp(3.0, 7.0),
            );
            paint_star(backend, center, marked, text_color)?;
        }

        // Bookmarks button. (Labelled "B" as the bitmap font reliably
        // covers only ASCII.)
        paint_button(backend, bookmark_x, "B", true, None)?;

        // Home button.
        paint_button(backend, home_x, "H", true, None)?;

        Ok(())
    }

    /// Paint the status bar at the bottom.
    pub fn paint_status_bar(&self, backend: &mut dyn SdiBackend) -> Result<()> {
        let sh = self.config.status_bar_height;
        let sy = self.window_y + self.window_h as i32 - sh as i32;

        backend.fill_rect(
            self.window_x,
            sy,
            self.window_w,
            sh,
            self.config.status_bar_bg,
        )?;

        // The bar of a small screen has room for the font's own 8 px.
        let (fs, text_y) = if sh >= 14 { (10, sy + 2) } else { (8, sy + 1) };

        if let Some(find) = &self.find {
            return self.paint_find_bar(backend, find, text_y, fs);
        }

        // Status text: a message, where the link under the pointer goes,
        // or what is going on.
        let loading;
        let status = if let Some(Notice { node: None, text }) = &self.notice {
            text.as_str()
        } else if let Some(url) = self.loading_url() {
            loading = format!("Loading {url} (Esc to stop)");
            &loading
        } else if let Some(href) = &self.hovered_href {
            href
        } else {
            match self.state {
                LoadingState::Idle if self.reader_mode => "Reader mode",
                LoadingState::Idle => "Ready",
                LoadingState::Loading => "Loading...",
                LoadingState::Error => "Error",
            }
        };
        let status = status.lines().next().unwrap_or("");
        let room = (self.window_w as i32 - 100).max(40);
        backend.draw_text(
            truncate_to_pixels(status, fs, room),
            self.window_x + 4,
            text_y,
            fs,
            self.config.status_bar_text,
        )?;

        // Error count indicator (left of scroll).
        let mut right_edge = self.window_x + self.window_w as i32 - 4;
        let error_count = self.page_errors.len();
        if error_count > 0 {
            let err_text = format!(
                "{} error{}",
                error_count,
                if error_count == 1 { "" } else { "s" }
            );
            let err_w = oasis_types::backend::bitmap_measure_text(&err_text, fs) as i32;
            let err_color = Color::rgb(220, 50, 50);
            right_edge -= err_w + 8;
            backend.draw_text(&err_text, right_edge, text_y, fs, err_color)?;
            right_edge -= 8;
        }

        // Scroll indicator on the right, and the zoom if there is one.
        let frac = self.scroll.scroll_fraction();
        let pct = (frac * 100.0) as u32;
        let zoom = (self.config.zoom_level * 100.0).round() as u32;
        let scroll_text = match zoom {
            100 => format!("{pct}%"),
            _ => format!("{zoom}% zoom  {pct}%"),
        };
        let text_w = oasis_types::backend::bitmap_measure_text(&scroll_text, fs) as i32;
        backend.draw_text(
            &scroll_text,
            right_edge - text_w,
            text_y,
            fs,
            self.config.status_bar_text,
        )?;

        Ok(())
    }

    /// The find bar, in place of the status bar.
    fn paint_find_bar(
        &self,
        backend: &mut dyn SdiBackend,
        find: &FindBar,
        y: i32,
        fs: u16,
    ) -> Result<()> {
        let color = self.config.status_bar_text;
        let x = self.window_x + 4;
        backend.draw_text("Find:", x, y, fs, color)?;
        let text_x = x + 38;
        let count = match find.matches.len() {
            _ if find.edit.text().is_empty() => String::new(),
            0 => "Not found".to_string(),
            n => format!("{} of {n}", find.current + 1),
        };
        let count_w = oasis_types::backend::bitmap_measure_text(&count, fs) as i32;
        let right = self.window_x + self.window_w as i32 - 4;
        backend.draw_text(&count, right - count_w, y, fs, color)?;
        let width = right - count_w - 8 - text_x;
        if self.focus == Focus::Find {
            return paint_edit(backend, &find.edit, (text_x, y, width), fs, color);
        }
        let shown = truncate_to_pixels(find.edit.text(), fs, width);
        backend.draw_text(shown, text_x, y, fs, color)
    }

    /// Mark what was found on the page.
    fn paint_matches(&self, backend: &mut dyn SdiBackend, content_y: i32) -> Result<()> {
        let Some(find) = &self.find else {
            return Ok(());
        };
        let dx = self.window_x - self.scroll.scroll_x;
        let dy = content_y - self.scroll.scroll_y;
        let bottom = content_y + self.config.content_height(self.window_h) as i32;
        for (i, rects) in find.matches.iter().enumerate() {
            let color = if i == find.current {
                Color::rgba(255, 140, 0, 130)
            } else {
                Color::rgba(255, 230, 0, 90)
            };
            for r in rects {
                let (x, y, w, h) = (r.x as i32 + dx, r.y as i32 + dy, r.width, r.height);
                if y < bottom && y + h as i32 > content_y {
                    backend.fill_rect(x, y, w.ceil() as u32, h as u32, color)?;
                }
            }
        }
        Ok(())
    }

    /// The open list of a `<select>`.
    fn paint_popup(&self, backend: &mut dyn SdiBackend) -> Result<()> {
        let (Some(popup), Some(doc)) = (&self.popup, &self.document) else {
            return Ok(());
        };
        let Some((x, y, w, h)) = self.popup_rect() else {
            return Ok(());
        };
        backend.fill_rect(x, y, w as u32, h as u32, Color::WHITE)?;
        backend.stroke_rect(x, y, w as u32, h as u32, 1, Color::rgb(118, 118, 118))?;
        let options = controls::options(doc, popup.select);
        let selected = controls::selected(doc, popup.select, &options);
        let rows = (h / POPUP_ROW) as usize;
        for (i, &option) in popup
            .options
            .iter()
            .enumerate()
            .skip(popup.first)
            .take(rows)
        {
            let row_y = y + 1 + (i - popup.first) as i32 * POPUP_ROW;
            let current = i == popup.current;
            if current {
                backend.fill_rect(x + 1, row_y, w as u32 - 2, POPUP_ROW as u32, SELECTION_BG)?;
            }
            let color = match (controls::is_option_disabled(doc, option), current) {
                (true, _) => Color::rgb(150, 150, 150),
                (false, true) => Color::WHITE,
                (false, false) => Color::BLACK,
            };
            let on = options.iter().position(|&o| o == option);
            if on.is_some_and(|i| selected.contains(&i)) {
                // A bar marks what is selected.
                backend.fill_rect(x + 3, row_y + 4, 2, POPUP_ROW as u32 - 8, color)?;
            }
            let label = controls::option_label(doc, option);
            let label = truncate_to_pixels(&label, POPUP_FONT, w - 12);
            backend.draw_text(label, x + 8, row_y + 3, POPUP_FONT, color)?;
        }
        Ok(())
    }

    /// A message below a control.
    fn paint_bubble(&self, backend: &mut dyn SdiBackend) -> Result<()> {
        let Some(Notice {
            node: Some(node),
            text,
        }) = &self.notice
        else {
            return Ok(());
        };
        let Some(control) = self.shown_box(*node) else {
            return Ok(());
        };
        let w = oasis_types::backend::bitmap_measure_text(text, 12) as i32 + 12;
        let x = (control.x as i32).min(self.window_x + self.window_w as i32 - w - 2);
        let (x, y) = (
            x.max(self.window_x),
            (control.y + control.height) as i32 + 4,
        );
        backend.fill_rounded_rect(x, y, w as u32, 20, 3, Color::rgb(60, 60, 60))?;
        backend.draw_text(text, x + 6, y + 4, 12, Color::WHITE)
    }

    /// Find the border-box rectangle of a layout box associated with a DOM node.
    pub(crate) fn find_node_rect(layout_box: &LayoutBox, node_id: NodeId) -> Option<Rect> {
        if layout_box.node == Some(node_id) {
            return Some(layout_box.dimensions.border_box());
        }
        for child in &layout_box.children {
            if let Some(rect) = Self::find_node_rect(child, node_id) {
                return Some(rect);
            }
        }
        None
    }
}

/// Whether a CSS property only affects visual appearance (color, opacity)
/// without changing layout geometry. Properties in this set can be updated
/// by repainting instead of triggering a full layout rebuild.
fn is_visual_only_property(prop: &str) -> bool {
    matches!(
        prop,
        "color"
            | "opacity"
            | "background-color"
            | "background"
            | "border-color"
            | "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "box-shadow"
            | "outline-color"
            | "visibility"
            | "text-decoration-color"
    )
}

/// Apply a single interpolated transition value to a [`ComputedStyle`].
fn apply_transition_value(style: &mut ComputedStyle, property: &str, value: f32) {
    match property {
        "opacity" => style.opacity = value,
        "font-size" => style.font_size = value,
        "line-height" => style.line_height = value,
        "letter-spacing" => style.letter_spacing = value,
        "word-spacing" => style.word_spacing = value,
        "margin-top" => style.margin_top = value,
        "margin-right" => style.margin_right = value,
        "margin-bottom" => style.margin_bottom = value,
        "margin-left" => style.margin_left = value,
        "padding-top" => style.padding_top = value,
        "padding-right" => style.padding_right = value,
        "padding-bottom" => style.padding_bottom = value,
        "padding-left" => style.padding_left = value,
        "border-top-width" => style.border_top_width = value,
        "border-right-width" => style.border_right_width = value,
        "border-bottom-width" => style.border_bottom_width = value,
        "border-left-width" => style.border_left_width = value,
        "border-radius" => style.border_radius = crate::css::values::BorderRadius::uniform(value),
        "border-spacing" => style.border_spacing = value,
        "outline-width" => style.outline_width = value,
        "outline-offset" => style.outline_offset = value,
        "text-indent" => style.text_indent = value,
        "gap" => style.gap = value,
        "column-gap" => style.column_gap = value,
        "row-gap" => style.row_gap = value,
        "flex-grow" => style.flex_grow = value,
        "flex-shrink" => style.flex_shrink = value,
        _ => {},
    }
}
