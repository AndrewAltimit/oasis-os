//! Terminal line editing and command execution for the desktop host.
//!
//! Input for the terminal (fullscreen `Mode::Terminal` or the focused
//! windowed terminal) goes through the terminal layer's
//! [`ShellSession`](oasis_core::terminal::ShellSession): raw key shortcuts
//! via [`handle_key`], text / Backspace / Tab / d-pad / Confirm / Square
//! via [`handle_event`]. Keyboard and gamepad share the event path, so the
//! PSP-style buttons keep working (Up/Down = history, Left/Right = cursor,
//! Square = backspace, Cross = run).
//!
//! [`scroll`] is the one mouse-wheel path for both terminal views.

use oasis_core::clipboard;
use oasis_core::input::{InputEvent, Key, Modifiers};
use oasis_core::sdi::SdiRegistry;
use oasis_core::terminal::{CONTINUATION_PROMPT, Environment, PROMPT, SessionEvent};
use oasis_core::terminal_sdi;
use oasis_core::toast::ToastLevel;
use oasis_core::vfs::MemoryVfs;

use crate::app_state::{AppState, Mode};
use crate::commands;
use crate::launch::TERMINAL_WIN;

/// Lines one wheel notch scrolls.
const WHEEL_LINES: usize = 3;

/// Whether keyboard input currently belongs to the terminal.
pub fn focused(state: &AppState) -> bool {
    match state.mode {
        Mode::Terminal => true,
        Mode::Desktop => state.wm.active_window() == Some(TERMINAL_WIN),
        _ => false,
    }
}

/// How far back the visible terminal view can scroll: until the oldest line
/// is at the top (both views wrap long lines).
fn max_scroll(state: &AppState) -> usize {
    if state.mode != Mode::Desktop {
        return terminal_sdi::max_scroll_offset(&state.terminal.output_lines, &state.active_theme);
    }
    state
        .content
        .open_runners
        .iter()
        .find(|(id, _)| id == TERMINAL_WIN)
        .map_or(0, |(_, runner)| runner.terminal_max_scroll())
}

/// Mouse wheel over the terminal (fullscreen, or the windowed one):
/// negative `delta` scrolls back into older lines, positive returns toward
/// the prompt. Clamped so the oldest line is the furthest you can go.
pub fn scroll(state: &mut AppState, delta: i32) {
    let max_offset = max_scroll(state);
    let step = delta.unsigned_abs() as usize * WHEEL_LINES;
    let term = &mut state.terminal;
    term.scroll_offset = if delta < 0 {
        term.scroll_offset.saturating_add(step)
    } else {
        term.scroll_offset.saturating_sub(step)
    }
    .min(max_offset);
    term.dirty = true;
}

/// Offer a raw key press to the line editor. Returns `true` when it was a
/// line-editing shortcut (applied; the caller must drop the key's twin).
pub fn handle_key(
    key: Key,
    mods: Modifiers,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) -> bool {
    if clipboard::is_paste_key(key, mods) {
        for event in clipboard::paste_into_terminal(vfs) {
            handle_event(&event, state, sdi, vfs);
        }
        return true;
    }
    let term = &mut state.terminal;
    if clipboard::is_terminal_copy_key(key, mods) {
        let text = clipboard::terminal_copy(term.session.buffer(), &term.output_lines);
        let message = match text {
            Some(text) => {
                clipboard::copy(&text, vfs);
                clipboard::copied_message(&text)
            },
            None => "Nothing to copy".to_string(),
        };
        let ttl = state.active_theme.toast.ttl;
        state.toasts.show(message, ToastLevel::Info, ttl);
        return true;
    }
    let Some(event) = term
        .session
        .handle_key(key, mods, &term.cmd_reg, &term.cwd, vfs)
    else {
        return false;
    };
    apply_session_event(event, state, sdi, vfs);
    true
}

/// Offer a text / Backspace / Tab / button event to the line editor.
/// Returns `true` when the session handled it.
pub fn handle_event(
    event: &InputEvent,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) -> bool {
    let term = &mut state.terminal;
    let Some(event) = term
        .session
        .handle_event(event, &term.cmd_reg, &term.cwd, vfs)
    else {
        return false;
    };
    apply_session_event(event, state, sdi, vfs);
    true
}

fn apply_session_event(
    event: SessionEvent,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) {
    match event {
        SessionEvent::Redraw => {},
        SessionEvent::Submit(line) => run_line(&line, state, sdi, vfs),
        SessionEvent::SubmitBlock { text, last_line } => {
            state
                .terminal
                .print(format!("{CONTINUATION_PROMPT}{last_line}"));
            execute_line(&text, state, sdi, vfs);
        },
        SessionEvent::Continue(line) => {
            // Echoed at the prompt it was typed at: the first line of the
            // command, or a further one.
            let term = &mut state.terminal;
            let prompt = if term.session.block_lines() == 1 {
                PROMPT
            } else {
                CONTINUATION_PROMPT
            };
            term.print(format!("{prompt}{line}"));
            term.scroll_offset = 0;
            commands::trim_output(&mut term.output_lines);
        },
        SessionEvent::Interrupted(line) => {
            state.terminal.print(format!("> {line}^C"));
            state.terminal.scroll_offset = 0;
            commands::trim_output(&mut state.terminal.output_lines);
        },
        SessionEvent::ClearScreen => {
            state.terminal.output_lines.clear();
            state.terminal.scroll_offset = 0;
        },
        SessionEvent::Candidates(candidates) => {
            let term = &mut state.terminal;
            term.output_lines
                .push(format!("> {}", term.session.buffer()));
            term.output_lines
                .extend(candidate_rows(&candidates, CANDIDATE_ROW_WIDTH));
            term.scroll_offset = 0;
            commands::trim_output(&mut term.output_lines);
        },
    }
}

