#!/usr/bin/env node
/**
 * Run the built case example in a real Scratch VM and check both the
 * `case::engine` answers and the picture `lib/penfont` draws.
 *
 *   cargo run -p raven -- build -m examples/raven/case/raven.toml --debug
 *   node examples/raven/case/tools/check.mjs
 *
 * The check drives the project through its four preloaded words and through
 * typed answers, reads the project variables back from the VM, checks the
 * strokes the pen recorded, and writes `dist/shot-*.png` screenshots that are
 * rendered from those recorded strokes on the same paper colour the backdrop
 * wears.
 */

import { createRequire } from "node:module";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";
import { loadVm } from "../../../../tools/vm-root.mjs";

const require = createRequire(import.meta.url);
const Module = require("module");

const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (request === "@scratch/scratch-svg-renderer") {
    return {
      sanitizeSvg: { sanitizeByteStream: (data) => data },
      loadSvgString: () => Promise.resolve(),
      serializeSvgToString: () => "",
    };
  }
  return originalLoad.call(this, request, parent, isMain);
};

let VirtualMachine;
try {
  ({ VirtualMachine } = loadVm());
} catch (error) {
  console.error(error.message);
  process.exit(2);
}

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const FRAME_MS = 1000 / 30;
const STAGE_W = 480;
const STAGE_H = 360;
const PAPER = [0xf7, 0xf3, 0xe8];

// ---------------------------------------------------------------------------
// Recording renderer
// ---------------------------------------------------------------------------

let nextId = 1;
const skins = new Map();
const drawables = new Map();
let ink = [];
let strokes = [];
let clears = 0;
let stamps = 0;
let penSize = 1;

const renderer = {
  setLayerGroupOrdering() {},
  createSVGSkin(svg) {
    const id = nextId++;
    const m = /<svg\b[^>]*\bwidth="([\d.]+)"[^>]*\bheight="([\d.]+)"/.exec(svg);
    skins.set(id, { w: m ? Number(m[1]) : 1, h: m ? Number(m[2]) : 1, rc: [0, 0] });
    return id;
  },
  createBitmapSkin() {
    const id = nextId++;
    skins.set(id, { w: 1, h: 1, rc: [0.5, 0.5] });
    return id;
  },
  createTextSkin() {
    return nextId++;
  },
  createPenSkin() {
    return nextId++;
  },
  destroySkin(id) {
    skins.delete(id);
  },
  updateSVGSkin() {},
  updateBitmapSkin() {},
  updateTextSkin() {},
  getSkinSize(id) {
    const s = skins.get(id);
    return s ? [s.w, s.h] : [0, 0];
  },
  getSkinRotationCenter(id) {
    const s = skins.get(id);
    return s ? s.rc.slice() : [0, 0];
  },
  getNativeSize() {
    return [STAGE_W, STAGE_H];
  },
  createDrawable() {
    const id = nextId++;
    drawables.set(id, { position: [0, 0], scale: 1 });
    return id;
  },
  destroyDrawable(id) {
    drawables.delete(id);
  },
  updateDrawableSkinId() {},
  updateDrawablePosition(id, position) {
    const d = drawables.get(id);
    if (d) d.position = [position[0], position[1]];
  },
  updateDrawableDirectionScale(id, _direction, scale) {
    const d = drawables.get(id);
    if (d) d.scale = scale;
  },
  updateDrawableVisible() {},
  updateDrawableEffect() {},
  setDrawableOrder() {},
  getDrawableOrder() {
    return 0;
  },
  getFencedPositionOfDrawable(id, position) {
    const d = drawables.get(id);
    const skin = d && skins.get(d.skinId);
    if (!d || !skin) return [position[0], position[1]];
    const w = skin.w * d.scale;
    const h = skin.h * d.scale;
    const inset = Math.floor(Math.min(w, h) / 2);
    const bx = 240 - Math.min(15, inset);
    const by = 180 - Math.min(15, inset);
    let x = position[0];
    let y = position[1];
    const left = d.position[0] - w / 2;
    const right = d.position[0] + w / 2;
    const top = d.position[1] + h / 2;
    const bottom = d.position[1] - h / 2;
    const dx = x - d.position[0];
    const dy = y - d.position[1];
    if (right + dx < -bx) x = Math.ceil(d.position[0] - (bx + right));
    else if (left + dx > bx) x = Math.floor(d.position[0] + (bx - left));
    if (top + dy < -by) y = Math.ceil(d.position[1] - (by + top));
    else if (bottom + dy > by) y = Math.floor(d.position[1] + (by - bottom));
    return [x, y];
  },
  getCurrentSkinSize() {
    return [1, 1];
  },
  getBounds() {
    return { left: 0, right: 0, top: 0, bottom: 0 };
  },
  getBoundsForBubble() {
    return this.getBounds();
  },
  pick() {
    return -1;
  },
  drawableTouching() {
    return false;
  },
  drawableTouchingScratchPoint() {
    return false;
  },
  drawableTouchingScratchRect() {
    return false;
  },
  isTouchingColor() {
    return false;
  },
  isTouchingDrawables() {
    return false;
  },
  penClear() {
    ink = [];
    strokes = [];
    clears += 1;
  },
  penStamp() {
    stamps += 1;
  },
  penLine(_skin, attrs, x0, y0, x1, y1) {
    penSize = attrs.diameter;
    ink.push({ from: x0, to: x1, y: y0 });
    strokes.push({ from: x0, to: x1, y: y0, pen: attrs.diameter, colour: attrs.color4f.slice() });
    if (y0 !== y1) ink.push({ diagonal: true, y0, y1 });
  },
  penPoint(_skin, attrs, x, y) {
    penSize = attrs.diameter;
    strokes.push({ from: x, to: x, y, pen: attrs.diameter, colour: attrs.color4f.slice() });
  },
  draw() {},
};

