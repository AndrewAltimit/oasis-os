# PSP Architecture

Target-specific gotchas and design decisions for `mipsel-sony-psp`.
This document consolidates five sections that used to live inline in
`CLAUDE.md`. Pair this with [`psp-plugin.md`](psp-plugin.md) for the
kernel-mode PRX and [`adr/004-psp-two-binary-architecture.md`](adr/004-psp-two-binary-architecture.md)
for the architecture decision record.

## Two-Binary Architecture

The PSP deployment uses two binaries:

- **`oasis-backend-psp`** (EBOOT.PBP) — the full shell application,
  runs standalone.
- **`oasis-plugin-psp`** (PRX) — lightweight companion module loaded
  by CFW (ARK-4 / PRO) via `PLUGINS.TXT`. Stays resident in kernel
  memory alongside games.

The PRX hooks `sceDisplaySetFrameBuf` to draw overlay UI into the
game's framebuffer and claims a PSP audio channel for background MP3
playback. No dependency on `oasis-core` — direct framebuffer rendering
only (~159 KB PRX once stripped with `prxmin`, ~212 KB resident
including `.bss`; see [`psp-plugin.md`](psp-plugin.md) §Memory Budget).

## Building

Only `oasis-backend-psp` depends on workspace crates: `oasis-core`
(no default features), `oasis-app-tv-guide`, `oasis-app-games`, `oasis-browser`
(`psp` + `javascript`), `oasis-js` (`psp-bindgen`), `oasis-video`
(`demux-lite`) and `oasis-shader`. The plugin, recovery and USB/devloop
crates are self-contained. When you change a shared API, rebuild the EBOOT.
It has its own `Cargo.lock`, so let cargo update that file during the
build; don't edit it by hand.

The reproducible environment is `docker/psp-build.Dockerfile`, compose
profile `psp-build`: pspdev, libclang, the pinned nightly and cargo-psp
from `RUST_PSP_REV`. Commands and prerequisites are in
[`getting-started.md` § PSP](getting-started.md#psp). Run
`scripts/psp-smoke-test.sh` afterwards to boot both EBOOTs in
PPSSPPHeadless the way CI does.

Every PSP crate builds without warnings, and CI keeps it that way for all
ten of them (the EBOOT, overlay PRX and recovery EBOOT, then the ME boot
PRX, devloop PRX, PRX decryptor and the four USB crates in one loop): it adds
`--config 'build.rustflags=["-D", "warnings"]'` to `cargo psp`. Pass the same
flag locally to check a change. Don't use `RUSTFLAGS` for this: it replaces
the `build.rustflags` in the EBOOT's `.cargo/config.toml` (psp-ld linker
setup) instead of adding to them.

## GU Rendering Constraints

The PSP GU (Graphics Unit) has a fixed-size command buffer
(`DISPLAY_LIST`, 1 MB in BSS). Each `fill_rect`, glyph blit, clip
push/pop, and blend-mode change appends commands. Browser pages with
many elements can generate hundreds of KB of GU commands per frame.

### Critical rules

- **Never re-open the display list after `swap_buffers_inner()`.**
  `swap_buffers_inner` already starts a new GU frame via `sceGuStart`.
  A second `sceGuStart` without `sceGuFinish` corrupts the command
  buffer and hangs `sceGuSync` on the next frame. Utility dialogs (OSK,
  `psp::dialog`, the WiFi connect dialog) run their own GU frames, so
  call `oasis_backend_psp::note_utility_dialog()` next to each one;
  `reinit_gu_frame()` re-opens the list only when that flag is set and
  is a no-op otherwise, so calling it on a path where no dialog ran is
  safe.

- **Every draw allocates through `gu_mem`.** rust-psp's
  `sceGuGetMemory` never fails: it bumps the list pointer past the end
  of the buffer. `gu_mem::alloc` / `has_room` check the open list's
  size (`sceGuCheckList`) first and drop the draw (logged as
  `[GU] display list full` in `eboot.log`, first 10 only) while keeping
  64 KB free for state commands and `sceGuFinish`. New primitives must
  use them, before emitting any state command.

- **CPU-written textures must be written back.** The GE samples
  textures and the font atlas through the uncached mirror, so anything
  the CPU wrote through cached memory needs
  `psp::cache::dcache_writeback_range` before the first draw that uses
  it (`load_texture_inner`, `update_texture_data` and
  `build_font_atlas` do this).

