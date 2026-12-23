//! The browser's clipboard: text it pastes reaches the shell through a
//! `paste` event, text copied in the shell goes out through
//! `navigator.clipboard`, which the browser may refuse (an `http:` page, a
//! denied permission).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use oasis_core::clipboard::ClipboardSync;
use oasis_core::vfs::MemoryVfs;
use wasm_bindgen::{JsCast, JsValue};

/// Text of the last `paste` event, until the next frame takes it.
pub(crate) type Pasted = Rc<RefCell<Option<String>>>;

#[derive(Default)]
pub(crate) struct WebClipboard {
    sync: ClipboardSync,
    /// The browser refused the shell's last copy, so what it pastes is
    /// older than that copy.
    refused: Rc<Cell<bool>>,
}

impl WebClipboard {
    /// The page has the focus again; something newer may have been copied
    /// elsewhere.
    pub fn focus_gained(&self) {
        self.refused.set(false);
    }

    /// Put pasted text on the shell's clipboard.
    pub fn paste(&mut self, text: &str, vfs: &mut MemoryVfs) {
        if !self.refused.get() {
            self.sync.accept(text, vfs);
        }
    }

    /// Hand what the shell copied to the browser. `thorough` as in
    /// [`ClipboardSync::push`].
    pub fn push(&mut self, vfs: &MemoryVfs, thorough: bool) {
        let Some(text) = self.sync.take_copied(vfs, thorough) else {
            return;
        };
        self.refused.set(true);
        let Some(clipboard) = system_clipboard() else {
            return;
        };
        let refused = Rc::clone(&self.refused);
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(clipboard.write_text(&text)).await {
                Ok(_) => refused.set(false),
                Err(e) => log::info!("the browser refused the copy: {e:?}"),
            }
        });
    }
}

/// `navigator.clipboard`, which only secure pages have.
fn system_clipboard() -> Option<web_sys::Clipboard> {
    let navigator = web_sys::window()?.navigator();
    js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard"))
        .ok()?
        .dyn_into()
        .ok()
}
