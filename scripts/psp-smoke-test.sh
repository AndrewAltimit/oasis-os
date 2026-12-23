#!/usr/bin/env bash
# psp-smoke-test.sh -- boot the PSP EBOOTs in PPSSPPHeadless and fail unless
# they actually come up.
#
# Checks (each one can fail):
#   every run      PPSSPPHeadless exits 0 (1 = the EBOOT did not boot, >= 128 =
#                  the emulator itself crashed). A bad memory read or write, a
#                  jump to a bad address or a `break` instruction stops the
#                  guest and is reported with its address and call stack. The
#                  EBOOT imports no function PPSSPP cannot resolve.
#   backend boot   OASIS-OS EBOOT is still running after the timeout (an early
#                  end means a crash or a quit), eboot.log on ms0: shows
#                  psp_main, the main loop and at least 300 rendered frames.
#                  The dashboard screenshot is not blank, and pressing Cross
#                  (which opens the app under the cursor) changes the screen.
#   backend self   With the ms0:/SELFTEST sentinel the EBOOT runs its built-in
#                  self-test, writes selftest.log with `EXIT_CODE: 0` and exits
#                  on its own before the timeout.
#   backend js     With the ms0:/JSTEST sentinel the EBOOT runs scripts in its
#                  JavaScript engine, gets the right answers and exits.
#   recovery boot  Recovery EBOOT is still running after the timeout and
#                  reached its TCP server (sceNetInetListen).
#
# Usage:
#   scripts/psp-smoke-test.sh [--backend EBOOT.PBP] [--recovery EBOOT.PBP]
#
#   With no arguments both release EBOOTs are tested at their cargo-psp
#   output paths. Pass a single flag to test only that EBOOT.
#
# Environment:
#   PPSSPP_IMAGE        Docker image to use; see scripts/lib-ppsspp.sh.
#   PSP_SMOKE_TIMEOUT   Emulated seconds per boot run (default 12, minimum 12).
#                       PPSSPPHeadless runs as fast as the host allows.
#   PSP_SMOKE_WORKDIR   Scratch directory (default: a fresh mktemp dir). Kept
#                       after the run: <run>/ppsspp.log, <run>/*.png and the
#                       memory stick with the EBOOT's own logs.

set -euo pipefail

# shellcheck source=scripts/lib-ppsspp.sh
source "$(dirname "$0")/lib-ppsspp.sh"
PROJECT_DIR="$(abs_dir "$(dirname "$0")/..")"

TIMEOUT="${PSP_SMOKE_TIMEOUT:-12}"
SELFTEST_TIMEOUT=30
MIN_FRAME=300
# Emulated seconds of the dashboard screenshot, the Cross press and the
# screenshot after it. The main loop starts at about 3 s.
SHOT_AT=6
PRESS_AT=7
SHOT2_AT=10
PSP_CTRL_CROSS=0x4000
# What PPSSPP prints when it stops the guest (Core/Core.cpp, MemFault.cpp).
CRASH_RE='SIGSEGV at|Invalid jump to|Bad execution access|Bad memory access|CPU exception:'
# Imports PPSSPP cannot resolve, except the ones listed here. rust-psp declares
# sceKernelLockLwMutex (bea46419) and sceKernelUnlockLwMutex (15b6446b) in
# ThreadManForUser; they are exported by Kernel_Library, so std's Mutex does not
# lock. Remove them when RUST_PSP_REV has the fix.
UNRESOLVED_RE='Unknown syscall from known HLE module|unresolved import'
KNOWN_UNRESOLVED_RE='ThreadManForUser.*(bea46419|15b6446b)'

BACKEND=""
RECOVERY=""
if [ "$#" -eq 0 ]; then
    BACKEND="$PROJECT_DIR/crates/oasis-backend-psp/target/mipsel-sony-psp-std/release/EBOOT.PBP"
    RECOVERY="$PROJECT_DIR/crates/oasis-recovery-psp/target/mipsel-sony-psp-std/release/EBOOT.PBP"