- **`std::time::Instant` works on PSP Allegrex** (verified on real
  hardware 2026-04-13). The earlier "crashes" claim was a
  misdiagnosis — actual cause was that the rust-psp std overlay had no
  `target_os = "psp"` arm in the new `sys/time/mod.rs`, so PSP fell
  through to `unsupported::Instant::now` which `panic!()`s. Fixed in
  rust-psp branch `fix/psp-hardware-std-overlay-alignment-and-time`
  by adding `sys/time/psp.rs` and wiring it through. Browser `tick()`
  is currently still gated off on PSP for legacy reasons, but the
  gate can be removed whenever browser perf needs it.

- **Gradients need `sceGuShadeModel(Smooth)`.** The GE starts out flat
  shaded and then paints every triangle in the colour of its last vertex.
  `init` sets smooth shading once.

### Text

`draw_text` uses the shared bitmap font (`oasis_types::bitmap_font`), so text
is as wide as every caller measured it. The atlas is one 128x256 16-bit
texture holding the whole glyph table, one cell per
`bitmap_font::atlas_cell(ch)`; a string is one sprite batch. The firmware's
TrueType fonts (`font.rs`, VRAM glyph atlas) draw the dashboard icon labels
only, through `draw_label` / `measure_label`. Measuring in the firmware costs a
call per character, so the ASCII advances are cached.

## Controls

The EBOOT has its own input dispatch (`src/input_dispatch/`).

| Button | Effect |
|---|---|
| Cross | open the icon or press the control under the cursor |
| Circle | the front window leaves fullscreen, a second press closes it; a fullscreen app goes back or closes |
| Start | front window fullscreen on / off; opens the terminal when no window is open; pauses in a fullscreen game |
| Select | minimize the front window |
| L / R | previous / next open window in taskbar order; in the fullscreen browser Back / Forward |
| L + R | close all windows |
| D-pad | dashboard pages; moves inside a fullscreen app |

The switch happens when the trigger is released, so L + R does not switch
first. L + R + Start is left to the overlay plugin.

Music plays through the folder it was started from: Left / Right skip, Cross
pauses, Square stops and Circle hides the player while the music goes on. A
file that does not decode is skipped.

## Memory

A PSP-1000 leaves about 6 MB free once the dashboard is up, and **an
allocation that fails ends the program**: rust-psp's allocator does not return
null, it writes the block header through a null pointer. `try_reserve` does not
help either. Code that takes sizes from a file or the network must check them
first. The limits in place:

- `MAX_DOM_NODES` (`oasis-html`) is 700 on PSP. Longer pages are cut there.
- `BrowserWidget` frees the old page before it builds the next one, and a page
  with nothing to run gets no JavaScript engine.
- Downloads: 2 MB per decompressed HTTP body, half of the largest free block
  for an MP4 index, 1 MB per video or audio sample.

## JavaScript (QuickJS-NG)

QuickJS bring-up and cross-compile details live in
[`javascript-engine.md`](javascript-engine.md) — summarised here:
pspdev toolchain via the `cc` crate, `-msingle-float` mandatory,
final link through `psp-ld`, and a hand-rolled libc/libm shim because
pspdev's prebuilt newlib can't link with Rust's o32/mdouble-float
code. Lazy `Option<BrowserWidget>` init keeps boot cost at zero.

## TLS 1.3

The PSP firmware's built-in SSL uses root CAs from 2008 and SSL 3.0,
which can't connect to modern HTTPS servers. The PSP backend
implements native TLS 1.3 via `embedded-tls` (pure Rust, no C/asm)
with `UnsecureProvider` (no certificate validation).

- **`alloc` feature required** to advertise RSA signature schemes —
  archive.org uses RSA certs.
- Raw TCP sockets (`sceNetInet*`) wrapped with `embedded_io::Read +
  Write` adapters.
- **RNG seeded from `sceKernelGetSystemTimeLow`.** `mfc0 $9` (COP0
  Count register) is privileged on PSP Allegrex and crashes in user
  mode.
- **DNS resolution** via `psp::net::resolve_hostname` with
  `to_ne_bytes()` (network byte-order fix for little-endian MIPS).
- **HTTP→HTTPS redirect loops detected automatically**, triggering
  TLS fallback. HTTPS redirects (archive.org → CDN node) are followed
  within the TLS path.