/// Approximate character budget for one row of completion candidates.
const CANDIDATE_ROW_WIDTH: usize = 60;

/// Lay out completion candidates in rows of at most `width` characters.
fn candidate_rows(candidates: &[String], width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    for c in candidates {
        if !row.is_empty() && row.len() + 2 + c.len() > width {
            rows.push(std::mem::take(&mut row));
        }
        if !row.is_empty() {
            row.push_str("  ");
        }
        row.push_str(c);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

/// The command environment of the shell's terminal: its working directory,
/// the VFS and the platform services (no raw network access).
pub(crate) fn make_env<'a>(state: &'a AppState, vfs: &'a mut MemoryVfs) -> Environment<'a> {
    Environment {
        cwd: state.terminal.cwd.clone(),
        vfs,
        power: Some(&state.platform),
        time: Some(&state.platform),
        usb: Some(&state.platform),
        network: None,
        tls: Some(&state.net.tls_provider),
        stdin: None,
        stderr: String::new(),
    }
}

/// Run the boot scripts (`/home/.profile`, then `/etc/startup.sh`) through
/// the shell's command registry, printing their output to the terminal.
pub fn run_boot_scripts(state: &mut AppState, vfs: &mut MemoryVfs) {
    let lines = {
        let mut env = make_env(state, vfs);
        oasis_core::script::run_boot_scripts(&state.terminal.cmd_reg, &mut env)
    };
    for line in lines {
        state.terminal.print(line);
    }
}

/// Run the `cron` jobs due at `now` (time since shell start), printing
/// their output to the terminal.
pub fn poll_cron(
    state: &mut AppState,
    vfs: &mut MemoryVfs,
    cron: &mut oasis_core::script::CronScheduler,
    now: std::time::Duration,
) {
    // Jobs start in `/` and their `cd`s are dropped: a job firing must not
    // move the interactive shell's working directory.
    let lines = {
        let mut env = make_env(state, vfs);
        env.cwd = "/".to_string();
        cron.tick(now, &state.terminal.cmd_reg, &mut env)
    };
    if lines.is_empty() {
        return;
    }
    for line in lines {
        state.terminal.print(line);
    }
    state.terminal.dirty = true;
    commands::trim_output(&mut state.terminal.output_lines);
}

/// Echo and execute one submitted terminal line, then persist history.
pub fn run_line(line: &str, state: &mut AppState, sdi: &mut SdiRegistry, vfs: &mut MemoryVfs) {
    if !line.trim().is_empty() {
        for (i, part) in line.lines().enumerate() {
            let prompt = if i == 0 { PROMPT } else { CONTINUATION_PROMPT };
            state.terminal.print(format!("{prompt}{part}"));
        }
    }
    execute_line(line, state, sdi, vfs);
}

/// Execute an already echoed line (or multi-line command), then persist
/// history.
fn execute_line(line: &str, state: &mut AppState, sdi: &mut SdiRegistry, vfs: &mut MemoryVfs) {
    state.terminal.scroll_offset = 0;
    if !line.trim().is_empty() {
        let (result, cwd) = {
            let mut env = make_env(state, vfs);
            let result = state
                .terminal
                .cmd_reg
                .execute(line, &mut env)
                .map(|out| terminal_sdi::resolve_sdi_inspect(out, sdi));
            (result, env.cwd)
        };
        state.terminal.cwd = cwd;
        commands::apply_command_output(result, state, sdi, vfs);
        let term = &state.terminal;
        if let Err(e) = term.session.save_history(&term.cmd_reg, vfs) {
            log::warn!("terminal history not saved: {e}");
        }
    }
    commands::trim_output(&mut state.terminal.output_lines);
}

/// Run the next queued background job (`cmd &`), if any. Called once per
/// frame; at most one job runs per call.
pub fn poll_jobs(state: &mut AppState, sdi: &mut SdiRegistry, vfs: &mut MemoryVfs) {
    if state.terminal.cmd_reg.pending_jobs() == 0 {
        return;
    }
    let (output, cwd) = {
        let mut env = make_env(state, vfs);
        let output = state.terminal.cmd_reg.poll_jobs(&mut env);
        (output, env.cwd)
    };
    state.terminal.cwd = cwd;
    let Some(output) = output else {
        return;
    };
    // A job may have been queued over a remote channel: never let it
    // toggle a server (see `commands::refuse_job_server_toggles`).
    let output = commands::refuse_job_server_toggles(output);
    let output = terminal_sdi::resolve_sdi_inspect(output, sdi);
    commands::apply_command_output(Ok(output), state, sdi, vfs);
    commands::trim_output(&mut state.terminal.output_lines);
    state.terminal.dirty = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_rows_wrap() {
        let c: Vec<String> = ["alpha", "beta", "gamma", "delta"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(candidate_rows(&c, 12), ["alpha  beta", "gamma  delta"]);
        assert_eq!(candidate_rows(&c, 100), ["alpha  beta  gamma  delta"]);
        assert!(candidate_rows(&[], 10).is_empty());
    }
}
