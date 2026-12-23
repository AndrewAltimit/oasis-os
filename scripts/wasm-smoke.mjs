#!/usr/bin/env node
// Browser smoke test for the WASM build: boots every skin in headless
// Chrome / Chromium and clicks every desktop icon with real mouse input,
// checking that the app drawn there is the one that opens. Then checks how
// the page sizes, sharpens and redraws the canvas.
//
//   ./scripts/build-wasm.sh --release && node scripts/wasm-smoke.mjs
//
// Options: --skins a,b   only these skins
//          --shots DIR   save a screenshot of each booted skin
//          --jobs N      pages at a time (default 4)
// CHROME=/path/to/chrome overrides the browser lookup. Needs Node 22+
// (built-in WebSocket); no npm packages.

import { spawn } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(import.meta.url), "../..");
const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : undefined;
};
const JOBS = Number(arg("jobs") ?? 4);
const SHOTS = arg("shots");
const SKINS = arg("skins")?.split(",") ??
  readdirSync(join(ROOT, "skins")).filter((s) => existsSync(join(ROOT, "skins", s, "skin.toml")));
// An odd size, so the canvas is letterboxed and scaled by a fraction.
const VIEW = { width: 1337, height: 871 };

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function findChrome() {
  const found = [
    process.env.CHROME,
    "/usr/bin/google-chrome", "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium", "/usr/bin/chromium-browser",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "C:/Program Files/Google/Chrome/Application/chrome.exe",
    "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  ].find((p) => p && existsSync(p));
  if (!found) throw new Error("no Chrome / Chromium found; set CHROME=/path/to/chrome");
  return found;
}

const MIME = {
  ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json",
  ".wasm": "application/wasm", ".svg": "image/svg+xml", ".png": "image/png",
};

function serve() {
  const server = createServer((req, res) => {
    const path = resolve(ROOT, "." + decodeURIComponent(new URL(req.url, "http://x").pathname));
    const file = path.startsWith(ROOT + sep) && existsSync(path) && statSync(path).isDirectory()
      ? join(path, "index.html") : path;
    if (!file.startsWith(ROOT + sep) || !existsSync(file)) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": MIME[extname(file)] ?? "application/octet-stream" });
    createReadStream(file).pipe(res);
  });
  return new Promise((ok) => server.listen(0, "127.0.0.1", () => ok(server)));
}

/** A DevTools-protocol connection; `send` targets one page's session. */
async function connect(url) {
  const ws = new WebSocket(url);
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = () => no(new Error("DevTools connection failed")); });
  let id = 0;
  const pending = new Map();
  const listeners = [];
  ws.onmessage = ({ data }) => {
    const msg = JSON.parse(data);
    if (!msg.id) return listeners.forEach((f) => f(msg));
    const { ok, no, method } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) no(new Error(`${method}: ${msg.error.message}`)); else ok(msg.result);
  };
  return {
    on: (f) => listeners.push(f),
    send: (method, params = {}, sessionId) => new Promise((ok, no) => {
      pending.set(++id, { ok, no, method });
      ws.send(JSON.stringify({ id, method, params, sessionId }));
    }),
  };
}

