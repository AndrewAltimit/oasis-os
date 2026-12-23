// OASIS_OS WASM bootstrap
//
// Loads the wasm-pack output and runs the main loop via requestAnimationFrame.

import init, { OasisWasm } from "../pkg/oasis_backend_wasm.js";

let oasis = null;
// Set once a call into the shell panicked: see `stop`.
let crashed = false;

// -----------------------------------------------------------------------
// Canvas sizing
//
// The canvas keeps the skin's aspect ratio and is letterboxed inside
// #container (which centers it). Its buffer has one pixel per *device*
// pixel: the shell draws at that density (set_display_scale), so nothing is
// enlarged by the browser. Its box is a whole number of device pixels and is
// moved onto whole ones, or every pixel would be smeared across two.
// -----------------------------------------------------------------------

// Device pixels per screen pixel, given what would exactly fit. A whole
// number keeps pixel art perfectly even, so take it when that costs at most
// a tenth of the size.
function pickScale(fit) {
  const whole = Math.floor(fit);
  return fit - whole <= fit * 0.1 ? whole : fit;
}

function fitCanvas() {
  const canvas = document.getElementById("oasis");
  const container = document.getElementById("container");
  if (!canvas || !container) return;

  // The skin's resolution; before the boot, the placeholder in the page.
  const w = oasis && !crashed ? oasis.screen_width() : canvas.width;
  const h = oasis && !crashed ? oasis.screen_height() : canvas.height;
  const dpr = window.devicePixelRatio || 1;
  const availW = Math.floor(container.clientWidth * dpr);
  const availH = Math.floor(container.clientHeight * dpr);
  if (!w || !h || !availW || !availH) return;

  const scale = pickScale(Math.min(availW / w, availH / h));
  canvas.style.width = Math.round(w * scale) / dpr + "px";
  canvas.style.height = Math.round(h * scale) / dpr + "px";
  // Smaller than the skin's resolution the browser has to shrink it, which
  // needs smoothing: dropping pixels would eat strokes of the text.
  canvas.style.imageRendering = scale < 1 ? "auto" : "";

  canvas.style.left = canvas.style.top = "0px";
  const box = canvas.getBoundingClientRect();
  const nudge = (v) => Math.round(v * dpr) / dpr - v + "px";
  canvas.style.left = nudge(box.left);
  canvas.style.top = nudge(box.top);

  if (oasis && !crashed) oasis.set_display_scale(scale);
}

// Re-fit whenever the stage changes size: window resizes, but also the
// demo bar wrapping once its web font loads, or the controls card
// toggling — none of which fire a window "resize".
function watchCanvasFit() {
  window.addEventListener("resize", fitCanvas);
  // A window dragged to a screen of another density may keep its size.
  const watchDensity = () => {
    fitCanvas();
    matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`)
      .addEventListener("change", watchDensity, { once: true });
  };
  watchDensity();
  const container = document.getElementById("container");
  if (container && typeof ResizeObserver === "function") {
    new ResizeObserver(fitCanvas).observe(container);
  }
}

// -----------------------------------------------------------------------
// Boot
// -----------------------------------------------------------------------

async function boot() {
  // Sizes the canvas immediately, so it fills the viewport during the WASM
  // download instead of appearing at its small intrinsic resolution.
  watchCanvasFit();

  await init();

  const params = new URLSearchParams(window.location.search);
  const skinParam = params.get("skin");
  const appParam = params.get("app");
  oasis = new OasisWasm("oasis", skinParam || undefined);

  // Expose instance globally for automated tests (e.g. Playwright).
  window.__oasis = oasis;
  window.__oasisReady = true;

  // Fit the skin's resolution, and draw at the density that gives.
  fitCanvas();

  // Auto-launch an app if ?app= is specified (e.g. ?app=TV+Guide).
  if (appParam) {
    oasis.launch_app(appParam);
  }

  // Focus canvas for keyboard input.
  const canvas = document.getElementById("oasis");
  if (canvas) canvas.focus();

  // The shell saves files and settings every couple of seconds; these are
  // the last chances before the page goes away (a phone may never send
  // pagehide for a tab it drops in the background).
  const save = () => { if (!crashed) oasis.save_state(); };
  window.addEventListener("pagehide", save);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") save();
  });

  // An unsaved drawing or text is gone with the page, also when the skin
  // picker loads it again.
  window.addEventListener("beforeunload", (e) => {
    if (!crashed && oasis.has_unsaved_changes()) e.preventDefault();
  });

  requestAnimationFrame(frame);
  document.addEventListener("visibilitychange", watchVisibility);
  watchVisibility();
}

// -----------------------------------------------------------------------
// Main loop
// -----------------------------------------------------------------------

// The shell's animations advance one step per tick and are timed for 60 a
// second, so a 144 Hz screen must not tick 144 times.
const TICK_MS = 1000 / 60;
let lastTick = 0;
let nextTick = 0;

// A Rust panic leaves the shell's memory half changed. Running on would only
// fail again every frame, and saving could replace good files with bad ones:
// stop for good and let the page offer to reload (site/js/demo.js).
function stop(err) {
  crashed = true;
  clearInterval(hiddenTimer);
  console.error("OASIS_OS stopped:", err);
  window.__oasisCrash = err;
  window.dispatchEvent(new CustomEvent("oasis:crash", { detail: err }));
}

function guarded(run) {
  if (crashed) return;
  try {
    run();
  } catch (err) {
    stop(err);
  }
}

function frame(now) {
  if (crashed) return;
  requestAnimationFrame(frame);
  // Half a millisecond of slack: 60 Hz frames arrive slightly early or late.
  if (now < nextTick - 0.5) return;
  // Keep the average at 60, but do not catch up after a pause.
  nextTick = Math.max(nextTick + TICK_MS, now);
  const dt = lastTick ? (now - lastTick) / 1000 : 0;
  lastTick = now;
  guarded(() => oasis.tick(dt));
}

// A hidden page gets no animation frames. Drawing for nobody can stop, but
// the radio must still move on to its next track.
let hiddenTimer = 0;

function watchVisibility() {
  clearInterval(hiddenTimer);
  if (document.hidden && !crashed) {
    hiddenTimer = setInterval(() => guarded(() => oasis.tick_hidden()), 1000);
  } else {
    // The time away does not count: games would run it all at once.
    lastTick = 0;
  }
}

// -----------------------------------------------------------------------
// Start
// -----------------------------------------------------------------------

boot().catch((err) => {
  console.error("OASIS_OS boot failed:", err);
  // The demo page chrome (site/js/demo.js) shows an error card instead of
  // waiting for its slow-boot timeout.
  window.__oasisBootError = err;
  window.dispatchEvent(new CustomEvent("oasis:boot-error", { detail: err }));
});
