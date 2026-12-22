//! Network status app.
//!
//! Shows the state of the shell's network services (remote-terminal
//! listener, FTP server, outbound remote connection, MCP control server)
//! as the host publishes it at [`NET_STATE_PATH`]. The app re-reads the
//! file from [`App::tick`] (throttled like the System Monitor) and only
//! reports a change when its bytes differ. Services are started and
//! stopped with the `listen`, `ftp`, `remote` and `mcp-server` commands.

use oasis_app_core::{App, AppAction};
use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::input::Button;
use oasis_types::ipc::{NET_STATE_PATH, NetState};
use oasis_vfs::Vfs;

use crate::POLL_INTERVAL_MS;
use crate::card::{Row, Table};

/// Network status app.
#[derive(Debug)]
pub struct NetworkApp {
    path: String,
    table: Table,
    lines: Vec<String>,
    /// Wall time accumulated since the state file was last read.
    since_poll_ms: u32,
    /// Raw bytes of the last state file read (`None`: not published).
    last_raw: Option<Vec<u8>>,
}

impl NetworkApp {
    /// Create the app, showing the state currently published in `vfs`.
    pub fn new(path: &str, vfs: &dyn Vfs) -> Self {
        let mut app = Self {
            path: path.to_string(),
            table: Table::default(),
            lines: Vec::new(),
            since_poll_ms: 0,
            last_raw: None,
        };
        app.last_raw = read_state(vfs);
        app.rebuild_rows();
        app
    }

    /// The state currently displayed (`None` when the host publishes none).
    pub fn state(&self) -> Option<NetState> {
        self.last_raw
            .as_deref()
            .map(|raw| NetState::parse(&String::from_utf8_lossy(raw)))
    }

    /// Re-read [`NET_STATE_PATH`] now. Returns `true` when it changed.
    pub fn reload(&mut self, vfs: &dyn Vfs) -> bool {
        let raw = read_state(vfs);
        if raw == self.last_raw {
            return false;
        }
        self.last_raw = raw;
        self.rebuild_rows();
        true
    }

    fn rebuild_rows(&mut self) {
        let service = |label: &str, running: bool, port: Option<u16>| Row {
            dot: Some(running),
            cells: vec![
                label.to_string(),
                match port {
                    Some(port) => tr!("network.running_port", port = port),
                    None if running => tr!("network.running").to_string(),
                    None => tr!("network.not_running").to_string(),
                },
            ],
        };
        let (rows, footer) = match self.state() {
            Some(st) => {
                let remote = if st.remote_connected {
                    tr!("network.connected")
                } else {
                    tr!("network.not_connected")
                };
                let (listener, ftp) = (st.listener_port, st.ftp_port);
                let rows = vec![
                    service(tr!("network.listener"), listener.is_some(), listener),
                    service(tr!("network.ftp"), ftp.is_some(), ftp),
                    Row {
                        dot: Some(st.remote_connected),
                        cells: vec![tr!("network.remote").to_string(), remote.to_string()],
                    },
                    service(tr!("network.mcp"), st.mcp_running, None),
                ];
                (rows, tr!("network.hint"))
            },
            None => {
                let cells = vec![tr!("network.no_state").to_string()];
                (vec![Row { dot: None, cells }], "")
            },
        };
        self.table.rows = rows;
        self.table.footer = footer.to_string();
        self.table.scroll_by(0);
        self.lines = self.table.text_lines();
    }
}

fn read_state(vfs: &dyn Vfs) -> Option<Vec<u8>> {
    if vfs.exists(NET_STATE_PATH) {
        vfs.read(NET_STATE_PATH).ok()
    } else {
        None
    }
}

impl App for NetworkApp {
    fn title(&self) -> &str {
        "Network"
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

    fn tick(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        self.since_poll_ms = self.since_poll_ms.saturating_add(dt_ms);
        if self.since_poll_ms < POLL_INTERVAL_MS {
            return false;
        }
        self.since_poll_ms = 0;
        self.reload(vfs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_app_core::AsAny;
    use oasis_vfs::MemoryVfs;

    fn vfs_with(st: &NetState) -> MemoryVfs {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/system/state").unwrap();
        vfs.write(NET_STATE_PATH, st.to_text().as_bytes()).unwrap();
        vfs
    }

    #[test]
    fn title_and_path() {
        let app = NetworkApp::new("/apps/network", &MemoryVfs::new());
        assert_eq!(app.title(), "Network");
        assert_eq!(app.path(), "/apps/network");
    }

    #[test]
    fn unpublished_state_says_so() {
        let app = NetworkApp::new("/apps/network", &MemoryVfs::new());
        assert!(app.state().is_none());
        assert!(app.lines().iter().any(|l| l.contains("publishes no")));
    }

    #[test]
    fn running_services_render_their_ports() {
        let vfs = vfs_with(&NetState {
            listener_port: Some(9293),
            ftp_port: Some(2121),
            remote_connected: true,
            mcp_running: false,
        });
        let app = NetworkApp::new("/apps/network", &vfs);
        let text = app.lines().join("\n");
        assert!(
            text.contains("Remote terminal  Running (port 9293)"),
            "{text}"
        );
        assert!(
            text.contains("File transfer  Running (port 2121)"),
            "{text}"
        );
        assert!(text.contains("Remote session  Connected"), "{text}");
        assert!(text.contains("MCP server  Not running"), "{text}");
    }

    #[test]
    fn tick_picks_up_state_changes() {
        let mut vfs = vfs_with(&NetState::default());
        let mut app = NetworkApp::new("/apps/network", &vfs);
        assert!(!app.tick(POLL_INTERVAL_MS, &vfs), "unchanged state");
        let st = NetState {
            listener_port: Some(9000),
            ..NetState::default()
        };
        vfs.write(NET_STATE_PATH, st.to_text().as_bytes()).unwrap();
        assert!(!app.tick(1, &vfs), "throttled");
        assert!(app.tick(POLL_INTERVAL_MS, &vfs));
        assert_eq!(app.state(), Some(st));
    }

    #[test]
    fn cancel_exits() {
        let vfs = MemoryVfs::new();
        let mut app = NetworkApp::new("/apps/network", &vfs);
        assert_eq!(app.handle_input(&Button::Cancel, &vfs), AppAction::Exit);
    }

    #[test]
    fn downcast_works() {
        let app = NetworkApp::new("/apps/network", &MemoryVfs::new());
        assert!(app.as_any().downcast_ref::<NetworkApp>().is_some());
    }
}
