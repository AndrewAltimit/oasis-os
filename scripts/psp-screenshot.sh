#!/usr/bin/env bash
# PSP Screenshot Test Driver
#
# Runs the release EBOOT.PBP in PPSSPPHeadless, presses buttons at fixed
# emulated times and saves screenshots for manual visual review. No display or
# special build of the EBOOT is needed. Not CI-blocking (the pass/fail boot test
# is psp-smoke-test.sh).
#
# Prerequisites: Docker, and a PSP EBOOT built with
#   cd crates/oasis-backend-psp && RUST_PSP_BUILD_STD=1 cargo psp --release
#
# Usage:
#   ./scripts/psp-screenshot.sh                  # All scenarios
#   ./scripts/psp-screenshot.sh dashboard        # Single scenario
#   ./scripts/psp-screenshot.sh --list           # List available scenarios
#   ./scripts/psp-screenshot.sh --report         # Generate HTML report
#
# Output:
#   screenshots/psp/{scenario}/actual.png (and PPSSPP's output in ppsspp.log)
#   screenshots/psp/report.html                  (with --report)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib-ppsspp.sh
source "$SCRIPT_DIR/lib-ppsspp.sh"
REPO_ROOT="$(abs_dir "$SCRIPT_DIR/..")"
EBOOT_PATH="crates/oasis-backend-psp/target/mipsel-sony-psp-std/release/EBOOT.PBP"
SCREENSHOT_DIR="$REPO_ROOT/screenshots/psp"
# Emulated second of the screenshot. Buttons are pressed at 6 s, when the main
# loop has been running for about 3 s.
SHOT_AT="${PSP_SHOT_AT:-9}"

# Scenario definitions: description and PPSSPP --press script
# (SECONDS:MASK:DURATION, PSP_CTRL_* masks).
declare -A SCENARIOS PRESSES
SCENARIOS=(
    [dashboard]="Boot to the dashboard"
    [window]="Cross opens the app under the cursor (Sys Monitor) in a window"
    [terminal]="Start opens the fullscreen terminal"
    [fullscreen]="Start makes the open window fullscreen"
    [switcher]="L switches from the fullscreen terminal to Sys Monitor"
)
PRESSES=(
    [dashboard]=""
    [window]="6:0x4000:0.1"
    [terminal]="6:0x0008:0.1"
    [fullscreen]="5:0x4000:0.1,7:0x0008:0.1"
    [switcher]="4:0x4000:0.1,5:0x0001:0.1,6:0x0008:0.1,7.5:0x0100:0.1"
)

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

log_info()  { echo "  [INFO]  $*"; }
log_ok()    { echo "  [OK]    $*"; }
log_fail()  { echo "  [FAIL]  $*"; }
log_warn()  { echo "  [WARN]  $*"; }

check_prerequisites() {
    if [ ! -f "$REPO_ROOT/$EBOOT_PATH" ]; then
        echo "ERROR: EBOOT.PBP not found at $EBOOT_PATH"
        echo ""
        echo "Build it first:"
        echo "  cd crates/oasis-backend-psp"
        echo "  RUST_PSP_BUILD_STD=1 cargo psp --release"
        exit 1
    fi

    ppsspp_image
}

# Boot the EBOOT, press the scenario's buttons and save the screenshot.
run_scenario() {
    local scenario="$1"
    local out_dir="$SCREENSHOT_DIR/$scenario"
    local flags=(--screenshot-at="$SHOT_AT:/psp/actual.png")
    [ -z "${PRESSES[$scenario]}" ] || flags+=(--press="${PRESSES[$scenario]}")

    log_info "Running scenario: $scenario (screenshot at ${SHOT_AT}s)"
    rm -rf "$out_dir"
    mkdir -p "$out_dir/game" "$out_dir/ms/PSP/GAME/OASISOS"
    cp "$REPO_ROOT/$EBOOT_PATH" "$out_dir/game/EBOOT.PBP"
    ppsspp_headless "$out_dir" "$((SHOT_AT + 1))" "${flags[@]}" \
        >"$out_dir/ppsspp.log" 2>&1 || log_warn "PPSSPP exited with code $?"

    if [ ! -s "$out_dir/actual.png" ]; then
        log_fail "$scenario -- no screenshot captured:"
        tail -n 5 "$out_dir/ppsspp.log"
        return 1
    fi
    log_ok "$scenario -> $out_dir/actual.png"
}

