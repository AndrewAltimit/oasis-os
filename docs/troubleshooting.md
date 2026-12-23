# Troubleshooting Guide

Common issues and solutions for building, testing, and running OASIS_OS.

---

## SDL3 Build Dependencies

The desktop backend (`oasis-backend-sdl`) compiles SDL3 from bundled source via cmake. You need cmake, a C++ compiler, and platform development headers: the package lists per system are in [getting-started.md](getting-started.md#build-dependencies).

If cmake fails with `Couldn't find dependency package for XTEST` (or similar), install the missing X11 dev package (e.g. `libxtst-dev` on Debian/Ubuntu).

---

## PSP Build Setup

The PSP crates are not workspace members and need a pinned nightly, the
rust-psp fork's `cargo-psp`, pspdev and libclang. The `psp-build` Docker
profile has all of them. Setup and build commands:
[getting-started.md](getting-started.md#psp).

### MIPS memcpy/memset Recursion

LLVM on `mipsel-sony-psp` can emit calls to `memcpy`/`memset` inside their own implementations, causing infinite recursion. The workaround is manual byte-copy loops instead of slice copies in hot paths. If you see a stack overflow or hang on PSP startup, check for slice operations in `unsafe` blocks.

---

## PPSSPP Setup for PSP Testing

The `psp` Compose profile runs PPSSPP (GUI or headless) against the EBOOT in
`crates/oasis-backend-psp/target/mipsel-sony-psp-std/`, mounted at `/roms`:

```bash
# Build the PPSSPP container (one-time)
docker compose --profile psp build ppsspp

# Run headless test
docker compose --profile psp run --rm -e PPSSPP_HEADLESS=1 ppsspp /roms/release/EBOOT.PBP
```

The image is pinned to PPSSPP 2.0.2 (`PPSSPP_REF` in `docker/ppsspp.Dockerfile`)
and compiles it from source. That takes a while; cap the compile jobs on a
shared machine with `PPSSPP_MAKE_JOBS=6` for the scripts, or
`docker build --build-arg MAKE_JOBS=6 -f docker/ppsspp.Dockerfile .`.

CI's emulator gate is `scripts/psp-smoke-test.sh` (no GPU needed; it builds
the image itself unless `PPSSPP_IMAGE` is set). It boots the release EBOOTs in
PPSSPPHeadless and fails on a bad memory access or jump, an early exit, missing
boot markers in `eboot.log` / `selftest.log`, an import PPSSPP cannot resolve,
or a dashboard that is blank or ignores a button press; the script header lists
the checks. Screenshots and PPSSPP's output stay in its work directory, which CI
uploads as the `psp-smoke` artifact. Run it locally after `cargo psp --release` (on Windows, from Git
Bash). The PSP tooling scripts also have unit tests that CI runs:
`python3 -m unittest discover -s scripts -p "test_*.py"`.

What PPSSPPHeadless reports:

| Symptom | Meaning |
|---------|---------|
| Exit code 135 (SIGBUS) soon after boot | `/dev/shm` is too small. PPSSPP 2.x keeps the PSP's RAM there and Docker gives a container 64 MB; run it with `--shm-size=256m` (the Compose service and the scripts do) |
| Exit code 1, `Failed to boot` | PPSSPP could not load the EBOOT |
| Exit code 0 | The run ended. This says nothing about the guest: it is also 0 after a guest crash |
| `TIMEOUT (emulated)` | The guest was still running at the end, which is what a boot test wants |
| `Read Word: SIGSEGV at ...`, `Invalid jump to ...`, `break instruction hit` | The guest crashed; the MIPS call stack follows. PPSSPP 1.20.4 ignored bad reads and writes without a message |
| `unresolved import <library>/<NID>` (with `--log`) | The EBOOT imports a function from a library that does not export it; the call does nothing |

### GPU Passthrough

The PPSSPP container uses `runtime: nvidia` for GPU-accelerated rendering. Requirements:

- NVIDIA GPU with drivers installed on the host
- `nvidia-container-toolkit` package installed
- Docker configured to use the nvidia runtime

If you do not have an NVIDIA GPU, edit `docker-compose.yml` to remove `runtime: nvidia` and the `NVIDIA_*` environment variables. PPSSPP will fall back to software rendering (slower but functional for testing).

### X11 Display

For GUI mode (non-headless), the container needs X11 access:

```bash
xhost +local:docker
docker compose --profile psp run --rm ppsspp /roms/release/EBOOT.PBP
```

---

## Docker Environment Issues

### Volume Mount Permissions

The `rust-ci` container runs as `${USER_ID}:${GROUP_ID}` (defaulting to 1000:1000). If your host UID differs, set the variables:

```bash
USER_ID=$(id -u) GROUP_ID=$(id -g) docker compose --profile ci run --rm rust-ci cargo build --workspace
```

### Cargo Cache

The CI container stores cargo artifacts in a Docker volume (`cargo-registry-cache`) mounted at `/tmp/cargo`. If you get stale dependency errors, prune the volume:

```bash
docker volume rm oasis-os_cargo-registry-cache
```

### Rebuilding the CI Image

After changing dependencies in `Cargo.toml` or updating the Dockerfile:

```bash
docker compose --profile ci build rust-ci
```

### Test Binary Crashes Only in Docker

A whole test binary that dies only inside the container -- a bogus "stack
overflow", `ENOMEM` while writing to `target/`, or an `ld.so` assertion -- is
usually a corrupted binary from a bind-mounted build, not a bug. Delete the
linked test binaries and relink before debugging (inside the container, with
the target dir you used):

```bash
find target/debug/deps -maxdepth 1 -type f -executable ! -name '*.*' -delete
```

When you build in Docker from a host checkout that you also build natively
(e.g. Windows), give Docker its own target dir so the two do not clobber
each other: `docker compose --profile ci run --rm -e CARGO_TARGET_DIR=/app/target/linux rust-ci ...`.

---

## Common Build Failures

### `ffmpeg` / `pkg-config` Errors Building `oasis-app`

The default `oasis-app` features (`video-decode-ffmpeg`) link system ffmpeg.
Without the ffmpeg development libraries (e.g. on Windows), use the openh264
decoder instead:

```bash
cargo build -p oasis-app --no-default-features --features javascript,video-decode
```

### Unknown Skin

`skin <name>` and `skin lint` fail on an unknown or broken skin instead of
falling back to `classic`; only the boot paths (CLI argument, `OASIS_SKIN`, the
WASM `?skin=` parameter) report the problem and boot `classic`. Check the name
against `skin list` or point at a directory containing `skin.toml`.

### Clippy Warnings as Errors

CI runs `cargo clippy --workspace --all-targets -- -D warnings`. Any warning fails the build. Fix all warnings before pushing:

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

### `str::floor_char_boundary` Not Found

This method requires Rust 1.91.0+. Update your toolchain:

```bash
rustup update stable
```

### PSP Nightly Toolchain Missing

```
error: toolchain 'nightly-2026-04-13-x86_64-unknown-linux-gnu' is not installed
```

The PSP crates pin a dated nightly in `rust-toolchain.toml`. Recent rustup
installs it automatically; otherwise install it (run `cargo psp` without
`+nightly`, which would override the pin):

```bash
rustup toolchain install nightly-2026-04-13 --component rust-src
```

---

## Debugging Tips

### Enable Tracing

Set `RUST_LOG` for debug output:

```bash
RUST_LOG=debug cargo run -p oasis-app
```

Levels: `error`, `warn`, `info`, `debug`, `trace`. You can filter by crate:

```bash
RUST_LOG=oasis_core=debug,oasis_browser=trace cargo run -p oasis-app
```

### Single-Crate Testing

Run tests for one crate at a time to isolate failures:

```bash
cargo test -p oasis-core
cargo test -p oasis-terminal
cargo test -p oasis-browser
```

Run a single test by name:

```bash
cargo test --workspace -- test_name
```

### Screenshot Testing

Take screenshots of every skin, or run CI's visual regression check:

```bash
cargo run -p oasis-app --bin oasis-screenshot -- --all
cargo run -p oasis-app --bin screenshot-tests --release
```

Screenshots are saved to `screenshots/<skin>/`.

### Format Check

If CI fails on formatting:

```bash
# Check what's wrong
cargo fmt --all -- --check

# Auto-fix
cargo fmt --all
```
