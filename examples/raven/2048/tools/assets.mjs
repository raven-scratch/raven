// Draw every 2048 visual asset with the original page's own CSS in a real
// browser, then capture it at the 480x360 Scratch stage's pixel density.
//
// The original 2048 page is laid out at 528x1220 CSS pixels. The Scratch stage
// scales that whole page uniformly by 360/1220 and centers it horizontally, so
// every asset is captured with `clip.scale = 360/1220` and the browser at
// deviceScaleFactor 4. The resulting PNG is exactly the size it will occupy on
// a 4x Scratch stage screenshot.

import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { serve, openBrowser } from "./cdp.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const PROJECT = resolve(HERE, "..");
const ASSETS = join(PROJECT, "assets");
const S = 360 / 1220;
const PAGE = { width: 528, height: 1220 };
const CENTER = { x: PAGE.width / 2, y: PAGE.height / 2 };

function pngSize(buffer) {
  if (buffer.toString("ascii", 1, 4) !== "PNG") throw new Error("not a PNG");
  return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) };
}

function stageX(pageX) {
  return (pageX - CENTER.x) * S;
}

function stageY(pageY) {
  return (CENTER.y - pageY) * S;
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

rmSync(ASSETS, { recursive: true, force: true });
mkdirSync(ASSETS, { recursive: true });
const server = await serve(HERE);
const browser = await openBrowser({ width: PAGE.width, height: PAGE.height, deviceScaleFactor: 4 });
const page = browser;

try {
  await page.goto(`${server.url}/page.html`);
  await page.evaluate("document.fonts.ready.then(() => true)");

  const metrics = await page.evaluate(`(() => {
    const canvas = document.createElement('canvas');
    const context = canvas.getContext('2d');
    context.font = '700 25px "Clear Sans"';
    const digits = [];
    for (let i = 0; i < 10; i += 1) digits.push(context.measureText(String(i)).width);
    const plus = context.measureText('+').width;
    const container = document.querySelector('.game-container').getBoundingClientRect();
    const grid = document.querySelector('.grid-container').getBoundingClientRect();
    const column = document.querySelector('.grid-cell').getBoundingClientRect();
    const score = document.querySelector('.score-container').getBoundingClientRect();
    const best = document.querySelector('.best-container').getBoundingClientRect();
    const button = document.querySelector('.restart-button').getBoundingClientRect();
    const fontReady = document.fonts.check('700 25px "Clear Sans"');
    return {
      fontReady,
      digits, plus,
      game: { x: container.x, y: container.y, width: container.width, height: container.height },
      grid: { x: grid.x, y: grid.y, width: grid.width, height: grid.height },
      cell: { x: column.x, y: column.y, width: column.width, height: column.height },
      score: { x: score.x, y: score.y, width: score.width, height: score.height },
      best: { x: best.x, y: best.y, width: best.width, height: best.height },
      button: { x: button.x, y: button.y, width: button.width, height: button.height },
      scale: ${S},
      page: ${JSON.stringify(PAGE)},
    };
  })()`);

  // All synthetic assets are placed on top of the original page; hide the
  // original container and make the document transparent.
  await page.evaluate(`(() => {
    const style = document.createElement('style');
    style.id = 'asset-css';
    style.textContent = [
      'html, body { background: transparent !important; }',
      '* { animation: none !important; transition: none !important; }',
      'body > *:not(#asset-host) { visibility: hidden !important; }',
    ].join('\\n');
    document.head.appendChild(style);
    const host = document.createElement('div');
    host.id = 'asset-host';
    host.style.cssText = 'position: fixed; left: 0; top: 0; width: 528px; height: 1220px; z-index: 99999;';
    document.body.appendChild(host);
    return true;
  })()`);

  const host = (html) => page.evaluate(`(() => {
    document.getElementById('asset-host').innerHTML = ${JSON.stringify(html)};
    return true;
  })()`);

  const frame = () => page.evaluate("new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))");

  async function capture(name, box, { omitBackground = true } = {}) {
    const buffer = await page.screenshot({
      clip: { x: box.x, y: box.y, width: box.width, height: box.height, scale: S },
      omitBackground,
    });
    writeFileSync(join(ASSETS, name), buffer);
    return pngSize(buffer);
  }

  const assets = {};

  function describe(name, box, size, extra = {}) {
    const naturalWidth = size.width / 4;
    const naturalHeight = size.height / 4;
    const targetWidth = box.width * S;
    const targetHeight = box.height * S;
    const cx = box.x + box.width / 2;
    const cy = box.y + box.height / 2;
    assets[name] = {
      file: name,
      pageX: box.x, pageY: box.y, pageWidth: box.width, pageHeight: box.height,
      pixelWidth: size.width, pixelHeight: size.height,
      stageX: stageX(cx), stageY: stageY(cy),
      width: targetWidth, height: targetHeight,
      // scratch-vm loads every bitmap costume as bitmapResolution 2, so a
      // costume's native size is pixelWidth / 2. Emit the percent that shows
      // this 4x screenshot-space asset at its intended stage size.
      size: (targetWidth / naturalWidth) * 50,
      ...extra,
    };
  }

  // --- tiles -----------------------------------------------------------------
  const TILE_BOX = 107;
  const TILE_MARGIN = 60;
  const powers = [];
  for (let power = 1; power <= 24; power += 1) powers.push(2 ** power);
  for (const value of powers) {
    const cls = value > 2048 ? "tile tile-super" : "tile";
    await host(`<div class="${cls} tile-${value}" style="position:absolute;left:140px;top:140px;width:107px;height:107px;transform:none!important;transition:none!important;"><div class="tile-inner">${value}</div></div>`);
    await frame();
    const rect = await page.evaluate("(() => { const r = document.querySelector('#asset-host .tile').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; })()");
    if (Math.abs(rect.width - TILE_BOX) > 0.01 || Math.abs(rect.height - TILE_BOX) > 0.01) {
      throw new Error(`tile ${value} measured ${rect.width}x${rect.height}`);
    }
    const box = { x: rect.x - TILE_MARGIN, y: rect.y - TILE_MARGIN, width: TILE_BOX + 2 * TILE_MARGIN, height: TILE_BOX + 2 * TILE_MARGIN };
    const name = `tile_${value}.png`;
    const size = await capture(name, box);
    describe(name, box, size, { role: "tile", value });
  }

  // Clear Sans's score digits are not all the same width: 0, 1, 4 and 7 are
  // 15.625px, the rest are 14.697265625px. A panel's width is its text width
  // plus 50px of padding, so every (wide, narrow) count is its own panel
  // asset. Ten digits cover every score this game can reach.
  const WIDE = new Set([0, 1, 4, 7]);
  const ADVANCE = Object.fromEntries(metrics.digits.map((width, digit) => [String(digit), width]));
  const panelAssets = {};
  for (const kind of ["score", "best"]) {
    for (let wide = 0; wide <= 10; wide += 1) {
      for (let narrow = 0; wide + narrow <= 10; narrow += 1) {
        if (wide === 0 && narrow === 0) continue;
        const contentWidth = wide * ADVANCE["0"] + narrow * ADVANCE["2"];
        const cls = kind === "score" ? "score-container" : "best-container";
        await host(`<div class="${cls}" style="position:absolute;left:140px;top:140px;width:${contentWidth}px;margin:0;"></div>`);
        await frame();
        const rect = await page.evaluate("(() => { const r = document.querySelector('#asset-host .score-container, #asset-host .best-container').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; })()");
        if (Math.abs(rect.height - 55) > 0.01) throw new Error(`${kind} panel height ${rect.height}`);
        const name = `${kind}_panel_${wide}_${narrow}.png`;
        const size = await capture(name, rect);
        describe(name, rect, size, { role: "panel", kind, wide, narrow });
        panelAssets[`${kind}_${wide}_${narrow}`] = { width: rect.width, height: rect.height };
      }
    }
  }

  // --- score digits ----------------------------------------------------------
  await page.evaluate(`(() => {
    const style = document.createElement('style');
    style.id = 'glyph-css';
    style.textContent = '.score-container:after, .best-container:after { content: none !important; }';
    document.head.appendChild(style);
    return true;
  })()`);
  {
    const textWidth = metrics.digits.reduce((total, width) => total + width, 0);
    await host(`<div class="score-container" style="position:absolute;left:140px;top:140px;width:${textWidth}px;padding:15px 0;margin:0;background:transparent!important;text-align:left!important;color:white;white-space:nowrap;">0123456789</div>`);
    await frame();
    const rect = await page.evaluate("(() => { const r = document.querySelector('#asset-host .score-container').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; })()");
    let x = rect.x;
    for (let digit = 0; digit < 10; digit += 1) {
      const advance = metrics.digits[digit];
      const box = { x, y: rect.y, width: advance, height: 55 };
      const name = `digit_${digit}.png`;
      const size = await capture(name, box);
      describe(name, box, size, { role: "digit", digit, advance });
      x += advance;
    }
  }

  // --- score addition glyphs (+ and 0-9) -------------------------------------
  {
    const text = "+0123456789";
    const advance = { "+": metrics.plus, ...ADVANCE };
    const total = [...text].reduce((sum, ch) => sum + advance[ch], 0);
    await host(`<div id="add-glyphs" style="position:absolute;left:140px;top:140px;margin:0;padding:0;font:700 25px 'Clear Sans';line-height:25px;height:25px;white-space:pre;color:rgba(119,110,101,0.9);background:transparent;text-align:left;">${text}</div>`);
    await frame();
    const rect = await page.evaluate(`(() => {
      const element = document.getElementById('add-glyphs');
      const range = document.createRange();
      range.selectNodeContents(element);
      const box = range.getBoundingClientRect();
      return { x: box.x, y: box.y, width: box.width, height: box.height, elementWidth: element.getBoundingClientRect().width };
    })()`);
    if (Math.abs(rect.width - total) > 0.05) throw new Error(`addition text width ${rect.width} vs ${total}`);
    let x = rect.x;
    for (const ch of text) {
      const width = advance[ch];
      const name = ch === "+" ? "add_plus.png" : `add_${ch}.png`;
      const box = { x, y: rect.y, width, height: rect.height };
      const size = await capture(name, box);
      describe(name, box, size, { role: "addition", char: ch, advance: width });
      x += width;
    }
  }

  // --- overlays --------------------------------------------------------------
  await page.evaluate("(() => { document.getElementById('glyph-css').remove(); return true; })()");
  const buttons = {};
  for (const state of ["won", "over"]) {
    const message = state === "won" ? "You win!" : "Game over!";
    await host(`<div class="game-container" style="position:absolute;left:30px;top:30px;margin:0;background:transparent!important;">
      <div class="grid-container" style="display:none!important;"></div>
      <div class="tile-container" style="display:none!important;"></div>
      <div class="game-message game-${state}" style="display:block!important;opacity:1!important;animation:none!important;">
        <p>${message}</p>
        <div class="lower">
          <a class="keep-playing-button">Keep going</a>
          <a class="retry-button">Try again</a>
        </div>
      </div>
    </div>`);
    await frame();
    const rect = await page.evaluate("(() => { const r = document.querySelector('#asset-host .game-container').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; })()");
    if (Math.abs(rect.width - 500) > 0.01 || Math.abs(rect.height - 500) > 0.01) throw new Error(`overlay ${state} measured ${rect.width}x${rect.height}`);
    const name = `overlay_${state}.png`;
    const size = await capture(name, rect);
    const offsetX = rect.x - metrics.game.x;
    const offsetY = rect.y - metrics.game.y;
    const hit = await page.evaluate(`(() => {
      const result = {};
      for (const cls of ['keep-playing-button', 'retry-button']) {
        const node = document.querySelector('#asset-host .' + cls);
        const r = node.getBoundingClientRect();
        const style = getComputedStyle(node);
        result[cls] = style.display === 'none' ? null : { x: r.x + ${offsetX}, y: r.y + ${offsetY}, width: r.width, height: r.height };
      }
      return result;
    })()`);
    buttons[state] = hit;
    describe(name, rect, size, { role: "overlay", state, buttons: hit });
  }

  // --- backdrop --------------------------------------------------------------
  await page.resize(480, 360, 4);
  await page.goto(`${server.url}/backdrop.html`);
  let ready = false;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    ready = await page.evaluate(`(async () => {
      const frame = document.getElementById('page');
      if (!frame || !frame.contentDocument || document.title !== 'backdrop-ready') return false;
      await frame.contentDocument.fonts.ready;
      return frame.contentDocument.fonts.status === 'loaded';
    })()`);
    if (ready) break;
    await sleep(50);
  }
  if (!ready) throw new Error("backdrop.html did not become ready");
  await sleep(100);
  {
    const buffer4 = await page.screenshot({ omitBackground: false });
    if (buffer4.readUInt32BE(16) !== 1920 || buffer4.readUInt32BE(20) !== 1440) {
      throw new Error(`4x backdrop is ${buffer4.readUInt32BE(16)}x${buffer4.readUInt32BE(20)}, expected 1920x1440`);
    }
    // scratch-vm normalizes every bitmap costume to bitmapResolution 2.
    // The Stage wears the backdrop at 100%, so its PNG is 2 pixels per stage
    // unit; the board's costumes are scaled to 50% and keep the 4x textures.
    await page.resize(480, 360, 2);
    await page.goto(`${server.url}/backdrop.html`);
    ready = false;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      ready = await page.evaluate(`(async () => {
        const frame = document.getElementById('page');
        if (!frame || !frame.contentDocument || document.title !== 'backdrop-ready') return false;
        await frame.contentDocument.fonts.ready;
        return frame.contentDocument.fonts.status === 'loaded';
      })()`);
      if (ready) break;
      await sleep(50);
    }
    if (!ready) throw new Error("backdrop.html did not become ready at 2x");
    await sleep(100);
    const buffer = await page.screenshot({ omitBackground: false });
    const name = "backdrop.png";
    writeFileSync(join(ASSETS, name), buffer);
    const size = pngSize(buffer);
    if (size.width !== 960 || size.height !== 720) {
      throw new Error(`backdrop is ${size.width}x${size.height}, expected 960x720`);
    }
    assets.backdrop = {
      file: name,
      pageWidth: 480, pageHeight: 360,
      pixelWidth: size.width, pixelHeight: size.height,
      role: "backdrop",
    };
  }

  writeFileSync(join(HERE, "assets.json"), JSON.stringify({ scale: S, page: PAGE, metrics, advances: ADVANCE, panelAssets, assets }, null, 2) + "\n");
  console.log(`wrote ${Object.keys(assets).length} assets to ${ASSETS}`);
  console.log(JSON.stringify({
    fontReady: metrics.fontReady,
    digitAdvance: metrics.digits[0],
    plusAdvance: metrics.plus,
    score1: metrics.score,
    best1: metrics.best,
    button: metrics.button,
    game: metrics.game,
    grid: metrics.grid,
    cell: metrics.cell,
    buttons,
    sampleTile: { pixelWidth: assets["tile_2.png"].pixelWidth, stageX: assets["tile_2.png"].stageX, size: assets["tile_2.png"].size },
    samplePanel: { pixelWidth: assets["score_panel_1_0.png"].pixelWidth, pixelHeight: assets["score_panel_1_0.png"].pixelHeight },
    sampleDigit: { pixelWidth: assets["digit_0.png"].pixelWidth, pixelHeight: assets["digit_0.png"].pixelHeight, width: assets["digit_0.png"].width },
    sampleAdd: { plus: assets["add_plus.png"], zero: assets["add_0.png"] },
  }, null, 2));
} finally {
  await browser.close();
  await server.close();
}
