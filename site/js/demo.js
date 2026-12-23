// OASIS_OS live demo chrome: skin picker, controls card, full-screen
// toggle, boot indicator. The WASM itself is booted by index.js (copied from
// www/index.js), which sets window.__oasisReady once the shell is running,
// or window.__oasisBootError (+ an "oasis:boot-error" event) if it failed, or
// window.__oasisCrash (+ an "oasis:crash" event) if it stopped later.
(function () {
  "use strict";

  // What a first visit without ?skin= boots (oasis-backend-wasm
  // DEFAULT_SKIN). Later ones may boot the skin picked in the Settings app;
  // syncPicker shows whichever it is once the shell runs.
  var DEFAULT_SKIN = "xp";
  // localStorage keys: the shell's saved files and settings
  // (oasis-backend-wasm persist.rs), a copy of ones it could not read, and
  // "has seen the controls card".
  var STATE_KEY = "oasis-os.state";
  var UNREADABLE_KEY = "oasis-os.state.unreadable";
  var SEEN_KEY = "oasis-os.controls-seen";

  // Storage may be missing or refuse (private windows, blocked cookies).
  function stored(key) {
    try { return window.localStorage.getItem(key); } catch (e) { return null; }
  }
  function store(key, value) {
    try {
      if (value === null) window.localStorage.removeItem(key);
      else window.localStorage.setItem(key, value);
    } catch (e) { /* nothing to remember it in */ }
  }

  var params = new URLSearchParams(window.location.search);
  var select = document.getElementById("skin-select");
  function pick(name) {
    var known = !!select &&
      Array.prototype.some.call(select.options, function (o) { return o.value === name; });
    if (known) select.value = name;
    return known;
  }
  // The skin changed inside the shell (Settings, the "skin" command): the
  // picker follows, and so does the address, or a reload would undo it.
  window.addEventListener("oasis:skin", function (e) {
    if (!pick(e.detail)) return;
    var url = new URL(window.location.href);
    url.searchParams.set("skin", e.detail);
    window.history.replaceState(null, "", url.toString());
  });
  if (select) {
    var want = params.get("skin") || DEFAULT_SKIN;
    pick(want);
    select.addEventListener("change", function () {
      var url = new URL(window.location.href);
      url.searchParams.set("skin", select.value);
      window.location.href = url.toString();
    });
  }
  var sub = document.getElementById("boot-sub");
  if (sub && select && select.selectedIndex >= 0) {
    sub.textContent = "Loading the WebAssembly build · " +
      select.options[select.selectedIndex].text + " skin";
  }

  // Full screen: the stage (#container) so the canvas re-fits to the screen
  // and the web-page overlay index.js attaches there comes along.
  var fsBtn = document.getElementById("fullscreen-btn");
  var stage = document.getElementById("container");
  if (fsBtn && stage && document.fullscreenEnabled && stage.requestFullscreen) {
    fsBtn.hidden = false;
    fsBtn.addEventListener("click", function () {
      if (document.fullscreenElement) document.exitFullscreen();
      else stage.requestFullscreen().catch(function () { /* denied: stay windowed */ });
    });
    document.addEventListener("fullscreenchange", function () {
      var on = !!document.fullscreenElement;
      fsBtn.setAttribute("aria-label", on ? "Exit full screen" : "Full screen");
      fsBtn.classList.toggle("is-on", on);
      var canvas = document.getElementById("oasis");
      if (canvas) canvas.focus();
    });
  }

  // Controls card: dismissible, re-openable. Where it lies over the canvas
  // it goes away as soon as the shell is used, or after a while when nobody
  // is reading it; on a phone held upright it sits below and stays. Once
  // gone it does not come back on later visits by itself.
  var card = document.getElementById("instructions");
  var dismiss = document.getElementById("dismiss-btn");
  var help = document.getElementById("help-btn");
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  var autoHide = null;

  function coversShell() {
    var shell = document.getElementById("oasis");
    return !!card && !!shell &&
      card.getBoundingClientRect().top < shell.getBoundingClientRect().bottom;
  }
  function hideCard(focusCanvas) {
    if (!card || card.hidden) return;
    clearTimeout(autoHide);
    store(SEEN_KEY, "1");
    var done = function () {
      card.hidden = true;
      card.classList.remove("is-leaving");
      if (help) help.setAttribute("aria-expanded", "false");
    };
    if (reduceMotion) done();
    else { card.classList.add("is-leaving"); setTimeout(done, 300); }
    if (focusCanvas) {
      var canvas = document.getElementById("oasis");
      if (canvas) canvas.focus();
    }
  }
  function showCard() {
    if (!card) return;
    card.hidden = false;
    if (help) help.setAttribute("aria-expanded", "true");
    if (dismiss) dismiss.focus();
  }
  if (dismiss) dismiss.addEventListener("click", function () { hideCard(true); });
  if (help) {
    help.addEventListener("click", function () {
      if (card && card.hidden) showCard(); else hideCard(true);
    });
  }
  if (card) {
    if (stored(SEEN_KEY)) {
      card.hidden = true;
      if (help) help.setAttribute("aria-expanded", "false");
    } else {
      autoHide = setTimeout(function () { if (coversShell()) hideCard(false); }, 15000);
      ["pointerenter", "focusin"].forEach(function (kind) {
        card.addEventListener(kind, function () { clearTimeout(autoHide); });
      });
    }
    var shell = document.getElementById("oasis");
    if (shell) {
      ["pointerdown", "keydown"].forEach(function (kind) {
        shell.addEventListener(kind, function () { if (coversShell()) hideCard(false); });
      });
    }
    card.addEventListener("click", function (e) {
      if (!e.target.closest("a, button")) hideCard(true);
    });
    card.addEventListener("keydown", function (e) {
      if (e.key === "Escape") { e.stopPropagation(); hideCard(true); }
    });
  }

  // "Things to try": open the app in the running shell; before it runs, as
  // soon as it does (the poll below).
  var wanted = null;
  function openWanted() {
    if (!wanted || !window.__oasis) return;
    window.__oasis.launch_app(wanted);
    wanted = null;
  }
  Array.prototype.forEach.call(document.querySelectorAll("[data-app]"), function (link) {
    link.addEventListener("click", function (e) {
      if (e.ctrlKey || e.metaKey || e.shiftKey) return; // a new tab or window
      e.preventDefault();
      wanted = link.getAttribute("data-app");
      openWanted();
      if (coversShell()) hideCard(true);
      else document.getElementById("oasis").focus();
    });
  });

  // Forget the files and settings the shell saved in this browser.
  function reset() {
    if (window.__oasis) window.__oasis.reset_saved_state();
    store(STATE_KEY, null);
    store(UNREADABLE_KEY, null);
    window.location.reload();
  }
  var resetBtn = document.getElementById("reset-btn");
  if (resetBtn) {
    resetBtn.addEventListener("click", function () {
      if (window.confirm("Delete the files and settings you made in this demo?")) reset();
    });
  }

  // Boot indicator: hidden once index.js reports the shell is running.
  // If the WASM build is missing (index.js or pkg/ 404 — e.g. site/ served
  // without running scripts/build-wasm.sh) or the browser lacks WebAssembly,
  // the indicator turns into a fallback card instead of spinning forever.
  var boot = document.getElementById("boot");
  var failed = null; // null, or why the demo could not start

  function fail(kind) {
    var crash = kind === "crash";
    if (failed && !crash && !(failed === "slow" && kind === "error")) return;
    if ((window.__oasisReady && !crash) || !boot) return;
    failed = kind;
    clearTimeout(autoHide);
    if (card) card.hidden = true;
    if (help) help.setAttribute("aria-expanded", "false");
    var brand = document.querySelector(".demo-bar .brand");
    var homeHref = brand ? brand.getAttribute("href") : "../";
    var detail = window.__oasisBootError;
    var why = crash
      ? "The shell ran into an error and stopped. Reload to start it again: the files and " +
        "settings it saved are kept, changes not saved in an app are lost."
      : kind === "error"
      ? "The shell failed to start: <code>" +
        String((detail && detail.message) || detail || "unknown error")
          .replace(/&/g, "&amp;").replace(/</g, "&lt;").slice(0, 200) +
        "</code>. Reloading usually helps; if it keeps happening, the browser console " +
        "has the details."
      : kind === "nowasm"
      ? "This browser does not support WebAssembly, which the demo needs. Any current " +
        "Chrome, Edge, Firefox or Safari will run it."
      : kind === "slow"
        ? "The shell has not started after 30 seconds. A slow connection or a blocked " +
          "download can cause this; reloading usually helps."
        : "The WebAssembly build is not present on this server. The public site builds it " +
          "on deploy; locally, run <code>./scripts/build-wasm.sh</code> and open " +
          "<code>/www/</code> from the repository root.";
    boot.className = "boot is-failed";
    boot.innerHTML =
      '<div class="boot__card">' +
      '<p class="boot__code">' + (kind === "slow" ? "Still booting" : crash ? "Shell stopped" : kind === "error"
        ? "Boot failed" : "Demo unavailable") + "</p>" +
      '<p class="boot__why">' + why + "</p>" +
      '<div class="boot__actions">' +
      (kind === "slow" || kind === "error" || crash
        ? '<button type="button" class="btn btn--primary btn--sm" id="boot-reload">Reload</button>'
        : "") +
      ((kind === "error" || crash) && stored(STATE_KEY)
        ? '<button type="button" class="btn btn--ghost btn--sm" id="boot-reset">Reset saved files</button>'
        : "") +
      '<a class="btn btn--' + (kind === "slow" || kind === "error" || crash ? "ghost" : "primary") + ' btn--sm" href="' +
      homeHref + '">Watch the video tour</a>' +
      '<a class="btn btn--ghost btn--sm" href="https://github.com/AndrewAltimit/oasis-os/blob/main/docs/wasm-backend.md">Build notes</a>' +
      "</div></div>";
    var reload = document.getElementById("boot-reload");
    if (reload) reload.addEventListener("click", function () { window.location.reload(); });
    if (reload && crash) reload.focus();
    var bootReset = document.getElementById("boot-reset");
    if (bootReset) bootReset.addEventListener("click", reset);
  }

  if (typeof WebAssembly !== "object") fail("nowasm");
  if (window.__oasisBootError) fail("error");
  window.addEventListener("oasis:boot-error", function () { fail("error"); });
  window.addEventListener("oasis:crash", function () { fail("crash"); });
  // index.js (and the pkg/ module it imports) fire "error" on the <script>
  // element when they cannot be fetched.
  Array.prototype.forEach.call(document.querySelectorAll('script[type="module"]'), function (s) {
    s.addEventListener("error", function () { fail("missing"); });
  });

  if (boot) {
    var started = Date.now();
    (function poll() {
      if (window.__oasisReady) {
        boot.classList.add("is-done");
        pick(window.__oasis.skin_name());
        openWanted();
        // A late start after the "slow" card still wins.
        if (failed) boot.innerHTML = "";
        return;
      }
      if (failed && failed !== "slow") return; // nothing left to wait for
      var waited = Date.now() - started;
      if (waited > 12000 && !boot.classList.contains("is-slow")) {
        boot.classList.add("is-slow");
        if (sub) sub.textContent = "Still loading — the first visit downloads the whole OS";
      }
      if (waited > 30000) fail("slow");
      setTimeout(poll, 150);
    })();
  }
})();