fi
while [ "$#" -gt 0 ]; do
    case "$1" in
        --backend) BACKEND="${2:?--backend needs a path}"; shift 2 ;;
        --recovery) RECOVERY="${2:?--recovery needs a path}"; shift 2 ;;
        -h | --help) sed -n '2,/^$/{/^#/p}' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

WORKDIR="${PSP_SMOKE_WORKDIR:-$(mktemp -d "${TMPDIR:-/tmp}/psp-smoke.XXXXXX")}"
mkdir -p "$WORKDIR"
WORKDIR="$(abs_dir "$WORKDIR")"
rm -rf "$WORKDIR"/{backend-boot,backend-selftest,recovery-boot}

if [ "$TIMEOUT" -lt 12 ]; then
    echo "PSP_SMOKE_TIMEOUT must be at least 12" >&2
    exit 2
fi
PYTHON=python3
"$PYTHON" -c '' 2>/dev/null || PYTHON=python # Windows

ppsspp_image

FAILURES=0
fail() {
    echo "FAIL: $*"
    FAILURES=$((FAILURES + 1))
}

# run_ppsspp <name> <eboot> <timeout> <log level> [PPSSPPHeadless flags...]
# Runs a copy of the EBOOT in <workdir>/<name> (see ppsspp_headless) and applies
# the checks that hold for every run. Output: <name>/ppsspp.log.
run_ppsspp() {
    local name="$1" eboot="$2" timeout="$3" loglevel="$4"
    shift 4
    local dir="$WORKDIR/$name" rc=0
    mkdir -p "$dir/game" "$dir/ms/PSP/GAME/OASISOS"
    cp "$eboot" "$dir/game/EBOOT.PBP"

    echo "--- $name: PPSSPPHeadless ($timeout emulated seconds)"
    ppsspp_headless "$dir" "$timeout" --log --loglevel="$loglevel" "$@" \
        >"$dir/ppsspp.log" 2>&1 || rc=$?

    local log="$dir/ppsspp.log"
    case "$rc" in
        0) ;;
        1) fail "$name: PPSSPP could not boot the EBOOT (exit code 1)" ;;
        125 | 126 | 127) fail "$name: docker run failed with exit code $rc" ;;
        *) fail "$name: PPSSPPHeadless crashed with exit code $rc" ;;
    esac
    [ "$rc" -eq 0 ] || tail -n 5 "$log"
    if grep -a -q -x 'TIMEOUT' "$log"; then
        fail "$name: hung: $timeout emulated seconds took over $PPSSPP_WALL_TIMEOUT real ones"
    fi
    if grep -a -q -E "$CRASH_RE" "$log"; then
        fail "$name: PPSSPP stopped the guest on a CPU or memory fault:"
        grep -a -m 1 -A 6 -E "$CRASH_RE" "$log" | cut -c1-200
    fi
    if grep -a -E "$UNRESOLVED_RE" "$log" | grep -v -E "$KNOWN_UNRESOLVED_RE" \
        >"$dir/unresolved.txt"; then
        fail "$name: the EBOOT imports functions PPSSPP cannot resolve:"
        cut -c1-200 "$dir/unresolved.txt" | sed -n '1,5p'
    fi
}

# True when the guest was still running at the emulated timeout.
timed_out() {
    grep -a -q -x -F 'TIMEOUT (emulated)' "$WORKDIR/$1/ppsspp.log"
}

