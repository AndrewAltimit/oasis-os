//! Boot-time autorun script support (feature `autorun-script`).
//!
//! Reads `ms0:/PSP/GAME/OASISOS/AUTORUN.txt` at boot. If present, parses one
//! command per line and dispatches one command per frame from the main loop.
//! Output (the log, screenshot request sentinels, the done marker) is
//! written back to the memstick where a host test harness can pick it up.
//!
//! # Grammar
//!
//! Lines starting with `#` are comments. Blank lines are skipped. Each
//! non-empty line is `<verb> [arg1 [arg2 ...]]`:
//!
//! - `launch <app_id>`        -- click the named dashboard icon (e.g. `settings`,
//!                               `terminal`, `browser`). App ids come from
//!                               `crate::types::APPS`.
//! - `press <button>`         -- queue a 1-frame button press + release.
//!                               Names: `cross|x|confirm`, `circle|o|cancel`,
//!                               `square`, `triangle`, `up|down|left|right`,
//!                               `start`, `select`, `ltrigger|l`, `rtrigger|r`.
//! - `cursor <x> <y>`         -- move the cursor to PSP coords (480x272).
//! - `skin <key>`             -- apply a theme preset (`psix`, `classic`,
//!                               `balatro`, `retro-cga`, `solarized`,
//!                               `highcontrast`, `altimit`).
//! - `browse <url>`           -- open a page in the browser; `ms0:/` paths load
//!                               an HTML file from the Memory Stick.
//! - `wait <frames>`          -- pause N frames before the next command.
//! - `screenshot <ms0:/path>` -- save the displayed frame to `<path>`. In
//!                               PPSSPPHeadless the emulator writes the file
//!                               (see [`capture_in_emulator`]); elsewhere the
//!                               sentinel `<path>.req` asks the host harness
//!                               to capture, and the script pauses until the
//!                               harness deletes it.
//! - `log <message>`          -- append a line to `autorun.log`.
//! - `stats <label>`          -- log the frame costs since the last `stats`:
//!                               frame count, peak display-list bytes, time to
//!                               build a frame, and the free heap.
//! - `exit [code]`            -- write `autorun.done`, then `sceKernelExitGame`.
//!
//! The sentinel file is deleted after parsing so a crashed script doesn't
//! re-run on next boot.

use core::ffi::c_void;

use psp::sys::{IoOpenFlags, SceUid};

use oasis_backend_psp::{Button, InputEvent};

use oasis_backend_psp::cmd_server;

use crate::desktop;
use crate::types::APPS;

const SCRIPT_PATH: &str = "ms0:/PSP/GAME/OASISOS/AUTORUN.txt";
const LOG_PATH: &str = "ms0:/PSP/GAME/OASISOS/autorun.log";
const DONE_MARKER: &str = "ms0:/PSP/GAME/OASISOS/autorun.done";
/// Screenshot/sentinel writes are constrained to this prefix so a crafted
/// AUTORUN.txt cannot create or truncate files outside our own dir.
const SCREENSHOT_PREFIX: &str = "ms0:/PSP/GAME/OASISOS/";
/// Where the harness points PPSSPPHeadless's `--screenshot-save`.
const EMULATOR_SHOT_PATH: &str = "ms0:/PSP/GAME/OASISOS/autorun-shot.png";

/// One parsed autorun command.
#[derive(Debug)]
enum Cmd {
    Launch(String),
    Press(InputEvent),
    Cursor(i32, i32),
    Skin(String),
    Wait(u32),
    Screenshot(String),
    Log(String),
    Browse(String),
    Stats(String),
    Exit(i32),
}

pub struct AutorunRunner {
    cmds: Vec<Cmd>,
    wait_frames: u32,
    /// Pending button release queued by `press` — emitted next frame so the
    /// main loop sees press and release on different ticks (matches the
    /// edge-detection in `input.rs::poll_events_inner`).
    pending_release: Option<InputEvent>,
    /// When set, autorun is blocked until the host harness removes this
    /// sentinel file. Used by `screenshot` outside PPSSPPHeadless, so the
    /// host has time to capture before the next command changes the screen.
    waiting_for_sentinel: Option<String>,
}

