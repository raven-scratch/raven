// A tiny Chrome DevTools Protocol client for the 2048 checks and assets.
// It uses a locally installed Edge/Chrome and Node's built-in WebSocket, so the
// example needs no browser automation package.

import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, normalize, resolve, sep } from "node:path";

const BROWSERS = [
  process.env.BROWSER,
  process.env.CHROME_PATH,
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "/usr/bin/microsoft-edge",
  "/usr/bin/google-chrome",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
].filter(Boolean);

export function findBrowser() {
  const found = BROWSERS.find((candidate) => existsSync(candidate));
  if (!found) throw new Error("No Edge or Chrome found; set BROWSER to a browser executable");
  return found;
}

/// Serve one directory over loopback. Only files below `root` are reachable.
export async function serve(root) {
  const absolute = resolve(root);
  const server = createServer((request, response) => {
    const url = new URL(request.url, "http://127.0.0.1");
    const path = resolve(absolute, "." + decodeURIComponent(url.pathname));
    if (path !== absolute && !path.startsWith(absolute + sep)) {
      response.writeHead(403).end();
      return;
    }
    const types = {
      ".html": "text/html; charset=utf-8",
      ".css": "text/css; charset=utf-8",
      ".js": "text/javascript; charset=utf-8",
      ".mjs": "text/javascript; charset=utf-8",
      ".woff": "font/woff",
      ".png": "image/png",
      ".sb3": "application/zip",
    };
    import("node:fs").then(({ readFile }) => {
      readFile(path, (error, body) => {
        if (error) {
          response.writeHead(404).end();
          return;
        }
        response.writeHead(200, { "content-type": types[path.slice(path.lastIndexOf("."))] || "application/octet-stream" });
        response.end(body);
      });
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const port = server.address().port;
  return {
    url: `http://127.0.0.1:${port}`,
    close: () => new Promise((done) => server.close(done)),
  };
}

class Connection {
  constructor(url) {
    this.socket = new WebSocket(url);
    this.serial = 0;
    this.pending = new Map();
    this.waiters = [];
    this.opened = new Promise((done, fail) => {
      this.socket.addEventListener("open", done);
      this.socket.addEventListener("error", fail);
    });
    this.socket.addEventListener("message", (event) => {
      const message = JSON.parse(event.data);
      if (message.id) {
        const pending = this.pending.get(message.id);
        if (!pending) return;
        this.pending.delete(message.id);
        if (message.error) pending.fail(new Error(message.error.message));
        else pending.done(message.result);
        return;
      }
      for (const waiter of this.waiters.slice()) {
        if (waiter.method === message.method && (!waiter.session || waiter.session === message.sessionId)) {
          this.waiters.splice(this.waiters.indexOf(waiter), 1);
          waiter.done(message.params);
        }
      }
    });
  }

  send(method, params = {}, session) {
    const id = ++this.serial;
    return new Promise((done, fail) => {
      this.pending.set(id, { done, fail });
      this.socket.send(JSON.stringify({ id, method, params, ...(session ? { sessionId: session } : {}) }));
    });
  }

  waitFor(method, session) {
    return new Promise((done) => this.waiters.push({ method, session, done }));
  }

  close() {
    this.socket.close();
  }
}

/// Launch a headless browser and open one page.
export async function openBrowser({ width = 528, height = 1220, deviceScaleFactor = 1 } = {}) {
  const executable = findBrowser();
  const profile = mkdtempSync(join(tmpdir(), "raven-2048-"));
  const port = 9300 + Math.floor(Math.random() * 500);
  const browser = spawn(executable, [
    "--headless=new",
    "--disable-gpu",
    "--hide-scrollbars",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-extensions",
    "--mute-audio",
    "--autoplay-policy=no-user-gesture-required",
    "--remote-allow-origins=*",
    `--remote-debugging-port=${port}`,
    `--user-data-dir=${profile}`,
    "--window-size=1280,1600",
    "about:blank",
  ], { stdio: "ignore" });

  let target;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      target = list.find((entry) => entry.type === "page");
      if (target) break;
    } catch {
      // The browser is still starting.
    }
    await new Promise((done) => setTimeout(done, 100));
  }
  if (!target) throw new Error("the browser did not expose a page target");

  const connection = new Connection(target.webSocketDebuggerUrl);
  await connection.opened;
  await connection.send("Page.enable");
  await connection.send("Runtime.enable");
  await connection.send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor,
    mobile: false,
  });

  const page = {
    connection,
    async goto(url) {
      const loaded = connection.waitFor("Page.loadEventFired");
      await connection.send("Page.navigate", { url });
      await loaded;
      await page.evaluate("document.fonts.ready.then(() => true)");
    },
    async setContent(html) {
      await connection.send("Page.setDocumentContent", { frameId: page.frameId, html });
    },
    async evaluate(expression) {
      const result = await connection.send("Runtime.evaluate", {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (result.exceptionDetails) {
        throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
      }
      return result.result.value;
    },
  async screenshot({ clip, omitBackground = false } = {}) {
    if (omitBackground) {
      await connection.send("Emulation.setDefaultBackgroundColorOverride", {
        color: { r: 0, g: 0, b: 0, a: 0 },
      });
    }
    const result = await connection.send("Page.captureScreenshot", {
      format: "png",
      omitBackground,
      captureBeyondViewport: true,
      ...(clip ? { clip: { scale: 1, ...clip } } : {}),
    });
    if (omitBackground) {
      await connection.send("Emulation.setDefaultBackgroundColorOverride", {});
    }
    return Buffer.from(result.data, "base64");
  },
    async resize(nextWidth, nextHeight, nextScale = deviceScaleFactor) {
      await connection.send("Emulation.setDeviceMetricsOverride", {
        width: nextWidth,
        height: nextHeight,
        deviceScaleFactor: nextScale,
        mobile: false,
      });
    },
    async close() {
      connection.close();
      browser.kill();
      await new Promise((done) => browser.once("exit", done));
      try {
        rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
      } catch {
        // A lingering browser helper can hold a file; the temp dir is safe to leave.
      }
    },
  };

  const { frameTree } = await connection.send("Page.getFrameTree");
  page.frameId = frameTree.frame.id;
  return page;
}

/// Write one screenshot of an element/box to a file.
export async function shotElement(page, selector, path, { margin = 0, omitBackground = true, style = "" } = {}) {
  const rect = await page.evaluate(`(() => {
    const element = document.querySelector(${JSON.stringify(selector)});
    if (!element) throw new Error("missing element " + ${JSON.stringify(selector)});
    if (${JSON.stringify(style)}) element.setAttribute("style", element.getAttribute("style") + ${JSON.stringify(style)});
    const r = element.getBoundingClientRect();
    return { x: r.left, y: r.top, width: r.width, height: r.height };
  })()`);
  const clip = {
    x: Math.max(0, rect.x - margin),
    y: Math.max(0, rect.y - margin),
    width: rect.width + margin * 2,
    height: rect.height + margin * 2,
    scale: 1,
  };
  const png = await page.screenshot({ clip, omitBackground });
  const { writeFileSync } = await import("node:fs");
  writeFileSync(path, png);
  return { ...rect, ...clip };
}

void normalize;