// ---------------------------------------------------------------------------
// PNG output: the paper, plus the pen's recorded strokes in the pen's colour
// ---------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const table = new Int32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c;
  }
  return table;
})();

function crc32(buf) {
  let c = -1;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}

function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, "ascii");
  const tail = Buffer.alloc(4);
  tail.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
  return Buffer.concat([head, data, tail]);
}

/** A colour PNG at `scale` device pixels per stage unit. */
function stagePNG(strokes, scale = 3) {
  const width = STAGE_W * scale;
  const height = STAGE_H * scale;
  const pixels = Buffer.alloc(width * height * 3);
  for (let i = 0; i < width * height; i += 1) {
    pixels[i * 3] = PAPER[0];
    pixels[i * 3 + 1] = PAPER[1];
    pixels[i * 3 + 2] = PAPER[2];
  }
  for (const s of strokes) {
    const x0 = (s.from + STAGE_W / 2) * scale;
    const x1 = (s.to + STAGE_W / 2) * scale;
    const y = (STAGE_H / 2 - s.y) * scale;
    const r = Math.max((s.pen / 2) * scale, 1.2);
    const rgb = s.colour.slice(0, 3).map((v) => Math.max(0, Math.min(255, Math.round(v * 255))));
    const ix0 = Math.max(0, Math.floor(Math.min(x0, x1) - r - 1));
    const ix1 = Math.min(width - 1, Math.ceil(Math.max(x0, x1) + r + 1));
    const iy0 = Math.max(0, Math.floor(y - r - 1));
    const iy1 = Math.min(height - 1, Math.ceil(y + r + 1));
    for (let iy = iy0; iy <= iy1; iy += 1) {
      const py = iy + 0.5;
      const dy = py - y;
      for (let ix = ix0; ix <= ix1; ix += 1) {
        const px = ix + 0.5;
        const dx = px - Math.min(Math.max(px, x0), x1);
        if (dx * dx + dy * dy <= r * r) {
          const o = (iy * width + ix) * 3;
          pixels[o] = rgb[0];
          pixels[o + 1] = rgb[1];
          pixels[o + 2] = rgb[2];
        }
      }
    }
  }
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    raw[y * (width * 3 + 1)] = 0;
    pixels.copy(raw, y * (width * 3 + 1) + 1, y * width * 3, (y + 1) * width * 3);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** A binary mask of the pixels the recorded strokes cover at 1 stage pixel per unit. */
function stageMask(strokes) {
  const mask = new Uint8Array(STAGE_W * STAGE_H);
  for (const s of strokes) {
    const x0 = Math.min(s.from, s.to);
    const x1 = Math.max(s.from, s.to);
    const r = s.pen / 2;
    const ix0 = Math.max(0, Math.floor(x0 + STAGE_W / 2 - r - 1));
    const ix1 = Math.min(STAGE_W - 1, Math.ceil(x1 + STAGE_W / 2 + r + 1));
    const iy0 = Math.max(0, Math.floor(STAGE_H / 2 - s.y - r - 1));
    const iy1 = Math.min(STAGE_H - 1, Math.ceil(STAGE_H / 2 - s.y + r + 1));
    for (let iy = iy0; iy <= iy1; iy += 1) {
      const dy = STAGE_H / 2 - (iy + 0.5) - s.y;
      for (let ix = ix0; ix <= ix1; ix += 1) {
        const p = ix + 0.5 - STAGE_W / 2;
        const dx = p - Math.min(Math.max(p, x0), x1);
        if (dx * dx + dy * dy <= r * r) mask[iy * STAGE_W + ix] = 1;
      }
    }
  }
  return mask;
}

function changedPixels(a, b) {
  let n = 0;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) n += 1;
  return n;
}