impl AutorunRunner {
    /// Look for the sentinel and parse it. Returns `None` if absent or
    /// unreadable. Deletes the sentinel after parsing.
    pub fn load() -> Option<Self> {
        if psp::io::stat(SCRIPT_PATH).is_err() {
            return None;
        }
        let body = match read_file(SCRIPT_PATH) {
            Some(s) => s,
            None => {
                append_log("[autorun] failed to read script");
                // Drop the unreadable script so the next boot doesn't loop on it.
                let _ = psp::io::remove_file(SCRIPT_PATH);
                return None;
            },
        };
        let _ = psp::io::remove_file(SCRIPT_PATH);
        let _ = psp::io::remove_file(LOG_PATH);
        let _ = psp::io::remove_file(DONE_MARKER);

        let cmds = parse_script(&body);
        append_log(&format!("[autorun] loaded {} commands", cmds.len()));
        Some(Self {
            cmds,
            wait_frames: 0,
            pending_release: None,
            waiting_for_sentinel: None,
        })
    }

    pub fn is_done(&self) -> bool {
        self.cmds.is_empty()
            && self.pending_release.is_none()
            && self.waiting_for_sentinel.is_none()
            && self.wait_frames == 0
    }

    /// Run at most one command per frame. Call this from the main loop
    /// before input dispatch so injected events land in the same frame.
    ///
    /// `current_page` is the dashboard page (used by `launch` to skip past
    /// off-screen apps when paged dashboards are added later).
    pub fn tick(&mut self) {
        // Drain a queued release before processing the next command.
        if let Some(ev) = self.pending_release.take() {
            cmd_server::inject_event(ev);
        }
        // Block on a sentinel file (e.g. screenshot capture) until the
        // host harness removes it. Re-checked every frame.
        if let Some(req) = &self.waiting_for_sentinel {
            if psp::io::stat(req).is_err() {
                self.waiting_for_sentinel = None;
            } else {
                return;
            }
        }
        if self.wait_frames > 0 {
            self.wait_frames -= 1;
            return;
        }
        if self.cmds.is_empty() {
            return;
        }
        let cmd = self.cmds.remove(0);
        match cmd {
            Cmd::Launch(app_id) => self.do_launch(&app_id),
            Cmd::Press(press) => {
                cmd_server::inject_event(press.clone());
                self.pending_release = Some(cmd_server::release_for(&press));
            },
            Cmd::Cursor(x, y) => {
                cmd_server::inject_event(InputEvent::CursorMove { x, y });
                append_log(&format!("[autorun] cursor {x} {y}"));
            },
            Cmd::Skin(key) => {
                cmd_server::request_skin_change(&key);
                append_log(&format!("[autorun] skin {key}"));
            },
            Cmd::Browse(url) => {
                cmd_server::request_browse(&url);
                append_log(&format!("[autorun] browse {url}"));
            },
            Cmd::Wait(frames) => {
                self.wait_frames = frames;
                append_log(&format!("[autorun] wait {frames}"));
            },
            Cmd::Screenshot(path) => {
                if capture_in_emulator(&path) {
                    append_log(&format!("[autorun] screenshot {path} (saved)"));
                } else {
                    request_screenshot(&path);
                    // Block until the host harness deletes the sentinel.
                    self.waiting_for_sentinel = Some(format!("{path}.req"));
                    append_log(&format!("[autorun] screenshot {path} (await capture)"));
                }
            },
            Cmd::Log(msg) => append_log(&format!("[autorun] {msg}")),
            Cmd::Stats(label) => {
                let s = oasis_backend_psp::frame_stats::take();
                let (free_kb, max_blk_kb) = oasis_backend_psp::heap_kb();
                append_log(&format!(
                    "[autorun] stats {label}: frames={} list_peak={} busy_avg={}us busy_max={}us \
                     free={free_kb}KB blk={max_blk_kb}KB",
                    s.frames, s.list_peak, s.busy_avg_us, s.busy_max_us
                ));
            },
            Cmd::Exit(code) => {
                append_log(&format!("[autorun] exit {code}"));
                touch_marker(DONE_MARKER, code);
                // SAFETY: terminating the application — no further code runs.
                unsafe { psp::sys::sceKernelExitGame() };
            },
        }
    }

