# PSP Autorun Scripts

The PSP backend has a boot-time script runner gated by the
`autorun-script` cargo feature. When enabled, the EBOOT looks for
`ms0:/PSP/GAME/OASISOS/AUTORUN.txt` at startup. If the file exists, the
runner parses it and dispatches one command per frame from the main
loop. Output (logs and screenshots) lands on the memstick where a host
test harness can pick it up.

The runner replaces ad-hoc xdotool key-injection scripts: a test
becomes a small text file, and the same script runs on real hardware
or in PPSSPP without any input simulation. In PPSSPPHeadless it needs no
display either.

To press a few buttons in an ordinary EBOOT you do not need this feature:
PPSSPPHeadless has `--press=SECONDS:MASK:DURATION` and
`--screenshot-at=SECONDS:FILE` (emulated time). `scripts/psp-screenshot.sh`
and `scripts/psp-smoke-test.sh` use them. Autorun adds `launch`, `cursor`
and `skin`, and waits counted in frames.

## Building

```bash
cd crates/oasis-backend-psp
RUST_PSP_BUILD_STD=1 cargo psp --release --features autorun-script
```

The feature is **off by default** so production EBOOTs don't pay the
parser size cost.

## Grammar

Lines starting with `#` are comments; blank lines are skipped. Each
non-empty line is `<verb> [arg1 [arg2 ...]]`:

| verb | args | effect |
|---|---|---|
| `launch <app_id>` | dashboard app id (`filemgr`, `settings`, `terminal`, `browser`, `radio`, `tvguide`, ...) | clicks the named dashboard icon (cursor-warps to the icon center, then injects Confirm) |
| `press <button>` | `cross\|x\|confirm`, `circle\|o\|cancel`, `square`, `triangle`, `up\|down\|left\|right`, `start`, `select`, `ltrigger\|l`, `rtrigger\|r` | queues a 1-frame button press + release |
| `cursor <x> <y>` | PSP screen coords (480×272) | injects a `CursorMove` event |
| `skin <key>` | `psix`, `classic`, `balatro`, `retro-cga`, `solarized`, `highcontrast`, `altimit`; other names are logged as an error | applies a theme preset and persists to `config.rcfg` |
| `browse <url>` | a URL, or `ms0:/...` for an HTML file on the memory stick | opens the page in the browser, which works without a network for a local file |
| `stats [label]` | free text | logs CPU time per frame, display list use and free memory since the last `stats`, then starts counting again |
| `wait <frames>` | u32 | pauses N frames before next command |
| `screenshot <ms0:/path>` | path under `ms0:/PSP/GAME/OASISOS/` | in PPSSPPHeadless, saves the displayed frame to `<path>` (PNG). Elsewhere, drops a 0-byte sentinel `<path>.req`, then **blocks** until the host removes it. Paths outside the OASISOS directory are rejected at parse time |
| `log <message>` | free text | appends a line to `autorun.log` |
| `exit [code]` | i32 (default 0) | writes `autorun.done` then `sceKernelExitGame` |

The runner deletes the AUTORUN.txt sentinel after parsing — a crashed
script doesn't re-run on next boot.

## Output files

All paths are under `ms0:/PSP/GAME/OASISOS/`. In PPSSPP `ms0:/` is the
memory stick directory (`--memstick=DIR`, default `~/.config/ppsspp`).

- `autorun.log` — every dispatched command, errors, and `log` messages.
- `autorun.done` — written when the script reaches `exit`. Body is the
  exit code as ASCII text. Watch for this from the host harness.
- `<path>` — a screenshot, when PPSSPPHeadless took it.
- `<path>.req` — screenshot sentinel, when it did not. The host captures
  the screen, then deletes the sentinel; autorun blocks until then.

## How screenshots are taken

In PPSSPPHeadless the EBOOT asks the emulator for the picture: the
`kemulator:` device's `EMIT_SCREENSHOT` command makes it write the displayed
frame to the file given with `--screenshot-save` before the call returns, and
the runner renames that file to `<path>`. The harness has to point the flag at
`ms0:/PSP/GAME/OASISOS/autorun-shot.png`; `ppsspp_autorun` in
`scripts/lib-ppsspp.sh` does. This needs PPSSPP 2.x: in 1.20.4 the headless
binary could compare a screenshot but not save one.

Real hardware and PPSSPP's GUI have no such command, so the runner falls back
to the sentinel. On hardware the TCP `screenshot` / `screencap` commands
(`crates/oasis-backend-psp/src/cmd_server/screen.rs`) can take the picture.
They read VRAM, which does not work in PPSSPP's GUI: with a GPU backend the
emulator renders to host textures and does not copy the pixels back.

## Example: Settings theme test

`scripts/test-settings-ppsspp.sh` writes the following AUTORUN.txt:

```text
log boot ok, capturing dashboard
wait 60
screenshot ms0:/PSP/GAME/OASISOS/01-dashboard-initial.png

log opening Settings via launch
launch settings
wait 90
screenshot ms0:/PSP/GAME/OASISOS/02-settings-opened.png

log navigate down to Retro CGA
press down
wait 6
press down
wait 6
press down
wait 30
screenshot ms0:/PSP/GAME/OASISOS/03-retrocga-highlighted.png

log apply theme
press cross
wait 60
screenshot ms0:/PSP/GAME/OASISOS/04-theme-applied.png

log close Settings
press circle
wait 60
screenshot ms0:/PSP/GAME/OASISOS/05-dashboard-with-new-theme.png

log all done
exit 0
```

Run: `./scripts/test-settings-ppsspp.sh` (about ten seconds after the EBOOT
build, no display needed; `AUTORUN_EBOOT=path` skips the build). Output PNGs
land in `screenshots/settings-test/`. `./scripts/test-all-themes-ppsspp.sh`
does the same for every skin preset. Both exit non-zero when the script does not
reach `exit`; for a new script, pipe it to `ppsspp_autorun`.

## Implementation

- `crates/oasis-backend-psp/src/autorun.rs` — runner, parser, I/O.
- `cmd_server::request_skin_change`, `cmd_server::inject_event`,
  `desktop::dashboard_icon_center` — shared with the TCP command server.
- `main.rs` — `let mut autorun = autorun::AutorunRunner::load();` at
  boot, `autorun.tick()` once per frame before `poll_events_inner`.