# ---------------------------------------------------------------------------
# HTML report
# ---------------------------------------------------------------------------

generate_report() {
    local report="$SCREENSHOT_DIR/report.html"

    cat > "$report" <<'HEADER'
<!DOCTYPE html>
<html><head>
<title>OASIS_OS PSP Screenshot Report</title>
<style>
  body { font-family: sans-serif; margin: 20px; background: #f5f5f5; }
  h1 { color: #333; }
  .grid { display: flex; flex-wrap: wrap; gap: 16px; }
  .card { background: white; border-radius: 8px; padding: 12px;
          box-shadow: 0 2px 4px rgba(0,0,0,0.1); max-width: 500px; }
  .card h3 { margin: 0 0 8px 0; font-size: 14px; color: #555; }
  .card p { margin: 4px 0; font-size: 12px; color: #888; }
  .card img { max-width: 480px; border: 1px solid #ddd; image-rendering: pixelated; }
  .missing { color: #c00; font-style: italic; }
</style>
</head><body>
<h1>OASIS_OS PSP Screenshot Report</h1>
<p>Captured via PPSSPPHeadless. Resolution: 480x272 (PSP native).</p>
<div class="grid">
HEADER

    for scenario in "${!SCENARIOS[@]}"; do
        local desc="${SCENARIOS[$scenario]}"
        local img_path="$scenario/actual.png"
        local full_path="$SCREENSHOT_DIR/$scenario/actual.png"

        cat >> "$report" <<CARD
<div class="card">
  <h3>$scenario</h3>
  <p>$desc</p>
CARD

        if [ -f "$full_path" ]; then
            echo "  <img src=\"$img_path\" alt=\"$scenario\">" >> "$report"
        else
            echo "  <p class=\"missing\">Screenshot not captured</p>" >> "$report"
        fi

        echo "</div>" >> "$report"
    done

    cat >> "$report" <<'FOOTER'
</div>
</body></html>
FOOTER

    log_ok "Report: $report"
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

list_scenarios() {
    echo "Available PSP screenshot scenarios:"
    echo ""
    for scenario in $(echo "${!SCENARIOS[@]}" | tr ' ' '\n' | sort); do
        printf "  %-12s  %s\n" "$scenario" "${SCENARIOS[$scenario]}"
    done
}

main() {
    local generate_report_flag=false
    local scenarios_to_run=()

    # Parse arguments.
    while [ $# -gt 0 ]; do
        case "$1" in
            --list|-l)
                list_scenarios
                exit 0
                ;;
            --report|-r)
                generate_report_flag=true
                shift
                ;;
            --at|-t)
                SHOT_AT="$2"
                shift 2
                ;;
            --help|-h)
                echo "Usage: $0 [OPTIONS] [SCENARIO...]"
                echo ""
                echo "Options:"
                echo "  --list, -l       List available scenarios"
                echo "  --report, -r     Generate HTML comparison report"
                echo "  --at, -t N       Emulated second of the screenshot (default: $SHOT_AT)"
                echo "  --help, -h       Show this help"
                echo ""
                list_scenarios
                exit 0
                ;;
            *)
                if [ -n "${SCENARIOS[$1]+x}" ]; then
                    scenarios_to_run+=("$1")
                else
                    echo "ERROR: Unknown scenario '$1'"
                    echo ""
                    list_scenarios
                    exit 1
                fi
                shift
                ;;
        esac
    done

    # Default: run all scenarios.
    if [ ${#scenarios_to_run[@]} -eq 0 ]; then
        mapfile -t scenarios_to_run < <(printf '%s\n' "${!SCENARIOS[@]}" | sort)
    fi

    check_prerequisites

    echo "PSP Screenshot Tests"
    echo "===================="
    echo "EBOOT: $EBOOT_PATH"
    echo "Output: $SCREENSHOT_DIR/"
    echo ""

    local passed=0
    local failed=0

    for scenario in "${scenarios_to_run[@]}"; do
        if run_scenario "$scenario"; then
            passed=$((passed + 1))
        else
            failed=$((failed + 1))
        fi
    done

    echo ""
    echo "Results: $passed passed, $failed failed"

    if $generate_report_flag; then
        echo ""
        generate_report
    fi

    if [ $failed -gt 0 ]; then
        exit 1
    fi
}

main "$@"