async function testSkin(cdp, base, skin) {
  const { targetId } = await cdp.send("Target.createTarget", { url: "about:blank", newWindow: true, ...VIEW });
  const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
  const send = (method, params) => cdp.send(method, params, sessionId);
  const errors = [];
  cdp.on((m) => {
    if (m.sessionId !== sessionId) return;
    if (m.method === "Runtime.exceptionThrown") {
      const d = m.params.exceptionDetails;
      errors.push(`uncaught: ${d.exception?.description ?? d.text}`);
    }
    if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
      errors.push(`console.error: ${m.params.args.map((a) => a.value ?? a.description).join(" ").slice(0, 400)}`);
    }
  });
  const evaluate = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  const state = async () => JSON.parse(await evaluate("window.__oasis.ui_state()"));
  const waitFor = async (what, test, ms = 5000) => {
    const end = Date.now() + ms;
    for (;;) {
      const value = await test();
      if (value) return value;
      if (Date.now() > end) throw new Error(`timed out: ${what}${errors.length ? `; ${errors[0]}` : ""}`);
      await sleep(15);
    }
  };
  // Canvas pixels to page pixels, measured from the page itself.
  const click = async (x, y) => {
    const r = await evaluate(`(() => {
      const c = document.getElementById("oasis"), b = c.getBoundingClientRect();
      return [b.left, b.top, b.width, b.height];
    })()`);
    const [w, h] = size;
    const at = { x: r[0] + (x + 0.5) * r[2] / w, y: r[1] + (y + 0.5) * r[3] / h };
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at });
    await send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, ...at });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, ...at });
  };
  const middle = ([x, y, w, h]) => [x + Math.floor(w / 2), y + Math.floor(h / 2)];

  let size;
  let opened = 0;
  try {
    await send("Runtime.enable");
    await send("Page.enable");
    await send("Emulation.setDeviceMetricsOverride", { ...VIEW, deviceScaleFactor: 1, mobile: false });
    await send("Page.navigate", { url: `${base}/www/index.html?skin=${skin}` });
    await waitFor("boot", () => evaluate("!!window.__oasisReady || (window.__oasisBootError && 'failed')"), 30000);
    const boot = await evaluate("window.__oasisBootError ? String(window.__oasisBootError) : ''");
    if (boot) throw new Error(`boot failed: ${boot}`);
    // The controls card covers part of the screen until it is dismissed.
    await evaluate("document.getElementById('dismiss-btn')?.click()");
    await waitFor("controls card", () => evaluate("document.getElementById('instructions')?.hidden ?? true"));
    size = (await state()).size;
    if (SHOTS) {
      await sleep(600);
      const { data } = await send("Page.captureScreenshot", { format: "png" });
      writeFileSync(join(SHOTS, `${skin}.png`), Buffer.from(data, "base64"));
    }

    for (const { title, rect } of (await state()).icons) {
      await click(...middle(rect));
      const now = await waitFor(`a click on "${title}" opened nothing`, async () => {
        const s = await state();
        return (s.windows.length || s.mode === "Terminal") && s;
      }).catch((e) => { errors.push(e.message); return null; });
      if (!now) continue;
      opened += 1;
      if (now.mode === "Terminal") {
        if (title !== "Terminal") errors.push(`a click on "${title}" opened the terminal`);
        await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape" });
        await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape" });
        await waitFor("Escape leaves the terminal", async () => (await state()).mode === "Dashboard");
        continue;
      }
      const win = now.windows.at(-1);
      if (win.title !== title) errors.push(`a click on "${title}" opened "${win.title}"`);
      if (!win.close) throw new Error(`"${win.title}" has no close button`);
      await click(...middle(win.close));
      await waitFor(`the close button of "${win.title}"`, async () => !(await state()).windows.length);
    }
  } catch (e) {
    errors.push(e.message);
  }
  await cdp.send("Target.closeTarget", { targetId });
  return { opened, errors };
}

/**
 * The canvas has one pixel per device pixel and sits on whole ones at any
 * window size and density, the API keeps talking in screen pixels, and an
 * idle desktop is not redrawn.
 */
