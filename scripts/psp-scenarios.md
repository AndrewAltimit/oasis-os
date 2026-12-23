# PSP Screenshot Test Scenarios

Manual review guide for `scripts/psp-screenshot.sh`. Each scenario boots the
release EBOOT in PPSSPPHeadless, presses buttons at fixed emulated times and
saves the 480x272 screen (the PNG is 512 wide; the right 32 columns are
padding) to `screenshots/psp/<scenario>/actual.png`.

Text is drawn with the shared bitmap font, on hardware as well as here. Only the
dashboard icon labels use the PSP system font, which PPSSPP always provides.

## Scenario: dashboard

**What it captures:** the dashboard after startup.

**What to verify:**
- [ ] App icons are visible and correctly positioned in the grid
- [ ] Status bar is present at the top (battery indicator, CPU clock)
- [ ] Bottom bar shows the date and time
- [ ] No VRAM corruption (garbage pixels, wrong stride, color banding)
- [ ] Wallpaper renders behind the dashboard elements
- [ ] Cursor is visible in the middle of the screen

## Scenario: window

**What it captures:** Cross pressed on the dashboard, which opens the app under
the cursor (Sys Monitor) in a floating window.

**What to verify:**
- [ ] Window has a title bar with its three buttons, and an opaque body
- [ ] Values are filled in (FPS near 60, CPU/Bus clock, free RAM)
- [ ] Text stays inside the window
- [ ] The taskbar shows the window

## Scenario: terminal

**What it captures:** Start pressed on the dashboard, which opens the terminal
fullscreen.

**What to verify:**
- [ ] Terminal background fills the content area between the two bars
- [ ] Welcome text at the top and the prompt line at the bottom are readable
- [ ] No dashboard icons show through

## Scenario: fullscreen

**What it captures:** Cross opens Sys Monitor in a window, Start makes it
fullscreen.

**What to verify:**
- [ ] The window fills the area between the two bars and has no title bar
- [ ] The taskbar still shows it as the active window

## Scenario: switcher

**What it captures:** Sys Monitor is opened and minimized (Select), the terminal
is opened fullscreen (Start), then L switches to the other window.

**What to verify:**
- [ ] Sys Monitor is shown, not the terminal
- [ ] The taskbar lists both windows and marks Sys Monitor

---

## Running Scenarios

```bash
# All scenarios
./scripts/psp-screenshot.sh

# Single scenario
./scripts/psp-screenshot.sh dashboard

# With HTML report
./scripts/psp-screenshot.sh --report

# Screenshot at another emulated second (default 9)
./scripts/psp-screenshot.sh --at 15 window

# List available scenarios
./scripts/psp-screenshot.sh --list
```

A new scenario is one entry in `SCENARIOS` and one in `PRESSES`. To open other
apps, move the cursor or change the skin, build the EBOOT with the
`autorun-script` feature and drive it from an `AUTORUN.txt`, as
`scripts/test-settings-ppsspp.sh` and `scripts/test-all-themes-ppsspp.sh` do. See
[`docs/psp-autorun.md`](../docs/psp-autorun.md).

For a pass/fail boot check (memory faults, boot markers, frame count, a blank or
frozen screen, the built-in self-test, the recovery EBOOT) use
`scripts/psp-smoke-test.sh`, which CI runs.
