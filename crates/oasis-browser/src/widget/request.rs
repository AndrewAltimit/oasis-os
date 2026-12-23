//! What the `browse` and `open Browser` commands ask of the browser.

use oasis_types::ipc::BrowserRequest;
use oasis_vfs::Vfs;

use crate::BrowserWidget;

/// The URL of an address given as a VFS path; anything else is one already.
pub fn file_url(address: &str) -> String {
    if address.starts_with('/') {
        format!("vfs:/{address}")
    } else {
        address.to_string()
    }
}

impl BrowserWidget {
    /// Carry out one `browse` request.
    pub fn apply_request(&mut self, request: &BrowserRequest, vfs: &dyn Vfs) {
        match request {
            BrowserRequest::Open(url) => self.navigate_vfs(&file_url(url), vfs),
            BrowserRequest::Sandbox(url) => {
                self.config.features.sandbox_only = true;
                self.navigate_vfs(&file_url(url), vfs);
            },
            BrowserRequest::Back => self.go_back(vfs),
            BrowserRequest::Forward => self.go_forward(vfs),
            BrowserRequest::Reload => self.reload(vfs),
            BrowserRequest::Home => self.go_home(vfs),
            BrowserRequest::Reader => self.toggle_reader_mode(),
            BrowserRequest::Bookmarks => self.navigate_vfs("vfs://bookmarks", vfs),
            BrowserRequest::History => self.navigate_vfs("vfs://history", vfs),
        }
    }
}
