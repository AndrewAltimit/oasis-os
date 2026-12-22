//! Package Manager app.
//!
//! Read-only listing of what this build ships: the OASIS_OS core and the
//! host's rendering backend, both at the workspace version. There is no
//! package source or install path yet; the screen says so instead of
//! listing made-up packages.

use oasis_app_core::{App, AppAction};
use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::input::Button;
use oasis_vfs::Vfs;

use crate::card::{Row, Table};

/// Package Manager app.
#[derive(Debug)]
pub struct PackageManagerApp {
    path: String,
    table: Table,
    lines: Vec<String>,
}

impl PackageManagerApp {
    /// Create the app for a host rendering through `backend` (e.g.
    /// `"SDL3"`, `"WASM Canvas 2D"`).
    pub fn new(path: &str, backend: &str) -> Self {
        let version = env!("CARGO_PKG_VERSION");
        let row = |name: &str, kind: &str| Row {
            dot: None,
            cells: vec![name.to_string(), version.to_string(), kind.to_string()],
        };
        let mut table = Table::default();
        table.header = ["packages.name", "packages.version", "packages.kind"]
            .map(|key| tr!(key).to_string())
            .to_vec();
        table.rows = vec![
            row("oasis-core", tr!("packages.system")),
            row(backend, tr!("packages.backend")),
        ];
        table.footer = tr!("packages.no_sources").to_string();
        Self {
            path: path.to_string(),
            lines: table.text_lines(),
            table,
        }
    }
}

impl App for PackageManagerApp {
    fn title(&self) -> &str {
        "Package Manager"
    }

    fn path(&self) -> &str {
        &self.path
    }

    fn lines(&self) -> &[String] {
        &self.lines
    }

    fn layout(&mut self, _cw: u32, ch: u32, at: &ActiveTheme) {
        self.table.layout(ch, at);
    }

    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        self.table.draw((cx, cy, cw, ch), backend, at)
    }

    fn handle_input(&mut self, button: &Button, _vfs: &dyn Vfs) -> AppAction {
        match button {
            Button::Up => self.table.scroll_by(-1),
            Button::Down => self.table.scroll_by(1),
            Button::Cancel => return AppAction::Exit,
            _ => {},
        }
        AppAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_app_core::AsAny;
    use oasis_vfs::MemoryVfs;

    #[test]
    fn title_and_path() {
        let app = PackageManagerApp::new("/apps/pkgmgr", "SDL3");
        assert_eq!(app.title(), "Package Manager");
        assert_eq!(app.path(), "/apps/pkgmgr");
    }

    #[test]
    fn lists_core_and_the_host_backend() {
        let app = PackageManagerApp::new("/apps/pkgmgr", "WASM");
        assert!(app.lines().iter().any(|l| l.contains("oasis-core")));
        assert!(app.lines().iter().any(|l| l.starts_with("WASM ")));
    }

    #[test]
    fn cancel_exits() {
        let vfs = MemoryVfs::new();
        let mut app = PackageManagerApp::new("/apps/pkgmgr", "SDL3");
        assert_eq!(app.handle_input(&Button::Cancel, &vfs), AppAction::Exit);
    }

    #[test]
    fn downcast_works() {
        let app = PackageManagerApp::new("/apps/pkgmgr", "SDL3");
        assert!(app.as_any().downcast_ref::<PackageManagerApp>().is_some());
    }
}