async function testDisplay(cdp, base) {
  const { targetId } = await cdp.send("Target.createTarget", { url: "about:blank", newWindow: true, ...VIEW });
  const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
  const send = (method, params) => cdp.send(method, params, sessionId);
  const evaluate = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  const resize = (width, height, deviceScaleFactor) =>
    send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: false });
  const errors = [];
  const check = (ok, what) => { if (!ok) errors.push(what); };
  try {
    await resize(1337, 871, 1);
    await send("Page.navigate", { url: `${base}/www/index.html?skin=classic` });
    for (let i = 0; i < 600 && !(await evaluate("!!window.__oasisReady")); i++) await sleep(50);
    for (const [w, h, dpr] of [[1337, 871, 1], [1280, 800, 1.5], [1440, 900, 2], [400, 700, 1]]) {
      await resize(w, h, dpr);
      await sleep(400);
      const at = `${w}x${h} @${dpr}`;
      const m = await evaluate(`(() => {
        const c = document.getElementById("oasis"), o = window.__oasis;
        const b = c.getBoundingClientRect(), s = document.getElementById("container").getBoundingClientRect();
        return { dpr: devicePixelRatio, buffer: [c.width, c.height], box: [b.left, b.top, b.width, b.height],
          stage: [s.width, s.height], screen: [o.screen_width(), o.screen_height()], read: o.read_pixels().length };
      })()`);
      const shown = [m.box[2] * m.dpr, m.box[3] * m.dpr];
      check(shown[0] <= m.stage[0] * m.dpr + 1 && shown[1] <= m.stage[1] * m.dpr + 1, `${at}: larger than its stage`);
      // Shrunk below the skin's resolution, the buffer keeps that instead.
      const want = shown[0] < m.screen[0] ? m.screen : shown;
      check(want.every((v, i) => Math.abs(v - m.buffer[i]) < 0.1), `${at}: ${m.buffer} pixels shown on ${shown}`);
      const off = [0, 1].map((i) => Math.abs(m.box[i] * m.dpr - Math.round(m.box[i] * m.dpr)));
      check(Math.max(...off) < 0.05, `${at}: not on whole device pixels (${m.box})`);
      check(m.read === m.screen[0] * m.screen[1] * 4, `${at}: read_pixels() returned ${m.read} bytes`);
    }
    const frames = await evaluate(`(async () => {
      const proto = CanvasRenderingContext2D.prototype, fill = proto.fillRect;
      let drew = false, drawn = 0, ticks = 0;
      proto.fillRect = function (...a) { drew = true; return fill.apply(this, a); };
      const o = window.__oasis, tick = o.tick;
      o.tick = (dt) => { drew = false; tick.call(o, dt); drawn += drew; ticks += 1; };
      await new Promise((r) => setTimeout(r, 1500));
      proto.fillRect = fill;
      delete o.tick;
      return { drawn, ticks };
    })()`);
    check(frames.drawn >= 1 && frames.drawn <= frames.ticks / 5,
      `an idle desktop drew ${frames.drawn} of ${frames.ticks} frames`);
  } catch (e) {
    errors.push(e.message);
  }
  await cdp.send("Target.closeTarget", { targetId });
  return errors;
}

const profile = mkdtempSync(join(tmpdir(), "oasis-smoke-"));
if (SHOTS) mkdirSync(SHOTS, { recursive: true });
const server = await serve();
const chrome = spawn(findChrome(), [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run",
  "--no-default-browser-check", "--mute-audio", "--no-sandbox", "--disable-dev-shm-usage",
  "--disable-background-timer-throttling", "--disable-renderer-backgrounding",
  "--disable-backgrounding-occluded-windows", "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });

let failed = 0;
let displayFailed = false;
try {
  const url = await new Promise((ok, no) => {
    let log = "";
    chrome.stderr.on("data", (d) => {
      log += d;
      const m = log.match(/DevTools listening on (ws:\S+)/);
      if (m) ok(m[1]);
    });
    chrome.on("exit", () => no(new Error(`the browser exited:\n${log}`)));
    setTimeout(() => no(new Error(`the browser did not start:\n${log}`)), 20000).unref();
  });
  const cdp = await connect(url);
  const base = `http://127.0.0.1:${server.address().port}`;
  const queue = [...SKINS];
  await Promise.all(Array.from({ length: JOBS }, async () => {
    for (let skin; (skin = queue.shift());) {
      const { opened, errors } = await testSkin(cdp, base, skin);
      console.log(`${errors.length ? "FAIL" : "ok  "} ${skin}: ${opened} icons opened their app`);
      errors.slice(0, 8).forEach((e) => console.log(`       ${e}`));
      failed += errors.length > 0;
    }
  }));
  const errors = await testDisplay(cdp, base);
  console.log(`${errors.length ? "FAIL" : "ok  "} canvas size, density and idle frames`);
  errors.forEach((e) => console.log(`       ${e}`));
  if (errors.length) displayFailed = true;
} finally {
  chrome.removeAllListeners("exit");
  const gone = new Promise((r) => chrome.on("exit", r));
  chrome.kill();
  await Promise.race([gone, sleep(3000)]);
  server.close();
  // Windows may hold the profile's files a moment longer.
  try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch { /* temp dir */ }
}
console.log(failed ? `${failed} of ${SKINS.length} skins failed` : `all ${SKINS.length} skins passed`);
process.exit(failed || displayFailed ? 1 : 0);
