#!/usr/bin/env node
// Browser smoke test for the WASM build, in headless Chrome / Chromium with
// real mouse, touch and keyboard input:
//
// - every skin boots, and every desktop icon (on every page of icons) opens
//   the app drawn there;
// - the user flows in FLOWS below: start menu, terminal, touch, dragging,
//   files and settings that survive a reload, ...;
// - the canvas is sized, sharpened and redrawn as it should be.
//
//   ./scripts/build-wasm.sh --release && node scripts/wasm-smoke.mjs
//
// Options: --skins a,b   only these skins ("none" for just the flows)
//          --flows a,b   only the flows whose name contains one of these
//                        ("none" for just the skins)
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
if (process.argv.includes("--help")) {
  console.log("usage: node scripts/wasm-smoke.mjs [--skins a,b] [--flows a,b] [--shots DIR] [--jobs N]");
  process.exit(0);
}
if (!existsSync(join(ROOT, "pkg", "oasis_backend_wasm_bg.wasm"))) {
  console.error("no web build in pkg/: run ./scripts/build-wasm.sh --release first");
  process.exit(1);
}
const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : undefined;
};
const JOBS = Number(arg("jobs") ?? 4);
const SHOTS = arg("shots");
const FLOW_FILTER = arg("flows")?.split(",");
const SKINS = arg("skins")?.split(",").filter((s) => s !== "none") ??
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

/** Modifier bits of Input.dispatchKeyEvent. */
const [ALT, CTRL] = [1, 2];

const middle = ([x, y, w, h]) => [x + Math.floor(w / 2), y + Math.floor(h / 2)];

/**
 * One tab in a browser context of its own (so with its own localStorage),
 * showing the demo page. Coordinates are virtual screen pixels, as
 * `ui_state()` reports them.
 */