    fn do_launch(&mut self, app_id: &str) {
        let idx = APPS.iter().position(|a| a.id == app_id);
        let Some(idx) = idx else {
            append_log(&format!("[autorun] launch: unknown app '{app_id}'"));
            return;
        };
        let Some((cx, cy)) = desktop::dashboard_icon_center(idx) else {
            append_log(&format!("[autorun] launch: no center for '{app_id}'"));
            return;
        };
        cmd_server::inject_event(InputEvent::CursorMove { x: cx, y: cy });
        cmd_server::inject_event(InputEvent::ButtonPress(Button::Confirm));
        self.pending_release = Some(InputEvent::ButtonRelease(Button::Confirm));
        append_log(&format!("[autorun] launch {app_id} @({cx},{cy})"));
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

fn parse_script(body: &str) -> Vec<Cmd> {
    let mut out = Vec::new();
    for (lineno, raw) in body.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let verb = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        match parse_one(verb, rest) {
            Ok(cmd) => out.push(cmd),
            Err(e) => append_log(&format!("[autorun] parse err line {}: {e}", lineno + 1)),
        }
    }
    out
}

fn parse_one(verb: &str, rest: &str) -> Result<Cmd, String> {
    match verb {
        "launch" => {
            if rest.is_empty() {
                return Err("launch needs an app id".into());
            }
            Ok(Cmd::Launch(rest.to_string()))
        },
        "press" => {
            let ev = cmd_server::parse_button(rest.as_bytes())
                .ok_or_else(|| format!("unknown button '{rest}'"))?;
            Ok(Cmd::Press(ev))
        },
        "cursor" => {
            let mut it = rest.split_whitespace();
            let x: i32 = it
                .next()
                .ok_or("cursor needs x y")?
                .parse()
                .map_err(|_| "bad x")?;
            let y: i32 = it
                .next()
                .ok_or("cursor needs x y")?
                .parse()
                .map_err(|_| "bad y")?;
            Ok(Cmd::Cursor(x, y))
        },
        "skin" => {
            if rest.is_empty() {
                return Err("skin needs a key".into());
            }
            Ok(Cmd::Skin(rest.to_string()))
        },
        "browse" => {
            if rest.is_empty() {
                return Err("browse needs a URL".into());
            }
            Ok(Cmd::Browse(rest.to_string()))
        },
        "wait" => {
            let n: u32 = rest.parse().map_err(|_| "wait needs frames")?;
            Ok(Cmd::Wait(n))
        },
        "screenshot" => {
            if rest.is_empty() {
                return Err("screenshot needs a path".into());
            }
            // `..` would climb out of the prefix directory.
            if !rest.starts_with(SCREENSHOT_PREFIX) || rest.contains("..") {
                return Err(format!(
                    "screenshot path must be under '{SCREENSHOT_PREFIX}' (no '..')"
                ));
            }
            Ok(Cmd::Screenshot(rest.to_string()))
        },
        "log" => Ok(Cmd::Log(rest.to_string())),
        "stats" => Ok(Cmd::Stats(rest.to_string())),
        "exit" => {
            let code = if rest.is_empty() {
                0
            } else {
                rest.parse().map_err(|_| "exit needs an int code")?
            };
            Ok(Cmd::Exit(code))
        },
        other => Err(format!("unknown verb '{other}'")),
    }
}

// ---------------------------------------------------------------------------
// I/O helpers
// ---------------------------------------------------------------------------

fn read_file(path: &str) -> Option<String> {
    let mut path_z = path.as_bytes().to_vec();
    path_z.push(0);
    // SAFETY: null-terminated UTF-8 path; sceIo* are scalar FFI.
    unsafe {
        let fd = psp::sys::sceIoOpen(path_z.as_ptr(), IoOpenFlags::RD_ONLY, 0);
        if fd < SceUid(0) {
            return None;
        }
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = psp::sys::sceIoRead(fd, buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        psp::sys::sceIoClose(fd);
        String::from_utf8(out).ok()
    }
}

fn append_log(msg: &str) {
    let mut path_z = LOG_PATH.as_bytes().to_vec();
    path_z.push(0);
    // SAFETY: null-terminated path, valid byte buffer.
    unsafe {
        let fd = psp::sys::sceIoOpen(
            path_z.as_ptr(),
            IoOpenFlags::APPEND | IoOpenFlags::CREAT | IoOpenFlags::WR_ONLY,
            0o777,
        );
        if fd >= SceUid(0) {
            psp::sys::sceIoWrite(fd, msg.as_ptr() as *const c_void, msg.len());
            psp::sys::sceIoWrite(fd, b"\n".as_ptr() as *const c_void, 1);
            psp::sys::sceIoClose(fd);
        }
    }
}

fn touch_marker(path: &str, code: i32) {
    let mut path_z = path.as_bytes().to_vec();
    path_z.push(0);
    let body = format!("{code}\n");
    // SAFETY: null-terminated path, body is valid UTF-8.
    unsafe {
        let fd = psp::sys::sceIoOpen(
            path_z.as_ptr(),
            IoOpenFlags::CREAT | IoOpenFlags::WR_ONLY | IoOpenFlags::TRUNC,
            0o777,
        );
        if fd >= SceUid(0) {
            psp::sys::sceIoWrite(fd, body.as_ptr() as *const c_void, body.len());
            psp::sys::sceIoClose(fd);
        }
    }
}

/// Have PPSSPPHeadless save the displayed frame to `path`. Returns `false`
/// when nothing was saved (real hardware, PPSSPP's GUI, or a run without
/// `--screenshot-save` pointing at [`EMULATOR_SHOT_PATH`]).
///
/// The emulator writes the file before the devctl returns, so the frame is
/// exactly the one on screen when the script reached this command.
fn capture_in_emulator(path: &str) -> bool {
    /// PPSSPP's `EMULATOR_DEVCTL__EMIT_SCREENSHOT` (Core/HLE/sceIo.cpp).
    const EMIT_SCREENSHOT: u32 = 0x20;
    // A leftover file must not pass for a new capture.
    let _ = psp::io::remove_file(EMULATOR_SHOT_PATH);
    // SAFETY: NUL-terminated device name; the command takes no buffers. A real
    // PSP has no such device and returns an error.
    unsafe {
        psp::sys::sceIoDevctl(
            c"kemulator:".as_ptr().cast(),
            EMIT_SCREENSHOT,
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            0,
        );
    }
    let _ = psp::io::remove_file(path);
    psp::io::rename(EMULATOR_SHOT_PATH, path).is_ok()
}

/// Ask the host to take the screenshot for the given ms0: path: drop a 0-byte
/// sentinel `<path>.req`, which the host deletes once it has captured the
/// screen (e.g. over the TCP `screencap` command on real hardware), releasing
/// the script.
fn request_screenshot(path: &str) {
    // Belt-and-braces: parse_one already rejects paths outside our
    // dir, but reject again here so any future internal caller can't
    // bypass the prefix check and write to arbitrary ms0: paths.
    if !path.starts_with(SCREENSHOT_PREFIX) || path.contains("..") {
        append_log(&format!(
            "[autorun] screenshot rejected (path outside {SCREENSHOT_PREFIX}): {path}"
        ));
        return;
    }
    let req_path = format!("{path}.req");
    let mut path_z = req_path.as_bytes().to_vec();
    path_z.push(0);
    // SAFETY: null-terminated path; touching a 0-byte sentinel.
    unsafe {
        let fd = psp::sys::sceIoOpen(
            path_z.as_ptr(),
            IoOpenFlags::CREAT | IoOpenFlags::WR_ONLY | IoOpenFlags::TRUNC,
            0o777,
        );
        if fd >= SceUid(0) {
            psp::sys::sceIoClose(fd);
        }
    }
}
