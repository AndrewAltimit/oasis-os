# Troubleshooting Guide

Common issues and solutions for building, testing, and running OASIS_OS.

---

## SDL3 Build Dependencies

The desktop backend (`oasis-backend-sdl`) compiles SDL3 from bundled source via cmake. You need cmake, a C++ compiler, and platform development headers.

**Debian / Ubuntu:**
```bash
sudo apt install cmake g++ make libxtst-dev libx11-dev libxext-dev \
  libxrandr-dev libxcursor-dev libxi-dev libxss-dev libxkbcommon-dev \
  libwayland-dev libdecor-0-dev libasound2-dev libpulse-dev \
  libdbus-1-dev libudev-dev
```

**Fedora:**
```bash
sudo dnf install cmake gcc-c++ make libXtst-devel libX11-devel \
  libXext-devel libXrandr-devel libXcursor-devel libXi-devel \
  libXScrnSaver-devel libxkbcommon-devel wayland-devel \
  libdecor-devel alsa-lib-devel pulseaudio-libs-devel \
  dbus-devel systemd-devel
```

**macOS (Homebrew):**
```bash
brew install cmake pkg-config ffmpeg   # ffmpeg only for the default video-decode-ffmpeg feature
```

**Arch Linux:**
```bash
sudo pacman -S cmake base-devel libxtst libxrandr libxcursor libxi \
  libxss libxkbcommon wayland libdecor alsa-lib libpulse
```

If cmake fails with `Couldn't find dependency package for XTEST` (or similar), install the missing X11 dev package (e.g. `libxtst-dev` on Debian/Ubuntu).

---

## PSP Build Setup

The PSP backend is excluded from the workspace. The easiest setup on any host
is the `psp-build` Docker profile, which bundles everything below (see
[getting-started.md](getting-started.md#build-in-docker-any-host)):

```bash
docker compose --profile psp-build run --rm psp-build \
  bash -c 'cd crates/oasis-backend-psp && RUST_PSP_BUILD_STD=1 cargo psp --release'
```

A native build requires:

1. **Rust nightly toolchain** -- the `mipsel-sony-psp` target uses `-Z build-std`.
   Each PSP crate's `rust-toolchain.toml` pins the nightly (with `rust-src`);
   rustup installs it on first build.
2. **cargo-psp** from the rust-psp fork, at the revision the crates' `psp`
   dependency pins (`RUST_PSP_REV` in `.github/workflows/main-ci.yml`):
   `cargo install --git https://github.com/AndrewAltimit/rust-psp --rev <RUST_PSP_REV> cargo-psp --locked`.
   The crates.io `cargo-psp` is upstream's and cannot find the fork's std overlay.
   It also installs `prxgen`, `pack-pbp`, `mksfo` and `prxmin`.
3. **The pspdev toolchain at `/opt/pspdev`** (`psp-gcc` / `psp-ld` build and
   link QuickJS-NG into the EBOOT) and **libclang** (bindgen).

Build the EBOOT:

```bash
cd crates/oasis-backend-psp
RUST_PSP_BUILD_STD=1 cargo psp --release
```

Build the kernel PRX plugin, then strip it with `prxmin` (the unstripped PRX
carries ~135 KB of debug sections; CI ships the stripped file and fails above
192 KiB):

```bash
cd crates/oasis-plugin-psp
RUST_PSP_BUILD_STD=1 cargo psp --release
prxmin target/mipsel-sony-psp-std/release/oasis-plugin-psp.prx oasis-overlay.prx
```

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

A known case of the last one: the pinned rust-psp imports
`sceKernelLockLwMutex` / `sceKernelUnlockLwMutex` from `ThreadManForUser`
instead of `Kernel_Library`, so `std::sync::Mutex` does not lock in PPSSPP (and,
going by the PSPSDK import tables, not on hardware either). The smoke test
allows these two until `RUST_PSP_REV` moves to a fixed revision.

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

### SDL3 CMake Build Failure

```
CMake Error: Couldn't find dependency package for XTEST
```

Install the missing X11/system development headers for your platform (see "SDL3 Build Dependencies" above). Common missing packages on Debian/Ubuntu: `libxtst-dev`, `libasound2-dev`, `libpulse-dev`.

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