test_backend_boot() {
    local name=backend-boot
    local dir="$WORKDIR/$name"
    # Log level 3 (warnings) is enough to see unresolved imports; more slows
    # the run down several times.
    run_ppsspp "$name" "$BACKEND" "$TIMEOUT" 3 \
        --press="$PRESS_AT:$PSP_CTRL_CROSS:0.1" \
        --screenshot-at="$(printf '%s:/psp/%s,' \
            "$SHOT_AT" dashboard.png "$SHOT_AT" dashboard.bmp \
            "$SHOT2_AT" app.png)$SHOT2_AT:/psp/app.bmp"
    if ! "$PYTHON" "$PROJECT_DIR/scripts/psp_frame_check.py" \
        "$dir/dashboard.bmp" "$dir/app.bmp"; then
        fail "$name: screenshot check failed (see $dir/*.png)"
    fi
    local log="$WORKDIR/$name/ms/PSP/GAME/OASISOS/eboot.log"
    timed_out "$name" || fail "$name: EBOOT stopped before the ${TIMEOUT}s timeout (crash or quit)"
    if [ ! -f "$log" ]; then
        fail "$name: no ms0:/PSP/GAME/OASISOS/eboot.log written"
        return
    fi
    for marker in '[EBOOT] psp_main entered' '[EBOOT] entering main loop'; do
        grep -a -q -F "$marker" "$log" || fail "$name: eboot.log lacks '$marker'"
    done
    local frames
    frames=$(grep -a -o -E '^\[MAIN\] .*frame=[0-9]+' "$log" | sed -E 's/.*frame=//' |
        sort -n | tail -1 || true)
    if [ "${frames:-0}" -lt "$MIN_FRAME" ]; then
        fail "$name: main loop reached frame ${frames:-0}, expected >= $MIN_FRAME"
    fi
    echo "eboot.log (head):"
    head -20 "$log"
}

test_backend_selftest() {
    local name=backend-selftest
    mkdir -p "$WORKDIR/$name/ms"
    touch "$WORKDIR/$name/ms/SELFTEST"
    run_ppsspp "$name" "$BACKEND" "$SELFTEST_TIMEOUT" 3
    local log="$WORKDIR/$name/ms/PSP/GAME/OASISOS/selftest.log"
    timed_out "$name" && fail "$name: self-test did not exit within ${SELFTEST_TIMEOUT}s"
    if [ ! -f "$log" ]; then
        fail "$name: no ms0:/PSP/GAME/OASISOS/selftest.log written"
        return
    fi
    cat "$log"
    grep -a -q -x 'EXIT_CODE: 0' "$log" || fail "$name: selftest.log lacks 'EXIT_CODE: 0'"
}

test_backend_js() {
    local name=backend-js
    mkdir -p "$WORKDIR/$name/ms"
    touch "$WORKDIR/$name/ms/JSTEST"
    run_ppsspp "$name" "$BACKEND" "$SELFTEST_TIMEOUT" 3
    local log="$WORKDIR/$name/ms/PSP/GAME/OASISOS/eboot.log"
    timed_out "$name" && fail "$name: the JS check did not exit within ${SELFTEST_TIMEOUT}s"
    grep -a -s -F '[JSTEST] engine check' "$log" || true
    grep -a -q -s -F '[JSTEST] engine check: ok' "$log" ||
        fail "$name: eboot.log lacks '[JSTEST] engine check: ok'"
}

test_recovery_boot() {
    local name=recovery-boot
    # Log level 4 (info) shows the socket calls.
    run_ppsspp "$name" "$RECOVERY" "$TIMEOUT" 4 \
        --screenshot-save=/psp/recovery.png
    timed_out "$name" || fail "$name: EBOOT stopped before the ${TIMEOUT}s timeout (crash or quit)"
    grep -a -q -F 'sceNetInetListen(' "$WORKDIR/$name/ppsspp.log" ||
        fail "$name: never reached its TCP server (no sceNetInetListen call)"
}

for pair in "backend:$BACKEND" "recovery:$RECOVERY"; do
    path="${pair#*:}"
    if [ -n "$path" ] && [ ! -s "$path" ]; then
        fail "${pair%%:*} EBOOT missing or empty: $path"
    fi
done

if [ -n "$BACKEND" ] && [ -s "$BACKEND" ]; then
    test_backend_boot
    test_backend_selftest
    test_backend_js
fi
if [ -n "$RECOVERY" ] && [ -s "$RECOVERY" ]; then
    test_recovery_boot
fi

echo ""
echo "Logs: $WORKDIR"
if [ "$FAILURES" -gt 0 ]; then
    echo "PSP smoke test: $FAILURES check(s) failed"
    exit 1
fi
echo "PSP smoke test: passed"