- **I/O thread stack** increased to 512 KB (from 256 KB) for TLS
  crypto type headroom.
- **`sceHttpDisableRedirect(template_id)` is REQUIRED** — without it
  sceHttp auto-follows HTTP→HTTPS redirects which fail. The
  `0x80431079` channel-switching error was actually this, not
  connection-pool corruption.
- **`embedded_io::Write::flush()` must be called after `write_all()`** —
  TLS buffers data internally.
- **Import stub weak flag** — `psp_extern!` flag `0x0008` means weak
  import. `sceAudiocodec` uses `0x4009` (weak) and works;
  `sceVideocodec` was `0x4001` (strong) and broke module loading on
  real hardware. Fixed on branch `fix/weak-videocodec-import` in the
  rust-psp fork.

## WiFi authentication (WPA / WPA2)

PSP firmware natively supports only WEP and WPA-TKIP (PSK); the
4-way handshake, key derivation, and CCMP all live below user
space inside the kernel-mode `sceNet*` / WLAN modules and the
WiFi firmware blob — neither an EBOOT nor a kernel PRX overlay
sees the handshake. From OASIS_OS we just call
`sceNetApctlConnect(config_id)` and the firmware does whatever
auth the connection profile specifies.

**Modern (WPA2-AES) networks are out of scope for OASIS_OS.**
Patching the WLAN driver to add a WPA2 supplicant is firmware /
CFW work, not application work. ARK-4 and similar CFWs can load
plugins that hook the WLAN module and inject a WPA2 supplicant —
those plugins are independent of whatever shell (XMB, PSIX,
OASIS_OS) is running on top, so OASIS_OS automatically benefits
from whichever WiFi auth the active CFW plugin enables.

**Operator guidance:** if the deployment target is a WPA2-only
network, run ARK-4 with a WPA2 / "Infrastructure 2"-style plugin.
Otherwise keep a legacy WPA-TKIP SSID for the PSP. Don't add
crypto to `oasis-net` for this — it would duplicate well-trodden
CFW work and bloat the kernel PRX.

## Video Streaming

TV Guide on PSP uses in-memory streaming (no disk I/O). The I/O
thread downloads HTTP(S) data, buffers the MP4 `moov` atom (~1-3 MB; a file
whose `moov` follows a large `mdat`, or does not fit into half of the free
memory, is refused as soon as its box headers show it, see
`demux_lite::scan_moov`), parses track tables via `demux_lite::Mp4Lite`, then extracts
interleaved audio/video samples from the `mdat` stream in file-offset
order.

- **Video** — H.264 frames decoded via ME hardware (`sceMpeg` NAL
  direct path with `mpeg_vsh370.prx`).
- **Audio** — AAC frames decoded via `sceAudiocodec` hardware, output
  through `AudioChannel::output_blocking`.
- **Content selection** prefers ≤480p via
  `select_smallest_with_max_width(max_width=480)` — the ME handles
  ≤480p decode indefinitely (tested 8300+ frames, 0 errors). >480p
  triggers firmware deadlocks.

PPSSPP cannot test the video half without Sony firmware: its built-in `sceMpeg`
(2.0.2) only decodes PSMF streams from a ring buffer, and
`sceMpegGetAvcNalAu`, which the NAL path starts from, is a stub.

### Key mechanisms

- **Frame delivery** — pre-decode queue wait: video thread checks
  `VIDEO_FRAME_QUEUE` (capacity 2) has space before committing to
  ~50 ms ME decode. Reduces frame drops from ~72% to ~3%. Main thread
  drains all queued frames per render, uploads only the latest.
- **Zero-copy CSC into the GU texture** — `decode_csc_direct` writes
  CSC output straight into the GU video texture's pixel buffer (via
  the uncached `0x4000_0000` mirror). Per-frame upload time drops
  from ~57 µs (old `FRAME_BUFFERS` → texture memcpy) to ~4 µs and the
  482 KB double-buffer is gone. Single-buffered: GE samples the same
  buffer the ME is writing into; the race window is in microseconds
  and tearing has not been observed in practice.
