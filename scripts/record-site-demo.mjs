#!/usr/bin/env node
// Record the home page's video (site/img/demo.mp4 + demo-poster.jpg) from the
// web build: headless Chrome is driven through SCRIPT below, one 1/30 s step
// at a time on a clock of our own, so the result is smooth however slow the
// machine is.
//
//   ./scripts/build-wasm.sh --release && node scripts/record-site-demo.mjs
//
// Options: --out DIR     where to write (default site/img)
//          --frames DIR  keep the PNG frames there
// Needs Node 22+, Chrome / Chromium (CHROME=/path overrides) and ffmpeg.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(import.meta.url), "../..");
const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : undefined;
};
const OUT = resolve(arg("out") ?? join(ROOT, "site/img"));
const FPS = 30;
const [W, H] = [1024, 768];
const TMP = mkdtempSync(join(tmpdir(), "oasis-record-"));
const FRAMES = resolve(arg("frames") ?? join(TMP, "frames"));
mkdirSync(FRAMES, { recursive: true });

const CHROME = [
  process.env.CHROME, "/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
].find((p) => p && existsSync(p));
if (!CHROME) throw new Error("no Chrome / Chromium found; set CHROME=/path/to/chrome");

const MIME = {
  ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
};
const server = createServer((req, res) => {
  const file = resolve(ROOT, "." + decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!file.startsWith(ROOT + sep) || !existsSync(file)) return res.writeHead(404).end();
  res.writeHead(200, { "content-type": MIME[extname(file)] ?? "application/octet-stream" });
  res.end(readFileSync(file));
});
await new Promise((ok) => server.listen(0, "127.0.0.1", ok));

const chrome = spawn(CHROME, [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${join(TMP, "profile")}`,
  "--no-first-run", "--mute-audio", "--lang=en-US", "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });
const ws = new WebSocket(await new Promise((ok) => {
  let log = "";
  chrome.stderr.on("data", (d) => {
    const url = (log += d).match(/ws:\/\/\S+/);
    if (url) ok(url[0]);
  });
}));
await new Promise((ok) => { ws.onopen = ok; });
const pending = new Map();
ws.onmessage = ({ data }) => {
  const m = JSON.parse(data);
  if (!m.id) return;
  const { ok, no } = pending.get(m.id);
  pending.delete(m.id);
  if (m.error) no(new Error(m.error.message)); else ok(m.result);
};
let lastId = 0;
let session;
const send = (method, params = {}) => new Promise((ok, no) => {
  pending.set(++lastId, { ok, no });
  ws.send(JSON.stringify({ id: lastId, method, params, sessionId: session }));
});
const evaluate = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) {
    throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  }
  return r.result.value;
};

const { targetId } = await send("Target.createTarget", { url: "about:blank" });
({ sessionId: session } = await send("Target.attachToTarget", { targetId, flatten: true }));
await send("Page.enable");
await send("Emulation.setLocaleOverride", { locale: "en-US" });
await send("Emulation.setDeviceMetricsOverride",
  { width: W, height: H, deviceScaleFactor: 1, mobile: false });
// Our clock: time and animation frames move only in __step().
await send("Page.addScriptToEvaluateOnNewDocument", { source: `(() => {
  let now = 0, queue = [];
  performance.now = () => now;
  window.requestAnimationFrame = (f) => queue.push(f);
  window.__step = (ms) => {
    now += ms;
    const due = queue; queue = [];
    due.forEach((f) => f(now));
  };
  addEventListener("DOMContentLoaded", () => {
    const style = document.createElement("style");
    style.textContent = ".demo-bar, .boot, .instructions { display: none !important }";
    document.head.append(style);
  });
})()` });
const { port } = server.address();
await send("Page.navigate", { url: `http://127.0.0.1:${port}/www/index.html?skin=xp` });
while (!await evaluate("!!window.__oasisReady").catch(() => false)) {
  await new Promise((r) => setTimeout(r, 50));
}

// ---------------------------------------------------------------- driving

let count = 0;
let pointer = [620, 470];

/** One frame of video. */
async function step() {
  const png = await evaluate(`(() => {
    for (let i = 0; i < 2; i++) window.__step(1000 / ${FPS * 2});
    const shell = document.getElementById("oasis");
    const c = document.createElement("canvas");
    [c.width, c.height] = [${W}, ${H}];
    c.getContext("2d").drawImage(shell, 0, 0, ${W}, ${H});
    return c.toDataURL("image/png").slice(22);
  })()`);
  writeFileSync(join(FRAMES, `${String(count++).padStart(5, "0")}.png`), Buffer.from(png, "base64"));
}
const wait = async (seconds) => { for (let i = 0; i < seconds * FPS; i++) await step(); };
const state = async () => JSON.parse(await evaluate("window.__oasis.ui_state()"));
const mouse = (type, extra = {}) =>
  send("Input.dispatchMouseEvent", { type, x: pointer[0], y: pointer[1], ...extra });

/** Glide the pointer to `to` (shell pixels: the canvas fills the page). */
async function move(to, seconds = 0.5, held = false) {
  const size = (await state()).size;
  const from = pointer;
  const end = [to[0] * W / size[0], to[1] * H / size[1]];
  const n = Math.max(1, Math.round(seconds * FPS));
  for (let i = 1; i <= n; i++) {
    const t = held ? i / n : (1 - Math.cos(Math.PI * i / n)) / 2;
    pointer = [0, 1].map((k) => from[k] + (end[k] - from[k]) * t);
    await mouse("mouseMoved", held ? { button: "left", buttons: 1 } : {});
    await step();
  }
}
const press = () => mouse("mousePressed", { button: "left", clickCount: 1 });
const release = () => mouse("mouseReleased", { button: "left", clickCount: 1 });
async function click(at, seconds) {
  await move(at, seconds);
  await press();
  await step();
  await release();
}
async function key(name, pause = 0.06) {
  const text = name.length === 1 ? { text: name } : name === "Enter" ? { text: "\r" } : {};
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: name, code: name, ...text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: name, code: name });
  await wait(pause);
}
const type = async (text) => { for (const c of text) await key(c); };
const middle = ([x, y, w, h]) => [x + w / 2, y + h / 2];
const icon = async (title) => middle((await state()).icons.find((i) => i.title === title).rect);
const active = async () => (await state()).windows.find((w) => w.active);