// ---------------------------------------------------------------------------
// Run the project
// ---------------------------------------------------------------------------

const vm = new VirtualMachine();
vm.attachRenderer(renderer);

const buffer = readFileSync(join(root, "dist", "case.sb3"));
await vm.loadProject(buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength));

let answer = null;
vm.runtime.on("QUESTION", (q) => {
  if (q === null || answer === null) return;
  const reply = answer;
  setTimeout(() => vm.runtime.emit("ANSWER", reply), 0);
});

async function spin(frames = 1) {
  for (let i = 0; i < frames; i += 1) {
    const began = Date.now();
    vm.runtime._step();
    const left = FRAME_MS - (Date.now() - began);
    if (left > 0) await new Promise((resolve) => setTimeout(resolve, left));
  }
}

// Raven keeps every target variable in the stage's `_vms` list. The slot of
// each field is read out of the kept raven-asm, which is also the source the
// emitted blocks came from, so this stays true if the compiler renumbers cells.
const asm = readFileSync(join(root, "dist", "asm", "src", "sprites", "Case.rasm"), "utf8");
const measureAll = /proc measure_all\(\) warp \{\s*data_replaceitemoflist\(\d+, "_vms", data_itemoflist\((\d+), "_vms"\)\);\s*data_replaceitemoflist\(\d+, "_vms", data_itemoflist\((\d+), "_vms"\)\);/.exec(asm);
if (!measureAll) throw new Error("Case.rasm has no measure_all prologue");
const slotOf = (pattern, what) => {
  const m = pattern.exec(asm);
  if (!m) throw new Error(`Case.rasm has no ${what} slot`);
  return Number(m[1]);
};
const slots = {
  given: Number(measureAll[1]),
  target: Number(measureAll[2]),
  exact: slotOf(/data_replaceitemoflist\((\d+), "_vms", operator_equals\(data_itemoflist\(\d+, "_vms"\), data_itemoflist\(\d+, "_vms"\)\)\)/, "exact"),
  key: slotOf(/operator_join\("case::cs_fold! : ", data_itemoflist\((\d+), "_vms"\)\)/, "fold key"),
  code: slotOf(/operator_join\("first code     : ", data_itemoflist\((\d+), "_vms"\)\)/, "code"),
  upper: slotOf(/operator_join\("cs_find! upper : ", data_itemoflist\((\d+), "_vms"\)\)/, "find upper"),
  lower: slotOf(/operator_join\("cs_find! lower : ", data_itemoflist\((\d+), "_vms"\)\)/, "find lower"),
};

const stage = vm.runtime.getTargetForStage();
const vmsVariable = Object.values(stage.variables).find((v) => v.name === "_vms");
if (!vmsVariable) throw new Error("the stage has no _vms list");
function variable(name) {
  const slot = slots[name];
  if (!slot) throw new Error(`no variable ${name}`);
  return vmsVariable.value[slot - 1];
}

const snapshot = () => ({ ink: ink.slice(), strokes: strokes.slice(), penSize });

async function settle(limit = 300) {
  const before = clears;
  let last = -1;
  let quiet = 0;
  for (let spent = 0; spent < limit; spent += 1) {
    await spin(1);
    if (clears === before) continue;
    const n = strokes.length;
    if (n === 0) continue;
    if (n === last) {
      quiet += 1;
      if (quiet >= 3) return;
    } else {
      quiet = 0;
    }
    last = n;
  }
  throw new Error("the page never settled");
}

async function tap(key) {
  vm.postIOData("keyboard", { key, isDown: true });
  vm.postIOData("keyboard", { key, isDown: false });
  await settle();
}

vm.runtime.currentStepTime = FRAME_MS;
vm.greenFlag();
await spin(5);

const failures = [];
const check = (ok, message) => {
  if (!ok) failures.push(message);
};

let page = snapshot();
function shot(name, state) {
  writeFileSync(join(root, "dist", name), stagePNG(state.strokes));
  return stageMask(state.strokes);
}

const pages = [];
pages.push({ name: "1-raven", state: page, mask: shot("shot-1-raven.png", page) });

function expectState(label, given, exact, key, code, upper, lower) {
  const got = {
    given: variable("given"),
    exact: variable("exact"),
    key: variable("key"),
    code: Number(variable("code")),
    upper: Number(variable("upper")),
    lower: Number(variable("lower")),
  };
  if (got.given !== given) failures.push(`${label}: cf_given ${JSON.stringify(got.given)}, expected ${JSON.stringify(given)}`);
  if (got.exact !== exact) failures.push(`${label}: cf_exact ${got.exact}, expected ${exact}`);
  if (got.key !== key) failures.push(`${label}: cf_key ${JSON.stringify(got.key)}, expected ${JSON.stringify(key)}`);
  if (got.code !== code) failures.push(`${label}: cf_code ${got.code}, expected ${code}`);
  if (got.upper !== upper) failures.push(`${label}: cs_find upper ${got.upper}, expected ${upper}`);
  if (got.lower !== lower) failures.push(`${label}: cs_find lower ${got.lower}, expected ${lower}`);
  return got;
}

expectState("opening page", "Raven", true, "RUalvlelnl", 18, 15, 28);

for (const [key, given, exact, fold, code, file] of [
  ["2", "raven", false, "rlalvlelnl", 44, "shot-2-raven-lower.png"],
  ["3", "RAVEN", false, "RUAUVUEUNU", 18, "shot-3-RAVEN.png"],
  ["4", "Ravens", false, "RUalvlelnlsl", 18, "shot-4-Ravens.png"],
]) {
  await tap(key);
  page = snapshot();
  pages.push({ name: file.replace(/^shot-|\.png$/g, ""), state: page, mask: shot(file, page) });
  expectState(`preset ${key}`, given, exact, fold, code, 15, 28);
}

// Type a word through the project's own ask-and-wait path.
answer = "raven";
await tap(" ");
page = snapshot();
pages.push({ name: "5-typed-raven", state: page, mask: shot("shot-5-typed-raven.png", page) });
expectState("typed raven", "raven", false, "rlalvlelnl", 44, 15, 28);

answer = "Raven";
await tap(" ");
page = snapshot();
expectState("typed Raven", "Raven", true, "RUalvlelnl", 18, 15, 28);

// And back to the exact preset by key.
await tap("1");
expectState("back to 1", "Raven", true, "RUalvlelnl", 18, 15, 28);
vm.stopAll();

// ---------------------------------------------------------------------------
// Verdicts
// ---------------------------------------------------------------------------

if (stamps !== 0) failures.push(`the sprite stamped ${stamps} time(s); every mark must come from the pen`);

const sprite = vm.runtime.targets.find((t) => !t.isStage && t.getName() === "Case");
if (!sprite) failures.push("there is no Case sprite");
else if (sprite.visible) failures.push("the Case sprite is visible; it has no picture and must stay hidden");

for (const { name, state } of pages) {
  if (state.strokes.length < 100) failures.push(`${name}: only ${state.strokes.length} strokes were drawn`);
  if (state.ink.some((l) => l.diagonal)) failures.push(`${name}: a diagonal pen move was recorded`);
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const s of state.strokes) {
    minX = Math.min(minX, s.from, s.to);
    maxX = Math.max(maxX, s.from, s.to);
    minY = Math.min(minY, s.y - s.pen / 2);
    maxY = Math.max(maxY, s.y + s.pen / 2);
  }
  if (minX < -240 || maxX > 240 || minY < -180 || maxY > 180) {
    failures.push(`${name}: ink leaves the stage (x ${minX}..${maxX}, y ${minY}..${maxY})`);
  }
}

// The two pictures have to be different pictures: Scratch's own "=" folds
// case, so the VM's variables cannot tell Raven from raven apart on the screen.
const diff = changedPixels(pages[0].mask, pages[1].mask);
if (diff < 200) failures.push(`Raven and raven drew almost the same stage (${diff} pixels differ)`);
if (changedPixels(pages[1].mask, pages[3].mask) < 200) {
  failures.push("raven and Ravens drew almost the same stage");
}

console.log(`built      dist/case.sb3`);
console.log(`pages      ${pages.length} screenshots, ${pages.map((p) => p.name).join(", ")}`);
console.log(`strokes    ${pages.map((p) => p.state.strokes.length).join(", ")}`);
console.log(`Raven vs raven: ${diff} pixels differ`);
console.log(`wrote      dist/shot-1-raven.png, shot-2-raven-lower.png, shot-3-RAVEN.png, shot-4-Ravens.png, shot-5-typed-raven.png`);
if (failures.length) {
  for (const f of failures) console.error(`FAIL  ${f}`);
  process.exit(1);
}
console.log("PASS");
process.exit(0);