- **Texture sized by rows, allocated in `dispatch_tv_confirm`** — the
  GU texture is allocated on `X` press, while ~7.5 MB of partition
  memory is still free. By the time `AvcDecoder::new` lands its
  6.47 MB DDR workspace, only ~1 MB remains — too little to allocate
  (or grow) the texture then. The stride is 512 px (the CSC stride for
  any ≤480-wide picture, and a power of two as the GE requires for the
  buffer width); the height is `ceil16(rows)` (the ME converts whole
  macroblocks) plus one zeroed guard row, *not* padded to a power of
  two: `max(272, episode height)` rows, so PSP-native 480×272 takes
  557 KB instead of a 1 MB 512×512 buffer. If that allocation fails, the
  tune falls back to the old 512×256 size (logged `[TV] WARN: ... fell
  back to 512x256` in `eboot.log`), so streams up to 256 rows keep their
  video. Only the size declared to
  `sceGuTexImage` is rounded up to a power of two; the GE fetches just
  the texels the UVs address, and the blit's V range is clamped to the
  content height (`set_video_content_size`), so it never reads past the
  allocation (bilinear filtering can touch one row below the content —
  the guard row). A buffer that is big enough is zeroed and reused on
  the next tune; a volatile-memory buffer is kept when playback stops
  (the bump allocator cannot reclaim it). `NalDecoder::try_init` checks
  the capacity against the stream's own SPS height (a reused persistent
  decoder still reports the first stream's size) and falls back to
  audio-only rather than let the CSC overrun a short buffer.
- **Texture hand-off (no use-after-free)** — the main thread owns the
  buffer; the video thread writes it. `VIDEO_TEX_PTR` / `VIDEO_TEX_SIZE`
  publish it and `VIDEO_TEX_IN_USE` is a hazard pointer the video
  thread sets around each decode + CSC (`acquire_video_texture`,
  re-acquired every frame, a null pointer skips the frame). Before
  freeing or reusing a buffer the main thread unpublishes it and waits
  up to 150 ms (yielding via `sceKernelDelayThread`) for the hazard to
  clear (`retire_video_texture_buffer`); if a stuck decode still holds
  it, the free is deferred (`video_tex_retired`) until it lets go. All
  of it is `SeqCst`, so either the decoder sees the unpublish or the
  main thread sees the hazard.
- **ME boot module** — before loading `mpeg_vsh370.prx` the video
  thread loads `ms0:/PSP/GAME/OASISOS/oasis-me-boot.prx` (crate
  `oasis-me-boot`, shipped as a release asset) to start the Media
  Engine; if it is missing the log says so and decode relies on the ME
  having been booted by the AAC path.
- **Persistent `AvcDecoder` reuse** — `rust-psp` skips
  `sceMpegDelete` in `Drop` to avoid an intermittent firmware crash,
  which leaves the sceMpeg instance leaked. On the next
  `sceMpegCreate`, mpeg_vsh370 returns `0x80628002`
  (`SCE_ERROR_MPEG_NO_MEMORY`) because the firmware still tracks the
  prior instance. The OASIS video thread keeps a single
  `PERSISTENT_DECODER` alive for the whole session: `NalDecoder::Drop`
  parks the decoder back into that slot instead of letting
  `AvcDecoder::Drop` run, and `try_init` reuses the parked decoder
  on subsequent tunes. CSC stride is fixed at 512 for any ≤480p
  source, so the same instance handles 320×240, 336×240, etc. — only
  `is_first_frame=true` and `flush()` reset pic_num between streams.
- **Audio buffering** — 64-slot audio command queue (~1.5 s at
  44.1 kHz / 1024 AAC frames) absorbs network I/O jitter that
  previously caused audible stuttering.
- **Fullscreen blit** — during video playback, all UI chrome
  (wallpaper, status bar, bottom bar, SDI overlay) is skipped; only
  the video blit + title overlay renders.
- **ME safety** — `sceMpegDelete` crashes after prolonged decode;
  the decoder is intentionally leaked on ME deadlock recovery
  (watchdog signals sceMpeg internal semaphore). `ME_LEAKED` flag
  prevents reinit until reboot.
- **WiFi retry** — TCP command server retries WiFi connection
  indefinitely instead of giving up after 2 attempts.

## Internet Radio (Archive Streaming)

The PSP radio app shares the canonical station list with the desktop
and WASM backends — `oasis_audio::StationRegistry::defaults()`. The
five entries (Old Time Radio, LibriVox Audiobooks, Netlabel Music,
78 rpm Records, This Is Your FBI) are all `archive`-type stations
(`source_type = "archive"`) backed by Internet Archive collections.