class Page {
  static async open(cdp, base, { touch = false } = {}) {
    const page = new Page();
    page.cdp = cdp;
    page.base = base;
    page.errors = [];
    ({ browserContextId: page.context } = await cdp.send("Target.createBrowserContext"));
    const { targetId } = await cdp.send("Target.createTarget",
      { url: "about:blank", newWindow: true, browserContextId: page.context, ...VIEW });
    ({ sessionId: page.session } = await cdp.send("Target.attachToTarget", { targetId, flatten: true }));
    cdp.on((m) => {
      if (m.sessionId !== page.session) return;
      if (m.method === "Runtime.exceptionThrown") {
        const d = m.params.exceptionDetails;
        page.errors.push(`uncaught: ${d.exception?.description ?? d.text}`);
      }
      if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
        page.errors.push(`console.error: ${m.params.args.map((a) => a.value ?? a.description).join(" ").slice(0, 400)}`);
      }
      if (m.method === "Page.javascriptDialogOpening") page.send("Page.handleJavaScriptDialog", { accept: true });
    });
    await page.send("Runtime.enable");
    await page.send("Page.enable");
    await page.send("Emulation.setDeviceMetricsOverride", { ...VIEW, deviceScaleFactor: 1, mobile: touch });
    if (touch) await page.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    return page;
  }

  close() { return this.cdp.send("Target.disposeBrowserContext", { browserContextId: this.context }); }
  send(method, params) { return this.cdp.send(method, params, this.session); }

  async eval(expression) {
    const r = await this.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  }

  async state() { return JSON.parse(await this.eval("window.__oasis.ui_state()")); }

  /** Wait until `test` (given the UI state) holds; returns what it returned. */
  async until(what, test, ms = 5000) {
    const end = Date.now() + ms;
    for (;;) {
      const state = await this.state();
      const value = await test(state);
      if (value) return value;
      if (Date.now() > end) {
        const { mode, windows, prompt } = state;
        const seen = JSON.stringify({ mode, windows: windows.map((w) => w.title), prompt });
        throw new Error(`timed out: ${what} ${seen}${this.errors.length ? `; ${this.errors[0]}` : ""}`);
      }
      await sleep(15);
    }
  }

  /** Load the page with `?skin=` (or none) and wait for the shell. */
  async boot(skin, { keepCard = false } = {}) {
    await this.eval("window.__oasisReady = false").catch(() => {});
    const url = `${this.base}/www/index.html${skin ? `?skin=${skin}` : ""}`;
    await this.send("Page.navigate", { url });
    await this.booted(keepCard);
  }

  async reload() {
    await this.eval("window.__oasisReady = false");
    await this.send("Page.reload");
    await this.booted(false);
  }

  async booted(keepCard) {
    const end = Date.now() + 30000;
    while (!await this.eval("!!window.__oasisReady || !!window.__oasisBootError").catch(() => false)) {
      if (Date.now() > end) throw new Error(`timed out: boot; ${this.errors[0] ?? "no error"}`);
      await sleep(15);
    }
    const error = await this.eval("window.__oasisBootError ? String(window.__oasisBootError) : ''");
    if (error) throw new Error(`boot failed: ${error}`);
    ({ size: this.size } = await this.state());
    if (!keepCard) {
      // The controls card covers part of the screen until it is dismissed.
      await this.eval("document.getElementById('instructions').hidden || document.getElementById('dismiss-btn').click()");
      await this.until("the controls card goes away", () => this.cardGone());
    }
  }

  cardGone() { return this.eval("document.getElementById('instructions').hidden"); }

  async shot(name) {
    if (!SHOTS) return;
    await sleep(600);
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(SHOTS, `${name}.png`), Buffer.from(data, "base64"));
  }

  /** Canvas pixels to page pixels, measured from the page itself. */
  async at(x, y) {
    const r = await this.eval(`(() => {
      const b = document.getElementById("oasis").getBoundingClientRect();
      return [b.left, b.top, b.width, b.height];
    })()`);
    const [w, h] = this.size;
    return { x: r[0] + (x + 0.5) * r[2] / w, y: r[1] + (y + 0.5) * r[3] / h };
  }

  async mouse(type, x, y, extra = {}) {
    await this.send("Input.dispatchMouseEvent", { type, ...(await this.at(x, y)), ...extra });
  }

  async click(x, y, button = "left") {
    await this.mouse("mouseMoved", x, y);
    await this.mouse("mousePressed", x, y, { button, clickCount: 1 });
    await this.mouse("mouseReleased", x, y, { button, clickCount: 1 });
  }

  /** Press at `from` and move to `to`, without letting go. */
  async grab(from, to) {
    await this.mouse("mouseMoved", ...from);
    await this.mouse("mousePressed", ...from, { button: "left", clickCount: 1 });
    for (const t of [0.3, 0.7, 1]) {
      const [x, y] = [0, 1].map((i) => Math.round(from[i] + (to[i] - from[i]) * t));
      await this.mouse("mouseMoved", x, y, { button: "left", buttons: 1 });
    }
  }

  async drag(from, to) {
    await this.grab(from, to);
    await this.mouse("mouseReleased", ...to, { button: "left", clickCount: 1 });
  }

  /** Screen pixel (x, y) as [r, g, b]. */
  async pixel(x, y) {
    return this.eval(`(() => { const o = window.__oasis;
      const at = (${Math.round(y)} * o.screen_width() + ${Math.round(x)}) * 4;
      return [...o.read_pixels().slice(at, at + 3)]; })()`);
  }

  async wheel(x, y, deltaY) {
    await this.mouse("mouseMoved", x, y);
    await this.mouse("mouseWheel", x, y, { deltaX: 0, deltaY });
  }

  async touch(type, ...points) {
    const touchPoints = await Promise.all(points.map(([x, y]) => this.at(x, y)));
    await this.send("Input.dispatchTouchEvent", { type, touchPoints });
  }

  async tap(x, y) {
    await this.touch("touchStart", [x, y]);
    await this.touch("touchEnd");
  }

  async key(key, modifiers = 0) {
    const text = key.length === 1 && !modifiers ? { text: key } : key === "Enter" ? { text: "\r" } : {};
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key, code: key, modifiers, ...text });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, modifiers });
  }

  /** Ask the shell for something the way its apps do. */
  request(path, value) {
    return this.eval(`window.__oasis.add_vfs_file("${path}", new TextEncoder().encode("${value}"))`);
  }

  /** Click `title` in the open menu. */
  async pick(title) {
    const row = await this.until(`"${title}" in the menu`, (s) => s.popup.find((r) => r.title === title));
    await this.click(row.at[0] + 4, row.at[1] + 2);
  }

  async type(text) { for (const c of text) await this.key(c); }

  /** Type a terminal command, once the terminal has the keyboard. */
  async command(line) {
    await this.type(line);
    await this.until(`"${line}" on the prompt`, (s) => s.prompt === line);
    await this.key("Enter");
    await this.until(`"${line}" runs`, (s) => s.prompt === "" && s.output.some((l) => l.includes(line)));
  }

  /** The icon of app `title`, turning pages to find it. */
  async icon(title) {
    for (let page = 0; ; page++) {
      const s = await this.state();
      const icon = s.icons.find((i) => i.title === title);
      if (icon) return icon.rect;
      if (page >= s.pages) throw new Error(`no icon "${title}"`);
      await this.click(...middle(s.dots[page]));
      await this.until(`page ${page + 1}`, (now) => now.page === page);
    }
  }

  async openApp(title) {
    await this.click(...middle(await this.icon(title)));
    return this.until(`"${title}" opens`, (s) => s.windows.find((w) => w.active && w.title === title));
  }
}

/** Every icon of `skin`, on every page, opens its app. */
async function testSkin(page, skin) {
  await page.boot(skin);
  await page.shot(skin);
  const { errors } = page;
  let opened = 0;
  let { icons, dots, pages, page: shown } = await page.state();
  for (let i = shown; i < pages && icons.length; i++) {
    if (i > shown) {
      if (!dots[i]) throw new Error(`no page dot for page ${i + 1} of ${pages}`);
      await page.click(...middle(dots[i]));
      ({ icons } = await page.until(`page dot ${i + 1}`, (s) => s.page === i && s));
    }
    for (const { title, rect } of icons) {
      await page.click(...middle(rect));
      const now = await page.until(`a click on "${title}" opened nothing`,
        (s) => (s.windows.length || s.mode === "Terminal") && s)
        .catch((e) => { errors.push(e.message); return null; });
      if (!now) continue;
      opened += 1;
      if (now.mode === "Terminal") {
        if (title !== "Terminal") errors.push(`a click on "${title}" opened the terminal`);
        await page.key("Escape");
        await page.until("Escape leaves the terminal", (s) => s.mode === "Dashboard");
        continue;
      }
      const win = now.windows.at(-1);
      if (win.title !== title) errors.push(`a click on "${title}" opened "${win.title}"`);
      if (!win.close) throw new Error(`"${win.title}" has no close button`);
      await page.click(...middle(win.close));
      await page.until(`the close button of "${win.title}"`, (s) => !s.windows.length);
    }
  }
  return `${opened} icons opened their app`;
}

