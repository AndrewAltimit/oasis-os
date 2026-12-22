# shellcheck shell=bash
# lib-ppsspp.sh -- run a PSP EBOOT in PPSSPPHeadless (Docker). Source this file.
#
#   ppsspp_image                     Set PPSSPP_IMAGE, building the image if unset.
#   ppsspp_headless DIR SECS [ARGS]  Run DIR/game/EBOOT.PBP for SECS emulated
#                                    seconds. DIR/game is host0:, DIR/ms is ms0:,
#                                    and DIR is /psp in ARGS (e.g.
#                                    --screenshot-at=5:/psp/a.png). Output goes
#                                    to stdout/stderr.
#   ppsspp_autorun DIR SECS          Run the AUTORUN.txt on stdin (see
#                                    docs/psp-autorun.md) in an EBOOT with the
#                                    `autorun-script` feature, and move its
#                                    screenshots to DIR.
#
# Environment:
#   PPSSPP_IMAGE        Image whose PPSSPPHeadless is used (2.0.2 or later: the
#                       flags do not exist in 1.x). Default: build
#                       docker/ppsspp.Dockerfile (layer-cached) and tag it
#                       oasis-ppsspp-headless:<PPSSPP version>.
#   PPSSPP_MAKE_JOBS    Compile jobs for that build. Default: one per CPU.
#   AUTORUN_EBOOT       ppsspp_autorun: a ready EBOOT.PBP with the
#                       `autorun-script` feature. Default: build one.
#
# PPSSPPHeadless exit codes: 0 when the run ended for any reason, including a
# crash of the guest; 1 when the EBOOT did not boot; >= 128 when the emulator
# itself crashed. At the timeout it prints `TIMEOUT (emulated)`, or `TIMEOUT`
# if PPSSPP_WALL_TIMEOUT real seconds passed first. The emulator runs as fast as
# the host allows, and what happens at a given emulated time is reproducible.

# Git Bash would otherwise rewrite the container-side paths passed to
# `docker run` (/psp/...) into Windows paths. No effect elsewhere.
export MSYS_NO_PATHCONV=1

# Real seconds before a run counts as hung.
PPSSPP_WALL_TIMEOUT=180

# Absolute path of a directory, as Docker can mount it. Under Git Bash on
# Windows `pwd -W` gives the C:/... form Docker Desktop needs; elsewhere it
# fails and plain `pwd` is used.
abs_dir() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }

ppsspp_image() {
    [ -z "${PPSSPP_IMAGE:-}" ] || return 0
    local root
    root="$(abs_dir "$(dirname "${BASH_SOURCE[0]}")/..")"
    PPSSPP_IMAGE="oasis-ppsspp-headless:$(sed -n 's/^ARG PPSSPP_REF=//p' \
        "$root/docker/ppsspp.Dockerfile")"
    echo "Building $PPSSPP_IMAGE from docker/ppsspp.Dockerfile..."
    docker build --quiet -f "$root/docker/ppsspp.Dockerfile" \
        --build-arg MAKE_JOBS="${PPSSPP_MAKE_JOBS:-}" \
        -t "$PPSSPP_IMAGE" "$root" >/dev/null
}

ppsspp_headless() {
    local dir="$1" seconds="$2"
    shift 2
    # PPSSPP backs the PSP's RAM with POSIX shared memory: with Docker's
    # default 64 MB /dev/shm it dies with SIGBUS once the guest has touched
    # enough of it. The fault flags stop the guest at the first bad access or
    # `break` and print the address and the MIPS call stack.
    docker run --rm \
        --user "$(id -u):$(id -g)" \
        --shm-size=256m \
        -e HOME=/tmp \
        -v "$dir:/psp" \
        --entrypoint PPSSPPHeadless \
        "$PPSSPP_IMAGE" \
        /psp/game/EBOOT.PBP --root=/psp/game --memstick=/psp/ms \
        --timeout-emulated="$seconds" --timeout-wall="$PPSSPP_WALL_TIMEOUT" \
        --memread=break --memwrite=break --break=break "$@"
}

ppsspp_autorun() {
    local dir="$1" seconds="$2" eboot="${AUTORUN_EBOOT:-}" script
    script="$(cat)"
    rm -rf "$dir"
    mkdir -p "$dir/game" "$dir/ms/PSP/GAME/OASISOS"
    dir="$(abs_dir "$dir")"

    if [ -z "$eboot" ]; then
        local crate
        crate="$(dirname "${BASH_SOURCE[0]}")/../crates/oasis-backend-psp"
        echo "Building the EBOOT with --features autorun-script..."
        (cd "$crate" && RUST_PSP_BUILD_STD=1 \
            cargo psp --release --features autorun-script) >"$dir/build.log" 2>&1 || {
            tail -n 20 "$dir/build.log"
            return 1
        }
        eboot="$crate/target/mipsel-sony-psp-std/release/EBOOT.PBP"
    fi
    cp "$eboot" "$dir/game/EBOOT.PBP"
    local ms="$dir/ms/PSP/GAME/OASISOS"
    printf '%s\n' "$script" >"$ms/AUTORUN.txt"

    ppsspp_image
    echo "Running the script (at most $seconds emulated seconds)..."
    # The EBOOT asks for a screenshot and renames this file (autorun.rs).
    local rc=0
    ppsspp_headless "$dir" "$seconds" \
        --screenshot-save=/psp/ms/PSP/GAME/OASISOS/autorun-shot.png \
        >"$dir/ppsspp.log" 2>&1 || rc=$?
    rm -f "$ms/autorun-shot.png"

    cat "$ms/autorun.log" 2>/dev/null || true
    find "$ms" -name '*.png' -exec mv {} "$dir/" \;
    if [ "$rc" -ne 0 ] || [ ! -f "$ms/autorun.done" ]; then
        echo "ERROR: the script did not finish (PPSSPP exit code $rc):"
        tail -n 12 "$dir/ppsspp.log"
        return 1
    fi
    echo ""
    echo "Screenshots:"
    find "$dir" -maxdepth 1 -name '*.png' | sort
    return "$(tr -d '[:space:]' <"$ms/autorun.done")"
}