- **Resolve flow** — pressing X queues `IoCmd::RadioArchive { collection }`.
  The I/O thread runs the archive resolution sequence over HTTPS via
  the same `TlsHttpReader` that TV Guide uses for video:
  1. `https://archive.org/advancedsearch.php?q=collection:<id>+AND+mediatype:audio&rows=1&sort=random&output=json`
     → first item identifier.
  2. `https://archive.org/metadata/<item>/files` → first MP3 filename
     (lightweight string-based JSON parse, capped at 32 KB to bound
     memory and time).
  3. `https://archive.org/download/<item>/<file>.mp3` → streaming
     HTTPS GET. Bytes are pumped into `RADIO_DATA_QUEUE`
     (`SpscQueue<Vec<u8>, 8>`, 8 slots × ~16 KB chunks = ~128 KB ring)
     for the audio thread.
- **Queue-fed `RadioStreamer`** — when `RadioStreamer::new` is given
  `socket_fd = -1`, `recv_data` pulls 16 KB chunks from
  `RADIO_DATA_QUEUE` instead of calling `sceNetInetRecv`. ICY metadata
  is bypassed (archive MP3s are vanilla files, not icecast). The same
  `psp::audiocodec::AudiocodecDecoder` decode path then plays through
  `AudioChannel::output_blocking`.
- **`reinit_gu_frame()` discipline** — the radio Confirm handler
  previously called `backend.reinit_gu_frame()` unconditionally after
  `ensure_net_init_pub`, even on the silent GotIp early-return
  (cmd_server pre-connected WiFi at boot). Calling `sceGuStart` a
  second time inside an already-open display list does not crash
  immediately, but causes the *next* frame's `sceGuSync` to hang
  waiting for a GE that's mid-transition. The fix is to only reinit
  GU on the error path (where a WiFi dialog actually ran). General
  rule: only call `reinit_gu_frame()` if a PSP utility dialog
  (OSK / connect / save) actually took over GU rendering.
- **`mark_radio_starting()`** — `io_poll`'s `RadioConnected` handler
  pre-sets `RADIO_STREAMING` / `RADIO_BUFFERING` atomics in addition
  to `radio.status = Buffering`. Without that, the main loop's
  `if Buffering && !is_radio_streaming → Stopped` reset can fire
  before the audio thread picks up the `RadioStreamFromFd` command,
  bouncing the UI back to the station list while audio is still
  spinning up.

## PSP Constraints (general)

- Manual byte loops needed for memcpy / memset (LLVM recursion on
  MIPS).
- Textures must be power-of-2, 16-byte aligned.
- VRAM stride = 512 px (for 480 px display).
- Uncached memory: `ptr | 0x4000_0000` (or use `psp::cache` types).
- Module declaration: `psp::module_kernel!()` for kernel mode.
- ME core: no syscalls, no cached memory, no heap — pure integer /
  float math only.

## Related docs

- [`psp-plugin.md`](psp-plugin.md) — kernel-mode PRX.
- [`adr/004-psp-two-binary-architecture.md`](adr/004-psp-two-binary-architecture.md)
  — ADR.
- [`psp-me-driver-map.md`](psp-me-driver-map.md),
  [`psp-me-firmware-analysis.md`](psp-me-firmware-analysis.md),
  [`psp-me-rpc-api.md`](psp-me-rpc-api.md) — ME driver deep dives.
- Archived video-decode research (superseded by the NAL-direct path):
  [`psp-video-decode-plan.md`](archive/psp-video-decode-plan.md),
  [`psp-me-direct-plan.md`](archive/psp-me-direct-plan.md),
  [`psp-me-decode-next-steps.md`](archive/psp-me-decode-next-steps.md),
  [`psp-child-module-investigation.md`](archive/psp-child-module-investigation.md).
- [`psp-usb-hardware-reference.md`](psp-usb-hardware-reference.md),
  [`psp-usb-vbus-findings.md`](psp-usb-vbus-findings.md) — USB host
  mode experiments.
- [`scripts/psp-scenarios.md`](../scripts/psp-scenarios.md) — test
  scenarios.
- [`video-streaming.md`](video-streaming.md) — desktop counterpart.
