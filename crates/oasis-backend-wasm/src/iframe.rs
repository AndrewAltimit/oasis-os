//! Iframe overlay for rendering real web pages via a native `<iframe>`.
//!
//! When the OASIS browser navigates to an HTTP/HTTPS URL, this module
//! overlays a real browser iframe on top of the canvas at the exact
//! position of the browser window's content area. VFS pages continue
//! using the custom renderer.

use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use web_sys::{HtmlCanvasElement, HtmlIFrameElement};

/// Manages a single `<iframe>` element overlaid on the OASIS canvas.
pub struct IframeOverlay {
    iframe: HtmlIFrameElement,
    canvas: HtmlCanvasElement,
    /// Screen size in virtual pixels (the canvas buffer may be denser).
    screen: (u32, u32),
    current_src: Option<String>,
    visible: bool,
}

impl IframeOverlay {
    /// Create a hidden iframe and append it to the canvas's parent container.
    /// `screen` is the canvas's size in virtual pixels.
    pub fn new(canvas: &HtmlCanvasElement, screen: (u32, u32)) -> Result<Self, JsValue> {
        let document = web_sys::window()
            .ok_or_else(|| JsValue::from_str("no window"))?
            .document()
            .ok_or_else(|| JsValue::from_str("no document"))?;

        let iframe = document
            .create_element("iframe")
            .map_err(|e| JsValue::from_str(&format!("create iframe: {e:?}")))?
            .dyn_into::<HtmlIFrameElement>()
            .map_err(|_| JsValue::from_str("element is not an iframe"))?;

        // Security: restrict what the iframe can do.
        iframe.set_attribute(
            "sandbox",
            "allow-scripts allow-same-origin allow-forms allow-popups",
        )?;

        // Accessibility: mark as presentation content.
        iframe.set_attribute("title", "Web page content")?;

        // Initial CSS: hidden, absolutely positioned over the canvas.
        let style = iframe.style();
        style.set_property("position", "absolute")?;
        style.set_property("display", "none")?;
        style.set_property("border", "none")?;
        style.set_property("z-index", "10")?;

        // Append to the canvas's parent so absolute positioning works
        // relative to the #container.
        if let Some(parent) = canvas.parent_element() {
            parent.append_child(&iframe)?;
        } else {
            document
                .body()
                .ok_or_else(|| JsValue::from_str("no body"))?
                .append_child(&iframe)?;
        }

        Ok(Self {
            iframe,
            canvas: canvas.clone(),
            screen,
            current_src: None,
            visible: false,
        })
    }

    /// Show the iframe at the given virtual-pixel content area, loading `url`.
    ///
    /// `(cx, cy, cw, ch)` are in virtual pixels (the browser
    /// widget's content area, below the URL bar and above the status bar).
    pub fn show(&mut self, url: &str, cx: i32, cy: i32, cw: u32, ch: u32) {
        // Only update src if the URL actually changed.
        let needs_navigate = self.current_src.as_ref().is_none_or(|s| s != url);

        if needs_navigate {
            self.iframe.set_src(url);
            self.current_src = Some(url.to_string());
        }

        self.apply_position(cx, cy, cw, ch);

        if !self.visible {
            let _ = self.iframe.style().set_property("display", "block");
            self.visible = true;
        }
    }

    /// Give the keyboard back to the shell when the page in the iframe had
    /// it: a hidden iframe would swallow every key.
    fn return_focus(&self) {
        let active = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element());
        let iframe: &web_sys::Element = self.iframe.as_ref();
        if active.as_ref() == Some(iframe) {
            let _ = self.canvas.focus();
        }
    }

    /// Hide the iframe and stop loading.
    pub fn hide(&mut self) {
        if self.visible {
            self.return_focus();
            let _ = self.iframe.style().set_property("display", "none");
            self.iframe.set_src("about:blank");
            self.current_src = None;
            self.visible = false;
        }
    }

    /// Hide the iframe visually but keep its document alive — playback,
    /// scroll position, and form state are all preserved. Use this when
    /// the host window is temporarily off-screen (e.g. minimized) so the
    /// next [`Self::show`] resumes instead of restarting.
    pub fn soft_hide(&mut self) {
        if self.visible {
            self.return_focus();
            let _ = self.iframe.style().set_property("display", "none");
            self.visible = false;
        }
    }

    /// Update the iframe's CSS position to track window drag/resize.
    pub fn update_position(&self, cx: i32, cy: i32, cw: u32, ch: u32) {
        if self.visible {
            self.apply_position(cx, cy, cw, ch);
        }
    }

    /// Navigate the iframe to a new URL without changing its position or size.
    ///
    /// Only updates `src` if the URL differs from the current one.
    /// The iframe must already be visible (otherwise use `show()`).
    pub fn navigate(&mut self, url: &str) {
        let needs_navigate = self.current_src.as_ref().is_none_or(|s| s != url);
        if needs_navigate {
            self.iframe.set_src(url);
            self.current_src = Some(url.to_string());
        }
    }

    /// Enable YouTube-specific sandbox permissions.
    ///
    /// Adds `allow-presentation` (for fullscreen player) and
    /// `allow-autoplay` (for autoplay parameter) alongside the base
    /// permissions. Safe to call before or after `show()`.
    pub fn set_youtube_mode(&self) {
        let _ = self.iframe.set_attribute(
            "sandbox",
            "allow-scripts allow-same-origin allow-forms allow-popups \
             allow-presentation allow-popups-to-escape-sandbox",
        );
        let _ = self
            .iframe
            .set_attribute("allow", "autoplay; encrypted-media");
    }

    /// Whether the iframe is currently visible.
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Map virtual-pixel coordinates to CSS viewport coordinates and apply.
    ///
    /// The canvas uses `object-fit: contain`, so the rendered content is
    /// letterboxed inside the element. We must compute the actual content
    /// rect (excluding black bars) before mapping coordinates.
    fn apply_position(&self, cx: i32, cy: i32, cw: u32, ch: u32) {
        let rect = self.canvas.get_bounding_client_rect();
        let elem_w = rect.width();
        let elem_h = rect.height();
        let canvas_w = f64::from(self.screen.0);
        let canvas_h = f64::from(self.screen.1);

        // Compute the rendered content rect inside the element, accounting
        // for object-fit: contain letterboxing.
        let scale = (elem_w / canvas_w).min(elem_h / canvas_h);
        let rendered_w = canvas_w * scale;
        let rendered_h = canvas_h * scale;
        let offset_x = (elem_w - rendered_w) / 2.0;
        let offset_y = (elem_h - rendered_h) / 2.0;

        // The iframe uses `position: absolute`, which positions relative to
        // the nearest positioned ancestor (the #container). Subtract the
        // parent's viewport offset so coordinates are parent-relative.
        let (parent_left, parent_top) = self
            .canvas
            .parent_element()
            .map(|p| {
                let pr = p.get_bounding_client_rect();
                (pr.left(), pr.top())
            })
            .unwrap_or((0.0, 0.0));

        let left = rect.left() - parent_left + offset_x + cx as f64 * scale;
        let top = rect.top() - parent_top + offset_y + cy as f64 * scale;
        let width = cw as f64 * scale;
        let height = ch as f64 * scale;

        let style = self.iframe.style();
        let _ = style.set_property("left", &format!("{left:.1}px"));
        let _ = style.set_property("top", &format!("{top:.1}px"));
        let _ = style.set_property("width", &format!("{width:.1}px"));
        let _ = style.set_property("height", &format!("{height:.1}px"));
    }
}
