import { dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { serve, openBrowser } from "./cdp.mjs";
const server = await serve(dirname(fileURLToPath(import.meta.url)));
const page = await openBrowser({ width: 528, height: 1220, deviceScaleFactor: 4 });
try {
  await page.goto(`${server.url}/page.html`);
  await page.evaluate("document.fonts.ready.then(() => true)");
  const out = await page.evaluate(`(() => {
    const result = {};
    const panel = document.querySelector('.score-container');
    const add = document.createElement('div');
    add.className = 'score-addition';
    add.textContent = '+0123456789';
    panel.appendChild(add);
    const pr = panel.getBoundingClientRect();
    const ar = add.getBoundingClientRect();
    const cs = getComputedStyle(add);
    result.panel = { x: pr.x, y: pr.y, width: pr.width, height: pr.height };
    result.add = { x: ar.x, y: ar.y, width: ar.width, height: ar.height, top: cs.top, right: cs.right, position: cs.position, lineHeight: cs.lineHeight };
    const range = document.createRange();
    range.selectNodeContents(add);
    const rr = range.getBoundingClientRect();
    result.range = { x: rr.x, y: rr.y, width: rr.width, height: rr.height };
    const node = add.firstChild;
    result.ranges = [];
    for (let i = 0; i < node.data.length; i += 1) {
      const r = document.createRange();
      r.setStart(node, i);
      r.setEnd(node, i + 1);
      const b = r.getBoundingClientRect();
      result.ranges.push({ ch: node.data[i], x: b.x, y: b.y, width: b.width, height: b.height });
    }
    result.canvas = (() => {
      const c = document.createElement('canvas').getContext('2d');
      c.font = getComputedStyle(add).font;
      const d = [];
      for (let i = 0; i < 10; i += 1) d.push(c.measureText(String(i)).width);
      return { font: c.font, digits: d, plus: c.measureText('+').width };
    })();
    result.panelStyle = { position: getComputedStyle(panel).position };
    result.panelParent = { position: getComputedStyle(panel.parentElement).position, class: panel.parentElement.className };
    const parent = panel.parentElement;
    result.parent = { x: parent.getBoundingClientRect().x, y: parent.getBoundingClientRect().y, width: parent.getBoundingClientRect().width, height: parent.getBoundingClientRect().height, position: getComputedStyle(parent).position };
    return result;
  })()`);
  console.log(JSON.stringify(out, null, 2));
} finally { await page.close(); await server.close(); }