// ---------------------------------------------------------------- the film

await wait(0.8);

// A game of 2048.
await click(await icon("Games"));
await wait(0.6);
{
  const [x, y, w, h] = (await active()).content;
  await click([x + w * 0.4, y + h * 0.83], 0.6);
  await wait(0.5);
  for (const k of "DLDLDRDLDLDLDRDLDL") {
    await key({ D: "ArrowDown", L: "ArrowLeft", R: "ArrowRight" }[k], 0.17);
  }
  await wait(0.3);
  // Out of the way, by its title bar.
  await move([x + w * 0.4, y - 14], 0.4);
  await press();
  await move([x + w * 0.4 + 540, y + 30], 0.6, true);
  await release();
}
await wait(0.3);

// Paint, found by typing in the start menu.
await click(middle((await state()).start_button).map((v, i) => (i ? v : v + 10)), 0.6);
await wait(0.4);
for (const c of "pain") await key(c, 0.14);
await wait(0.4);
await key("Enter", 0.7);
{
  const [x, y, w, h] = (await active()).content;
  const at = (u, v) => [x + w * u, y + h * v];
  const stroke = async (points, seconds) => {
    await move(points[0], 0.25);
    await press();
    for (const p of points.slice(1)) await move(p, seconds / points.length, true);
    await release();
  };
  const arc = (cu, cv, r, a, b, n = 24) => Array.from({ length: n + 1 }, (_, i) => {
    const t = a + (b - a) * i / n;
    const [cx, cy] = at(cu, cv);
    return [cx + Math.cos(t) * r * w, cy + Math.sin(t) * r * w];
  });
  await stroke(arc(0.5, 0.5, 0.15, -Math.PI / 2, 1.5 * Math.PI), 1);
  await stroke(arc(0.5, 0.5, 0.09, 0.15 * Math.PI, 0.85 * Math.PI, 12), 0.5);
  await stroke(arc(0.45, 0.42, 0.008, 0, 2 * Math.PI, 6), 0.2);
  await stroke(arc(0.55, 0.42, 0.008, 0, 2 * Math.PI, 6), 0.2);
}
await wait(0.6);

// The terminal, and a new look from its command line.
await evaluate(`window.__oasis.launch_app("Terminal")`);
await wait(0.5);
{
  const [x, y, w] = (await active()).content;
  await move([x + w * 0.4, y - 14], 0.4);
  await press();
  await move([x + w * 0.4 + 60, y + 270], 0.6, true);
  await release();
  await wait(0.2);
}
await type("for n in 1 2 3; do echo hello $n; done");
await key("Enter", 0.8);
for (const skin of ["win95", "macos", "balatro", "xp"]) {
  await type(`skin ${skin}`);
  await key("Enter", 1.4);
}

// ---------------------------------------------------------------- encoding

const ffmpeg = (...args) => {
  const run = spawnSync("ffmpeg", ["-v", "error", "-y", ...args], { stdio: "inherit" });
  if (run.status !== 0) throw new Error("ffmpeg failed");
};
const input = ["-framerate", String(FPS), "-i", join(FRAMES, "%05d.png")];
ffmpeg(...input, "-c:v", "libx264", "-preset", "veryslow", "-crf", "24", "-pix_fmt", "yuv420p",
  "-movflags", "+faststart", join(OUT, "demo.mp4"));
// Not the very first frame: the desktop fades in.
ffmpeg("-i", join(FRAMES, "00020.png"), "-frames:v", "1", "-q:v", "5", "-update", "1",
  join(OUT, "demo-poster.jpg"));
console.log(`${count} frames, ${(count / FPS).toFixed(1)} s`);

const gone = new Promise((ok) => chrome.on("exit", ok));
chrome.kill();
await gone;
server.close();
try {
  rmSync(TMP, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
} catch { /* a temp directory */ }
process.exit();