function check(ok, what) { if (!ok) throw new Error(what); }

const FLOWS = {
  /** The card lies over the canvas: using the shell removes it, for good. */
  async "controls card"(page) {
    await page.boot("classic", { keepCard: true });
    check(!await page.cardGone(), "a first visit shows the card");
    await page.click(400, 60);
    await page.until("a press on the shell dismisses the card", () => page.cardGone());
    await page.boot("xp", { keepCard: true });
    check(await page.cardGone(), "the card came back after picking a skin");
    // Its "things to try" open apps in the running shell, not on a new page.
    await page.eval("document.getElementById('help-btn').click()");
    for (const title of await page.eval(
      "[...document.querySelectorAll('[data-app]')].map((a) => a.dataset.app)")) {
      await page.eval(`document.querySelector('[data-app="${title}"]').click()`);
      const shown = title === "Internet Radio" ? "Radio" : title;
      await page.until(`"${title}" opens from the card`,
        (s) => s.windows.find((w) => w.active && w.title === shown));
    }
    await page.until("trying something puts the card away", () => page.cardGone());
    // ?app= takes the name under an icon as well as the app's own title.
    for (const title of ["youtube", "Radio"]) {
      await page.eval(`window.__oasis.launch_app("${title}")`);
      await page.until(`"${title}" opens by its icon's name`,
        (s) => s.windows.find((w) => w.active && w.title.toLowerCase() === title.toLowerCase()));
    }
  },

  async "right and middle button"(page) {
    await page.boot("classic");
    await page.eval(`window.addEventListener("contextmenu", (e) => { window.__menu = e.defaultPrevented; })`);
    const [x, y] = middle(await page.icon("Calculator"));
    await page.click(x, y, "middle");
    await sleep(100);
    check(!(await page.state()).windows.length, "the middle button opened an app");
    await page.click(x, y, "right");
    await page.pick("Open");
    check(await page.eval("window.__menu !== false"), "the browser's context menu opened over the shell");
    const win = await page.until("the icon's menu opens the app", (s) => s.windows[0]);
    check(win.title === "Calculator", `the menu of Calculator opened ${win.title}`);
    // The title bar has the window's menu, the taskbar button as well.
    const [wx, wy, w] = win.content;
    await page.click(wx + Math.floor(w / 2), wy - 6, "right");
    await page.pick("Maximize");
    await page.until("the window menu maximizes", (s) => s.windows[0].content[2] > w);
    const [tx, ty] = middle((await page.state()).tasks[0]);
    await page.click(tx, ty, "right");
    await page.pick("Minimize");
    // With nothing open but the taskbar, the dashboard is back.
    await page.until("the taskbar button's menu minimizes", (s) => s.mode === "Dashboard" && s.tasks.length === 1);
    await page.click(tx, ty);
    await page.until("the taskbar button restores", (s) => s.mode === "Desktop");
    await page.click(tx, ty, "right");
    await page.until("a menu", (s) => s.popup.length);
    await page.key("Escape");
    await page.until("Escape closes only the menu", (s) => !s.popup.length && s.windows.length === 1);
  },

  /** The keys a browser leaves to the page (it keeps Alt+Tab and Ctrl+W). */
  async "window keys"(page) {
    await page.boot("xp");
    for (const title of ["Calculator", "Paint", "Settings"]) {
      await page.eval(`window.__oasis.launch_app("${title}")`);
    }
    const front = (s) => s.windows.find((w) => w.active)?.title;
    await page.until("three windows", (s) => s.windows.length === 3 && front(s) === "Settings");
    await page.key("`", ALT);
    await page.until("Alt+` shows the windows and goes to the last one",
      (s) => s.popup.length === 3 && front(s) === "Paint");
    await page.key("`", ALT);
    await page.until("another Alt+` goes on", (s) => front(s) === "Calculator");
    await page.until("the list goes away by itself", (s) => !s.popup.length);
    await page.key("w", CTRL | ALT);
    await page.until("Ctrl+Alt+W closes the window", (s) => s.windows.length === 2 && front(s) !== "Calculator");
    await page.key("F1", ALT);
    await page.until("Alt+F1 opens the start menu", (s) => s.start_items.length);
    await page.type("calc");
    await page.until("typing searches the apps",
      (s) => s.query === "calc" && s.start_items.length === 1 && s.start_items[0].title === "Calculator");
    await page.key("Enter");
    await page.until("Enter opens what was found", (s) => front(s) === "Calculator");
  },

  async "windows come back where they were"(page) {
    await page.boot("xp");
    const { content: [x, y, w] } = await page.openApp("Calculator");
    const bar = [x + Math.floor(w / 2), y - 8];
    await page.drag(bar, [bar[0] + 90, bar[1] + 60]);
    const moved = await page.until("the window moves", (s) => s.windows[0].content[0] === x + 90 && s.windows[0]);
    await page.click(...middle(moved.close));
    await page.until("it closes", (s) => !s.windows.length);
    const again = await page.openApp("Calculator");
    check(String(again.content) === String(moved.content), `reopened at ${again.content}, not ${moved.content}`);
  },

  /** A window dragged to the edge shows where it would land. */
  async "snap preview"(page) {
    await page.boot("xp");
    const { content: [x, y, w] } = await page.openApp("Calculator");
    const at = [page.size[0] / 4, page.size[1] - 80];
    const bare = String(await page.pixel(...at));
    await page.grab([x + Math.floor(w / 2), y - 8], [0, Math.floor(page.size[1] / 2)]);
    await page.until("the left half is tinted", async () => String(await page.pixel(...at)) !== bare);
    await page.shot("snap-preview");
    await page.mouse("mouseReleased", 0, Math.floor(page.size[1] / 2), { button: "left", clickCount: 1 });
    await page.until("it snaps there", (s) => s.windows[0].content[0] < 10);
  },

  /** A click puts a message away before its time. */
  async "toasts"(page) {
    await page.boot("xp");
    await page.request("/system/ipc/locale", "ja");
    await page.until("a message about the font", (s) => s.toasts.length);
    await sleep(500); // It slides in.
    await page.click(...middle((await page.state()).toasts[0]));
    await page.until("a click dismisses it", (s) => !s.toasts.length, 1000);
  },

  /** Skins without windows: the terminal's own close button. */
  async "leaving the terminal"(page) {
    for (const skin of ["highcontrast", "paper", "retro-cga", "vaporwave"]) {
      await page.boot(skin);
      await page.click(...middle(await page.icon("Terminal")));
      const close = await page.until(`${skin}: a close button`, (s) => s.mode === "Terminal" && s.terminal_close);
      await page.click(...middle(close));
      await page.until(`${skin}: the button leaves the terminal`, (s) => s.mode === "Dashboard" && !s.terminal_close);
    }
  },

  /** Most skins draw no tab to leave a media page by. */
  async "leaving a media page"(page) {
    await page.boot("xp");
    await page.key("e");
    await page.until("the media page covers the icons", (s) => !s.icons.length);
    await page.key("Escape");
    await page.until("Escape brings the icons back", (s) => s.icons.length);
    await page.key("e");
    await page.until("the media page covers the icons", (s) => !s.icons.length);
    await page.eval("window.__oasis.send_command('skin win95')");
    await page.until("a new skin starts with its icons", (s) => s.icons.length);
  },

  async "media dock"(page) {
    await page.boot("psix-hifi");
    await page.until("the dock", (s) => s.dock.length === 5);
    const press = async (i) => page.click(...middle((await page.state()).dock[i]));
    const music = async () => page.eval("window.__oasis.send_command('music status')");
    await press(4);
    await page.until("the volume bar sets the volume", async () => /Volume: (49|5[01])%/.test(await music()));
    await press(1);
    await page.until("without music, play opens the player", (s) => s.windows[0]?.title === "Music Player");
    await page.eval("window.__oasis.send_command('music play /home/user/music/ambient_dawn.mp3')");
    await page.until("music plays", async () => /State: playing/.test(await music()));
    await press(1);
    await page.until("the button pauses", async () => /State: paused/.test(await music()));
    await press(1);
    await page.until("and plays on", async () => /State: playing/.test(await music()));
  },

  /** The browser's language and time zone, until the user picks a language. */
  async "language and time zone"(page) {
    await page.send("Emulation.setTimezoneOverride", { timezoneId: "Asia/Kathmandu" });
    await page.send("Emulation.setUserAgentOverride",
      { userAgent: await page.eval("navigator.userAgent"), acceptLanguage: "ja,de-AT,en" });
    await page.boot("xp");
    await page.icon("Taschenrechner");
    const date = await page.eval("window.__oasis.send_command('date; date -u')");
    const [local, utc] = date.trim().split("\n").map((l) => Date.parse(`${l.slice(0, 19).replace(" ", "T")}Z`));
    check(Math.abs(local - utc - 345 * 60000) <= 2000, `Kathmandu is 5:45 ahead: ${date}`);
    check(Math.abs(utc - Date.now()) < 60000, `date -u is not the time: ${date}`);
    // Another setting does not turn the default into a choice.
    await page.request("/system/ipc/volume", "40");
    const saved = await page.until("the volume is saved", async () => {
      const file = await page.eval("window.__oasis.send_command('cat /system/settings.toml')");
      return file.includes("prefs.volume = 40") && file;
    });
    check(!saved.includes("prefs.locale"), "a language was saved that nobody picked");
    await page.request("/system/ipc/locale", "fr");
    await page.until("the icons are in French", (s) => s.icons.some((i) => i.title === "Calculatrice"));
    await page.eval("window.__oasis.save_state()");
    await page.reload();
    await page.icon("Calculatrice");
  },

  async "start menu"(page) {
    await page.boot("classic");
    const open = async () => {
      await page.click(...middle((await page.state()).start_button));
      return page.until("the start button opens the menu", (s) => s.start_items.length && s.start_items);
    };
    const items = await open();
    // There is no quitting a web page.
    check(items.at(-1).title === "Terminal", `the last item is "${items.at(-1).title}"`);
    await sleep(500);
    await page.shot("start-menu");
    await page.click(items[1].at[0] + 2, items[1].at[1] + 2);
    // Over the dashboard, then over the window that opened.
    const first = await page.until("a click picks a menu item", (s) => s.windows[0]);
    await open();
    await page.key("Escape");
    await page.until("Escape closes only the menu", (s) => !s.start_items.length && s.windows.length === 1);
    await open();
    await page.key("Enter");
    await page.until("Enter picks the highlighted item",
      (s) => s.windows.length === 2 && s.windows.at(-1).title !== first.title);
  },

  /** Windows the taskbar has no room for are behind its "+N" button. */
  async "full taskbar"(page) {
    await page.boot("classic");
    await page.eval(`["File Manager", "Settings", "Music Player", "Photo Viewer", "Text Editor",
      "Calculator", "Paint", "Games", "TV Guide", "Network", "System Monitor", "Package Manager"]
      .forEach((title) => window.__oasis.launch_app(title))`);
    const more = await page.until("12 windows overflow the taskbar",
      (s) => s.windows.length === 12 && s.more_button);
    await page.click(...middle(more));
    const rows = await page.until("the button lists every window", (s) => s.popup.length === 12 && s.popup);
    const last = rows.at(-1);
    await page.click(last.at[0] + 4, last.at[1] + 2);
    await page.until(`"${last.title}" comes to the front`,
      (s) => !s.popup.length && s.windows.find((w) => w.active)?.title === last.title);
  },

  /** psix-hifi: three icons a page, no start menu. */
  async "turning pages"(page) {
    await page.boot("psix-hifi");
    await page.wheel(300, 120, 100);
    await page.until("the wheel turns the page", (s) => s.page === 1);
    await page.drag([300, 120], [220, 122]);
    await page.until("a swipe turns the page", (s) => s.page === 2);
    await page.drag([220, 120], [300, 122]);
    await page.until("a swipe turns it back", (s) => s.page === 1);
  },

  /** A drag whose release the page never sees must not stay stuck. */
  async "interrupted drag"(page) {
    await page.boot("xp");
    const { content: [x, y, w] } = await page.openApp("Calculator");
    const bar = [x + Math.floor(w / 2), y - 8];
    const left = async () => (await page.state()).windows[0].content[0];
    await page.grab(bar, [bar[0] + 60, bar[1] + 30]);
    await page.until("the window follows", async () => await left() === x + 60);
    await page.eval("window.dispatchEvent(new Event('blur'))");
    await page.mouse("mouseMoved", bar[0] + 200, bar[1] + 90, { button: "left", buttons: 1 });
    await sleep(100);
    check(await left() === x + 60, "the window still followed the mouse after the page lost the focus");
    await page.mouse("mouseReleased", bar[0] + 200, bar[1] + 90, { button: "left", clickCount: 1 });
    // The wheel goes to the window under the pointer; the page itself does
    // not get the shell's keys, and the shell not the page's.
    await page.eval("document.getElementById('skin-select').focus()");
    const prevented = await page.eval(`!document.getElementById('skin-select').dispatchEvent(
      new KeyboardEvent('keydown', { key: 'ArrowDown', code: 'ArrowDown', bubbles: true, cancelable: true }))`);
    check(!prevented, "the shell took an arrow key from the skin picker");
  },

  /** An icon stays where an interrupted drag left it, across a reload. */
  async "interrupted icon drag"(page) {
    await page.boot("xp");
    const [x, y, w, h] = await page.icon("Calculator");
    await page.grab(middle([x, y, w, h]), [x + Math.floor(w / 2) + 300, y + Math.floor(h / 2) + 120]);
    await page.eval("window.dispatchEvent(new Event('blur'))");
    await sleep(100);
    const left = await page.icon("Calculator");
    check(left[0] > x + 200, "the icon did not move");
    await page.reload();
    check(String(await page.icon("Calculator")) === String(left), "the icon went back");
  },

  /** Whatever takes the user away from a full-screen app brings the bars back. */
  async "leaving a full-screen app"(page) {
    await page.boot("xp");
    await page.openApp("Terminal");
    await page.key("F11");
    await page.command("wm minimize terminal");
    await page.until("the terminal is minimized", (s) => s.mode === "Dashboard");
    await page.click(...middle((await page.state()).start_button));
    await page.until("the start menu opens", (s) => s.start_items.length);
    // Without a window manager, Start (F1) goes to the terminal.
    await page.boot("highcontrast");
    await page.openApp("Calculator");
    await page.key("F11");
    await page.key("F1");
    await page.until("the terminal", (s) => s.mode === "Terminal");
    await page.shot("terminal-over-full-screen");
    await page.key("Escape");
    const { windows: [{ content }] } = await page.until("back at the app", (s) => s.mode === "Desktop" && s);
    check(content[1] > 0, "the app still covers the bars");
  },

  /** The page asks before it takes unsaved work with it. */
  async "unsaved work"(page) {
    const asks = () => page.eval("!window.dispatchEvent(new Event('beforeunload', { cancelable: true }))");
    await page.boot("xp");
    await page.openApp("Text Editor");
    check(!await asks(), "the page asks although nothing was typed");
    await page.type("hello");
    await page.until("the page asks", asks);
    await page.eval("window.__oasis.reset_saved_state()");
    check(!await asks(), "Reset asks a second time");
  },

  /** Two open tabs keep each other's files. */
  async "two tabs"(page) {
    await page.boot("xp");
    await page.eval(`(async () => {
      const f = document.createElement("iframe");
      f.src = location.href;
      document.body.append(f);
      while (!f.contentWindow.__oasisReady) await new Promise((r) => setTimeout(r, 20));
      const save = (w, line) => { w.__oasis.send_command(line); w.__oasis.save_state(); };
      save(f.contentWindow, "echo there > /home/user/other.txt");
      save(window, "echo here > /home/user/mine.txt");
      save(f.contentWindow, "echo more > /home/user/third.txt");
      f.remove();
    })()`);
    await page.reload();
    const files = await page.eval("window.__oasis.send_command('ls /home/user')");
    for (const name of ["other.txt", "mine.txt", "third.txt"]) check(files.includes(name), `${name} is gone`);
  },

  async "files, settings and icons survive a reload"(page) {
    await page.boot("xp");
    const [x, y, w, h] = await page.icon("Calculator");
    const to = [x + Math.floor(w / 2) + 300, y + Math.floor(h / 2) + 120];
    await page.drag(middle([x, y, w, h]), to);
    await sleep(100); // Dropped, it snaps to the grid.
    const moved = await page.icon("Calculator");
    check(moved[0] > x + 200, "the icon did not move");
    check(!(await page.state()).windows.length, "dropping an icon opened it");
    await page.openApp("Terminal");
    await page.command("echo kept > /home/user/kept.txt");
    await page.reload();
    check(String(await page.icon("Calculator")) === String(moved), "the icon went back");
    await page.openApp("Terminal");
    await page.command("cat /home/user/kept.txt");
    await page.until("the file is still there", (s) => s.output.includes("kept"));
    // Picking another skin loads the page again.
    await page.eval(`(() => {
      const s = document.getElementById("skin-select");
      window.__oasisReady = false; s.value = "classic"; s.dispatchEvent(new Event("change"));
    })()`);
    await page.booted(false);
    check(await page.eval("window.__oasis.skin_name()") === "classic", "the picker changes the skin");
    check((await page.eval("window.__oasis.send_command('cat /home/user/kept.txt')")).includes("kept"),
      "the file is gone after picking a skin");
    // The shell's own skin change shows in the picker, and stays.
    await page.eval("window.__oasis.send_command('skin macos')");
    check(await page.eval("document.getElementById('skin-select').value") === "macos", "the picker follows the shell");
    // Damaged data does not keep the demo from starting; Reset clears it.
    await page.eval("window.__oasis.reset_saved_state(); localStorage.setItem('oasis-os.state', '{\"version\":1,\"files\":7}')");
    await page.reload();
    await page.eval("window.__oasis.send_command('echo x > /home/user/x.txt'); window.__oasis.save_state()");
    check(await page.eval("localStorage.getItem('oasis-os.state').includes('x.txt')"), "saving works again");
    check(await page.eval("localStorage.getItem('oasis-os.state.unreadable').includes('7')"), "the damaged data was not kept");
    await page.eval("window.__oasisReady = false; document.getElementById('reset-btn').click()");
    await page.booted(false);
    check(await page.eval("localStorage.getItem('oasis-os.state')") === null, "Reset left the saved files");
  },

  async "settings app"(page) {
    await page.boot("classic");
    const files = await page.eval("window.__oasis.send_command('ls /system/ipc')");
    check(!files.startsWith("error"), `no /system/ipc: ${files}`);
    await page.request("/system/ipc/skin-change", "gnome");
    await page.until("a skin picked in Settings is applied",
      () => page.eval("window.__oasis.skin_name() === 'gnome'"));
    await page.eval("window.__oasis.save_state()");
    await page.boot(null);
    check(await page.eval("window.__oasis.skin_name()") === "gnome", "Settings' skin is not the next visit's");
  },

  async "clipboard and browser from the terminal"(page) {
    await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await page.cdp.send("Browser.grantPermissions",
      { permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"], browserContextId: page.context });
    await page.boot("xp");
    await page.openApp("Terminal");
    const paste = async () => {
      const key = { key: "v", code: "KeyV", modifiers: 2, windowsVirtualKeyCode: 86 };
      await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...key, commands: ["paste"] });
      await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    };
    await page.eval("navigator.clipboard.writeText('echo pasted\\necho wait')");
    await paste();
    const waiting = await page.until("a paste waits at the prompt",
      (s) => s.prompt === "echo pasted\necho wait" && s);
    if (waiting.output.includes("pasted")) throw new Error("the paste ran by itself");
    await page.key("Enter");
    await page.until("Enter runs the pasted lines",
      (s) => s.output.includes("pasted") && s.output.includes("wait") && s.prompt === "");
    await page.command("echo hi > /var/clipboard");
    await page.until("the shell's copies reach the browser",
      () => page.eval("navigator.clipboard.readText().then((t) => t.trim() === 'hi')"));
    for (const [command, title] of [["open Browser /sites/home/index.html", "Browser"], ["browse bookmarks", "Browser"]]) {
      await page.command(command);
      const win = await page.until(`"${command}" shows the browser`,
        (s) => s.windows.find((w) => w.active && w.title === title));
      await page.click(...middle(win.close));
      await page.until("the browser closes", (s) => !s.windows.some((w) => w.title === title));
      await page.until("the terminal is active again", (s) => s.windows.some((w) => w.active));
    }
  },

  /** A panic stops the shell for good and offers to start it again. */
  async "a crash"(page) {
    await page.boot("classic");
    await page.eval("window.__oasis.send_command('echo mine > /home/user/before.txt')");
    await page.eval("window.__oasis.save_state()");
    const saved = "localStorage.getItem('oasis-os.state')";
    const before = await page.eval(saved);
    // A stand-in for a panic, which leaves WASM as this error.
    await page.eval(`window.__ticks = 0;
      window.__oasis.save_state = () => localStorage.setItem('oasis-os.state', 'broken');
      window.__oasis.tick = () => { window.__ticks++; throw new WebAssembly.RuntimeError("unreachable"); }`);
    await page.until("the card appears", () => page.eval("!!document.getElementById('boot-reload')"));
    await sleep(200);
    check(await page.eval("window.__ticks") === 1, "the loop runs on after a crash");
    check(await page.eval("document.activeElement.id") === "boot-reload", "Enter does not reload");
    await page.shot("crash");
    page.errors = page.errors.filter((e) => !e.includes("OASIS_OS stopped"));
    await page.reload();
    check(await page.eval(saved) === before, "the crashed shell saved its files");
    check((await page.eval("window.__oasis.send_command('cat /home/user/before.txt')")).includes("mine"),
      "a file saved before the crash is gone");
  },

  /** A terminal-only skin rests in the terminal. */
  async "corrupted"(page) {
    await page.boot("corrupted");
    check((await page.state()).mode === "Terminal", "corrupted does not start in the terminal");
    await page.command("echo hello");
    await page.key("Escape");
    await sleep(100);
    check((await page.state()).mode === "Terminal", "Escape left the only screen there is");
    const looks = new Set();
    for (let i = 0; i < 20; i++) {
      looks.add(await page.eval(`window.__oasis.read_pixels().reduce((h, v) => (h * 31 + v) | 0, 0)`));
      await sleep(30);
    }
    // (A blinking caret makes two.)
    check(looks.size > 3, "the skin does not glitch");
  },

  /** Holding a finger down is the right click. */
  async "touch and hold"(page) {
    await page.boot("xp");
    const at = middle(await page.icon("Calculator"));
    await page.touch("touchStart", at);
    await page.until("holding opens the icon's menu", (s) => s.popup.length && !s.windows.length);
    await page.touch("touchEnd");
    await sleep(100);
    const { popup, windows } = await page.state();
    check(popup.length && !windows.length, "letting go closed the menu or opened the app");
    const open = popup.find((row) => row.title === "Open");
    await page.tap(open.at[0] + 4, open.at[1] + 2);
    await page.until("a tap picks from it", (s) => s.windows[0]?.title === "Calculator" && !s.popup.length);
    await page.boot("paper");
    await page.tap(...middle(await page.icon("Terminal")));
    const close = await page.until("the terminal's close button", (s) => s.terminal_close);
    await page.tap(...middle(close));
    await page.until("a tap leaves the terminal", (s) => s.mode === "Dashboard");
  },

  async "touch"(page) {
    await page.boot("xp");
    // The browser follows a tap with a mouse click, which must not take the
    // focus from the keyboard field, even if a frame runs before it.
    await page.eval(`document.getElementById("oasis")
      .addEventListener("pointerup", () => window.__oasis.tick(0), { once: true })`);
    await page.tap(...middle(await page.icon("Terminal")));
    const win = await page.until("a tap opens an app", (s) => s.windows[0]);
    await sleep(100);
    check(await page.eval("document.activeElement.tagName === 'INPUT'"),
      "the click after a tap took the focus from the keyboard field");
    const [x, y, w] = win.content;
    const bar = [x + Math.floor(w / 2), y - 8];
    const left = async () => (await page.state()).windows[0].content[0];
    // A second finger does not disturb the drag; a cancelled one ends it.
    await page.touch("touchStart", bar);
    await page.touch("touchMove", [bar[0] + 30, bar[1] + 20]);
    await page.touch("touchMove", [bar[0] + 50, bar[1] + 20]);
    // Touch coordinates are whole page pixels: give or take one here.
    const moved = async () => Math.abs(await left() - x - 50) <= 1;
    await page.until("the window follows the finger", moved);
    await page.touch("touchCancel");
    await page.touch("touchStart", [10, 300]);
    await page.touch("touchMove", [200, 320]);
    await page.touch("touchEnd");
    await sleep(100);
    check(await moved(), "a cancelled drag went on");
    // Tapping the terminal raises the on-screen keyboard, whose text comes
    // without key events and may rewrite the last word.
    await page.tap(x + 60, y + 60);
    await page.until("a tap on the terminal focuses the keyboard field",
      () => page.eval("document.activeElement.tagName === 'INPUT'"));
    await page.send("Input.insertText", { text: "ecko" });
    await page.until("text from the on-screen keyboard", (s) => s.prompt === "ecko");
    await page.eval(`(() => {
      const f = document.activeElement;
      f.value = f.value.replace("ecko", "echo hi"); f.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await page.until("a corrected word", (s) => s.prompt === "echo hi");
    await page.key("Backspace");
    await page.until("Backspace, once", (s) => s.prompt === "echo h");
  },
};

/** Run one test in a page of its own; prints and returns whether it passed. */
async function run(cdp, base, name, test, options) {
  const page = await Page.open(cdp, base, options);
  let note = "";
  try {
    note = await test(page) ?? "";
  } catch (e) {
    page.errors.push(e.message);
  }
  await page.close();
  console.log(`${page.errors.length ? "FAIL" : "ok  "} ${name}${note && `: ${note}`}`);
  page.errors.slice(0, 8).forEach((e) => console.log(`       ${e}`));
  return !page.errors.length;
}

/**
 * The canvas has one pixel per device pixel and sits on whole ones at any
 * window size and density, the API keeps talking in screen pixels, and an
 * idle desktop is not redrawn.
 */
async function testDisplay(page) {
  const { errors } = page;
  const resize = (width, height, deviceScaleFactor) =>
    page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: false });
  const expect = (ok, what) => { if (!ok) errors.push(what); };
  await resize(1337, 871, 1);
  await page.boot("classic");
  for (const [w, h, dpr] of [[1337, 871, 1], [1280, 800, 1.5], [1440, 900, 2], [400, 700, 1]]) {
    await resize(w, h, dpr);
    await sleep(400);
    const at = `${w}x${h} @${dpr}`;
    const m = await page.eval(`(() => {
      const c = document.getElementById("oasis"), o = window.__oasis;
      const b = c.getBoundingClientRect(), s = document.getElementById("container").getBoundingClientRect();
      return { dpr: devicePixelRatio, buffer: [c.width, c.height], box: [b.left, b.top, b.width, b.height],
        stage: [s.width, s.height], screen: [o.screen_width(), o.screen_height()], read: o.read_pixels().length };
    })()`);
    const shown = [m.box[2] * m.dpr, m.box[3] * m.dpr];
    expect(shown[0] <= m.stage[0] * m.dpr + 1 && shown[1] <= m.stage[1] * m.dpr + 1, `${at}: larger than its stage`);
    // Shrunk below the skin's resolution, the buffer keeps that instead.
    const want = shown[0] < m.screen[0] ? m.screen : shown;
    expect(want.every((v, i) => Math.abs(v - m.buffer[i]) < 0.1), `${at}: ${m.buffer} pixels shown on ${shown}`);
    const off = [0, 1].map((i) => Math.abs(m.box[i] * m.dpr - Math.round(m.box[i] * m.dpr)));
    expect(Math.max(...off) < 0.05, `${at}: not on whole device pixels (${m.box})`);
    expect(m.read === m.screen[0] * m.screen[1] * 4, `${at}: read_pixels() returned ${m.read} bytes`);
  }
  const frames = await page.eval(`(async () => {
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
  expect(frames.drawn >= 1 && frames.drawn <= frames.ticks / 5,
    `an idle desktop drew ${frames.drawn} of ${frames.ticks} frames`);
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
let total = 0;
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
  const flows = Object.entries(FLOWS)
    .filter(([name]) => !FLOW_FILTER || FLOW_FILTER.some((f) => name.includes(f)));
  const queue = [
    ...flows.map(([name, test]) => () => run(cdp, base, name, test, { touch: name.startsWith("touch") })),
    ...SKINS.map((skin) => () => run(cdp, base, skin, (page) => testSkin(page, skin))),
  ];
  total = queue.length;
  await Promise.all(Array.from({ length: JOBS }, async () => {
    for (let test; (test = queue.shift());) if (!await test()) failed += 1;
  }));
  // Alone, since it counts frames.
  const name = "canvas size, density and idle frames";
  if (!FLOW_FILTER || FLOW_FILTER.some((f) => name.includes(f))) {
    total += 1;
    if (!await run(cdp, base, name, testDisplay)) failed += 1;
  }
} finally {
  chrome.removeAllListeners("exit");
  const gone = new Promise((r) => chrome.on("exit", r));
  chrome.kill();
  await Promise.race([gone, sleep(3000)]);
  server.close();
  // Windows may hold the profile's files a moment longer.
  try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch { /* temp dir */ }
}
console.log(failed || !total ? `${failed} of ${total} tests failed` : `all ${total} tests passed`);
process.exit(failed || !total ? 1 : 0);
