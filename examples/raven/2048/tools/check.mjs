#!/usr/bin/env node
/**
 * Run the built 2048 example in a real Scratch VM, against an independent
 * implementation of Gabriele Cirulli's GameManager, and render the pen layer
 * the VM actually asks the renderer to stamp.
 *
 *   node examples/raven/2048/tools/assets.mjs
 *   node examples/raven/2048/tools/codegen.mjs
 *   cargo run -p raven -- build -m examples/raven/2048/raven.toml --debug
 *   node examples/raven/2048/tools/check.mjs
 *
 * The pen layer is rasterised at two pixels per stage unit (the resolution of
 * a Scratch 3 HiDPI bitmap costume), with the original page's CSS frozen into
 * the generated bitmap assets. The checker drives keys, pointer swipes and
 * button clicks through the VM's own input devices, reads the board and the
 * score back from the stamps the pen recorded, and writes the screenshots it
 * checked to `dist/`.
 */

import { createRequire } from "node:module";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync, inflateSync } from "node:zlib";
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
let vmRoot;
try {
  ({ VirtualMachine, root: vmRoot } = loadVm());
} catch (error) {
  console.error(error.message);
  process.exit(2);
}

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const FRAME_MS = 1000 / 30;
const STAGE_W = 480;
const STAGE_H = 360;
const RES = 2;
const OUT_W = STAGE_W * RES;
const OUT_H = STAGE_H * RES;

// ---------------------------------------------------------------------------
// PNG: decode the assets the VM loads, encode the screenshots it stamps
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

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

function decodePng(buffer) {
  if (buffer.toString("ascii", 1, 4) !== "PNG") throw new Error("not a PNG");
  let at = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let interlace = 0;
  const idat = [];
  while (at < buffer.length) {
    const length = buffer.readUInt32BE(at);
    const type = buffer.toString("ascii", at + 4, at + 8);
    const data = buffer.subarray(at + 8, at + 8 + length);
    at += 12 + length;
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
      interlace = data[12];
    } else if (type === "IDAT") {
      idat.push(data);
    } else if (type === "IEND") {
      break;
    }
  }
  if (bitDepth !== 8 || (colorType !== 6 && colorType !== 2) || interlace !== 0) {
    throw new Error(`unsupported PNG (depth ${bitDepth}, colour ${colorType}, interlace ${interlace})`);
  }
  const channels = colorType === 6 ? 4 : 3;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  const pixels = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y += 1) {
    const filter = raw[y * (stride + 1)];
    const line = y * (stride + 1) + 1;
    for (let x = 0; x < stride; x += 1) {
      const now = raw[line + x];
      const left = x >= channels ? pixels[y * stride + x - channels] : 0;
      const up = y > 0 ? pixels[(y - 1) * stride + x] : 0;
      const upLeft = x >= channels && y > 0 ? pixels[(y - 1) * stride + x - channels] : 0;
      let v;
      if (filter === 0) v = now;
      else if (filter === 1) v = now + left;
      else if (filter === 2) v = now + up;
      else if (filter === 3) v = now + ((left + up) >> 1);
      else if (filter === 4) v = now + paeth(left, up, upLeft);
      else throw new Error(`bad PNG filter ${filter}`);
      pixels[y * stride + x] = v & 0xff;
    }
  }
  if (channels === 4) return { width, height, data: pixels };
  const rgba = Buffer.alloc(width * height * 4);
  for (let i = 0; i < width * height; i += 1) {
    rgba[i * 4] = pixels[i * 3];
    rgba[i * 4 + 1] = pixels[i * 3 + 1];
    rgba[i * 4 + 2] = pixels[i * 3 + 2];
    rgba[i * 4 + 3] = 255;
  }
  return { width, height, data: rgba };
}

function encodePng(width, height, rgba) {
  const raw = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    raw[y * (width * 4 + 1)] = 0;
    rgba.copy(raw, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 6 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// The VM reads PNGs through `createImageBitmap` (bitmap costumes) in Node.
globalThis.createImageBitmap = async (blob) => {
  const bytes = Buffer.from(await blob.arrayBuffer());
  return decodePng(bytes);
};

// ---------------------------------------------------------------------------
// Recording renderer
// ---------------------------------------------------------------------------

let nextId = 1;
const skins = new Map();
const drawables = new Map();
let penStamps = [];
let clears = 0;
let skinNames = new Map();
let stageSkinId = -1;

function premultiplied(skin) {
  if (!skin.pm) {
    const { width, height, data } = skin.image;
    const pm = new Float32Array(width * height * 4);
    for (let i = 0; i < width * height; i += 1) {
      const a = data[i * 4 + 3] / 255;
      pm[i * 4] = data[i * 4] * a;
      pm[i * 4 + 1] = data[i * 4 + 1] * a;
      pm[i * 4 + 2] = data[i * 4 + 2] * a;
      pm[i * 4 + 3] = data[i * 4 + 3];
    }
    skin.pm = pm;
  }
  return skin.pm;
}

/** Bilinear, premultiplied-alpha sample of a skin at texture coordinates. */
function sampleSkin(skin, u, v, out) {
  const { width, height } = skin.image;
  const pm = premultiplied(skin);
  const x0 = Math.floor(u - 0.5);
  const y0 = Math.floor(v - 0.5);
  const fx = u - 0.5 - x0;
  const fy = v - 0.5 - y0;
  out[0] = out[1] = out[2] = out[3] = 0;
  for (let dy = 0; dy <= 1; dy += 1) {
    const y = y0 + dy;
    if (y < 0 || y >= height) continue;
    const wy = dy ? fy : 1 - fy;
    for (let dx = 0; dx <= 1; dx += 1) {
      const x = x0 + dx;
      if (x < 0 || x >= width) continue;
      const w = (dx ? fx : 1 - fx) * wy;
      const o = (y * width + x) * 4;
      out[0] += pm[o] * w;
      out[1] += pm[o + 1] * w;
      out[2] += pm[o + 2] * w;
      out[3] += pm[o + 3] * w;
    }
  }
}

function stampInto(pixels, skin, position, scaleX, scaleY, ghost) {
  const sx = scaleX / 100;
  const sy = scaleY / 100;
  const left = (position[0] - skin.rc[0] * sx + STAGE_W / 2) * RES;
  const top = (STAGE_H / 2 - (position[1] + skin.rc[1] * sy)) * RES;
  const dw = skin.w * sx * RES;
  const dh = skin.h * sy * RES;
  const aFactor = Math.max(0, 1 - ghost / 100);
  if (aFactor <= 0 || dw <= 0 || dh <= 0) return;
  const ix0 = Math.max(0, Math.floor(left));
  const ix1 = Math.min(OUT_W - 1, Math.ceil(left + dw) - 1);
  const iy0 = Math.max(0, Math.floor(top));
  const iy1 = Math.min(OUT_H - 1, Math.ceil(top + dh) - 1);
  const s = [0, 0, 0, 0];
  for (let iy = iy0; iy <= iy1; iy += 1) {
    const v = ((iy + 0.5 - top) / dh) * skin.image.height;
    for (let ix = ix0; ix <= ix1; ix += 1) {
      const u = ((ix + 0.5 - left) / dw) * skin.image.width;
      sampleSkin(skin, u, v, s);
      const sa = (s[3] / 255) * aFactor;
      if (sa <= 0) continue;
      const o = (iy * OUT_W + ix) * 4;
      const keep = 1 - sa;
      pixels[o] = s[0] * aFactor + pixels[o] * keep;
      pixels[o + 1] = s[1] * aFactor + pixels[o + 1] * keep;
      pixels[o + 2] = s[2] * aFactor + pixels[o + 2] * keep;
      pixels[o + 3] = s[3] * aFactor + pixels[o + 3] * keep;
    }
  }
}

const renderer = {
  setLayerGroupOrdering() {},
  setLayerGrouping() {},
  createSVGSkin(svg, center) {
    const id = nextId++;
    const m = /<svg\b[^>]*\bwidth="([\d.]+)"[^>]*\bheight="([\d.]+)"/.exec(svg);
    const w = m ? Number(m[1]) : 1;
    const h = m ? Number(m[2]) : 1;
    skins.set(id, { id, w, h, rc: center ? center.slice() : [w / 2, h / 2], image: null });
    return id;
  },
  createBitmapSkin(image, resolution, center) {
    const id = nextId++;
    const res = resolution || 2;
    const w = image.width / res;
    const h = image.height / res;
    skins.set(id, {
      id,
      w,
      h,
      rc: center ? center.slice() : [w / 2, h / 2],
      image: { width: image.width, height: image.height, data: Buffer.from(image.data) },
    });
    return id;
  },
  createTextSkin() {
    const id = nextId++;
    skins.set(id, { id, w: 1, h: 1, rc: [0.5, 0.5], image: null });
    return id;
  },
  createPenSkin() {
    const id = nextId++;
    skins.set(id, { id, kind: "pen", w: STAGE_W, h: STAGE_H, rc: [0, 0], image: null });
    return id;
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
    drawables.set(id, { position: [0, 0], direction: 90, scale: [100, 100], visible: true, effects: {}, skinId: 0 });
    return id;
  },
  destroyDrawable(id) {
    drawables.delete(id);
  },
  updateDrawableSkinId(id, skinId) {
    const d = drawables.get(id);
    if (d) d.skinId = skinId;
  },
  updateDrawablePosition(id, position) {
    const d = drawables.get(id);
    if (d) d.position = [position[0], position[1]];
  },
  updateDrawableDirection(id, direction) {
    const d = drawables.get(id);
    if (d) d.direction = direction;
  },
  updateDrawableScale(id, scale) {
    const d = drawables.get(id);
    if (d) d.scale = [scale[0], scale[1]];
  },
  updateDrawableDirectionScale(id, direction, scale) {
    const d = drawables.get(id);
    if (d) {
      d.direction = direction;
      d.scale = [scale[0], scale[1]];
    }
  },
  updateDrawableVisible(id, visible) {
    const d = drawables.get(id);
    if (d) d.visible = visible;
  },
  updateDrawableEffect(id, effect, value) {
    const d = drawables.get(id);
    if (d) d.effects[effect] = value;
  },
  updateDrawableProperties(id, properties) {
    const d = drawables.get(id);
    if (!d) return;
    for (const [key, value] of Object.entries(properties)) {
      if (key === "skinId") d.skinId = value;
      else if (key === "position") d.position = [value[0], value[1]];
      else if (key === "direction") d.direction = value;
      else if (key === "scale") d.scale = [value[0], value[1]];
      else if (key === "size") d.scale = [value, value];
      else if (key === "visible") d.visible = value;
    }
  },
  setDrawableOrder() {},
  getDrawableOrder() {
    return 0;
  },
  getFencedPositionOfDrawable(_id, position) {
    return [position[0], position[1]];
  },
  getCurrentSkinSize(id) {
    const d = drawables.get(id);
    const s = d && skins.get(d.skinId);
    return s ? [s.w, s.h] : [0, 0];
  },
  getBounds() {
    return { left: 0, right: 0, top: 0, bottom: 0 };
  },
  getBoundsForBubble() {
    return { left: 0, right: 0, top: 0, bottom: 0 };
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
    penStamps = [];
    clears += 1;
  },
  penStamp(_penSkinId, drawableId) {
    const d = drawables.get(drawableId);
    const skin = d && skins.get(d.skinId);
    if (!d || !skin || !skin.image) return;
    penStamps.push({
      name: skinNames.get(d.skinId) || "",
      x: d.position[0],
      y: d.position[1],
      size: d.scale[0],
      ghost: Number(d.effects.ghost || 0),
      skinId: d.skinId,
    });
  },
  penLine() {},
  penPoint() {},
  draw() {},
  penSnapshot(name) {
    const pixels = new Float32Array(OUT_W * OUT_H * 4);
    for (const stamp of penStamps) {
      const skin = skins.get(stamp.skinId);
      if (skin && skin.image) stampInto(pixels, skin, [stamp.x, stamp.y], stamp.size, stamp.size, stamp.ghost);
    }
    const stageSkin = skins.get(stageSkinId);
    const out = Buffer.alloc(OUT_W * OUT_H * 4);
    const backdrop = stageSkin && stageSkin.image;
    if (!backdrop || backdrop.width !== OUT_W || backdrop.height !== OUT_H) {
      throw new Error("the stage backdrop is not a 960x720 bitmap");
    }
    for (let i = 0; i < OUT_W * OUT_H; i += 1) {
      const a = pixels[i * 4 + 3] / 255;
      const keep = 1 - a;
      const r = pixels[i * 4] + backdrop.data[i * 4] * keep;
      const g = pixels[i * 4 + 1] + backdrop.data[i * 4 + 1] * keep;
      const b = pixels[i * 4 + 2] + backdrop.data[i * 4 + 2] * keep;
      out[i * 4] = Math.max(0, Math.min(255, Math.round(r)));
      out[i * 4 + 1] = Math.max(0, Math.min(255, Math.round(g)));
      out[i * 4 + 2] = Math.max(0, Math.min(255, Math.round(b)));
      out[i * 4 + 3] = 255;
    }
    if (name) writeFileSync(join(root, "dist", name), encodePng(OUT_W, OUT_H, out));
    return out;
  },
};

// ---------------------------------------------------------------------------
// An independent 2048, following the original game_manager.js and grid.js
// ---------------------------------------------------------------------------

function seeded(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

class Reference2048 {
  constructor(rng) {
    this.rng = rng;
    this.best = 0;
    this.newGame();
  }
  newGame() {
    this.cells = Array.from({ length: 4 }, () => Array(4).fill(null));
    this.score = 0;
    this.over = false;
    this.won = false;
    this.keepPlaying = false;
    this.addRandomTile();
    this.addRandomTile();
  }
  /** Place a known board without adding random tiles (for win-path tests). */
  inject(grid, score = 0) {
    this.cells = Array.from({ length: 4 }, () => Array(4).fill(null));
    for (let y = 0; y < 4; y += 1) {
      for (let x = 0; x < 4; x += 1) {
        if (grid[y][x]) this.cells[x][y] = { x, y, value: grid[y][x], mergedFrom: null };
      }
    }
    this.score = score;
    this.over = false;
    this.won = false;
    this.keepPlaying = false;
  }
  available() {
    const cells = [];
    for (let x = 0; x < 4; x += 1) {
      for (let y = 0; y < 4; y += 1) {
        if (!this.cells[x][y]) cells.push({ x, y });
      }
    }
    return cells;
  }
  addRandomTile() {
    const cells = this.available();
    if (!cells.length) return;
    const value = this.rng() < 0.9 ? 2 : 4;
    const cell = cells[Math.floor(this.rng() * cells.length)];
    this.cells[cell.x][cell.y] = { x: cell.x, y: cell.y, value, mergedFrom: null };
  }
  within(x, y) {
    return x >= 0 && x < 4 && y >= 0 && y < 4;
  }
  movesAvailable() {
    if (this.available().length) return true;
    for (let x = 0; x < 4; x += 1) {
      for (let y = 0; y < 4; y += 1) {
        const v = this.cells[x][y].value;
        if (x < 3 && this.cells[x + 1][y].value === v) return true;
        if (y < 3 && this.cells[x][y + 1].value === v) return true;
      }
    }
    return false;
  }
  move(direction) {
    if (this.over || (this.won && !this.keepPlaying)) return false;
    const vectors = { 0: [0, -1], 1: [1, 0], 2: [0, 1], 3: [-1, 0] };
    const vector = vectors[direction];
    const xs = [0, 1, 2, 3];
    const ys = [0, 1, 2, 3];
    if (vector[0] === 1) xs.reverse();
    if (vector[1] === 1) ys.reverse();
    let moved = false;
    for (const row of this.cells) for (const tile of row) if (tile) tile.mergedFrom = null;
    for (const x of xs) {
      for (const y of ys) {
        const tile = this.cells[x][y];
        if (!tile) continue;
        let previous = { x, y };
        let next = { x: x + vector[0], y: y + vector[1] };
        while (this.within(next.x, next.y) && !this.cells[next.x][next.y]) {
          previous = next;
          next = { x: previous.x + vector[0], y: previous.y + vector[1] };
        }
        const other = this.within(next.x, next.y) ? this.cells[next.x][next.y] : null;
        if (other && other.value === tile.value && !other.mergedFrom) {
          const merged = { x: next.x, y: next.y, value: tile.value * 2, mergedFrom: [tile, other] };
          this.cells[next.x][next.y] = merged;
          this.cells[x][y] = null;
          tile.x = next.x;
          tile.y = next.y;
          this.score += merged.value;
          if (merged.value === 2048) this.won = true;
        } else {
          this.cells[tile.x][tile.y] = null;
          this.cells[previous.x][previous.y] = tile;
          tile.x = previous.x;
          tile.y = previous.y;
        }
        if (tile.x !== x || tile.y !== y) moved = true;
      }
    }
    if (moved) {
      this.addRandomTile();
      if (!this.movesAvailable()) this.over = true;
      if (this.score > this.best) this.best = this.score;
    }
    return moved;
  }
  /** The board as cells[y][x], the order the raven project stores. */
  grid() {
    const out = Array.from({ length: 4 }, () => Array(4).fill(0));
    for (let x = 0; x < 4; x += 1) {
      for (let y = 0; y < 4; y += 1) {
        if (this.cells[x][y]) out[y][x] = this.cells[x][y].value;
      }
    }
    return out;
  }
}

// ---------------------------------------------------------------------------
// Run the project
// ---------------------------------------------------------------------------

mkdirSync(join(root, "dist"), { recursive: true });

const vmRequire = createRequire(join(vmRoot, "package.json"));
const ScratchStorage = vmRequire("scratch-storage");
const vm = new VirtualMachine();
const storage = new ScratchStorage();
vm.attachStorage(storage);
vm.attachRenderer(renderer);
let simulatedMS = Date.now();
vm.runtime.currentMSecs = simulatedMS;
// `stepThreads` refreshes the clock from `Date.now()` before every step; the
// checker replaces that with a deterministic 30 fps clock.
vm.runtime.updateCurrentMSecs = () => {
  simulatedMS += FRAME_MS;
  vm.runtime.currentMSecs = simulatedMS;
};
// Every costume is authored at bitmap resolution 2, so TurboWarp's loader never
// needs the V2 upscale adapter; it still refuses to load a bitmap without one.
vm.runtime.v2BitmapAdapter = { resize: (image) => image };

const buffer = readFileSync(join(root, "dist", "2048.sb3"));
await vm.loadProject(buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength));

for (const target of vm.runtime.targets) {
  for (const costume of target.getCostumes()) {
    if (typeof costume.skinId === "number") skinNames.set(costume.skinId, costume.name);
  }
}
const stageTarget = vm.runtime.getTargetForStage();
stageSkinId = stageTarget.getCostumes()[stageTarget.currentCostume].skinId;
const boardTarget = vm.runtime.targets.find((target) => target.isOriginal && target.getName() === "Board");
if (!boardTarget) throw new Error("the project has no Board sprite");

const failures = [];
const check = (ok, message) => {
  if (!ok) failures.push(message);
};

// The pen's redraw is lazy: `penStamps` is the latest complete picture.
function picture() {
  const panels = {};
  const tiles = {};
  const addition = [];
  const overlays = [];
  for (let i = 0; i < penStamps.length; i += 1) {
    const stamp = penStamps[i];
    const panel = /^(best|score)_panel_(\d+)_(\d+)$/.exec(stamp.name);
    if (panel) {
      const digits = [];
      for (let j = i + 1; j < penStamps.length; j += 1) {
        const d = /^digit_(\d)$/.exec(penStamps[j].name);
        if (!d) break;
        digits.push(d[1]);
      }
      panels[panel[1]] = digits.length ? Number(digits.join("")) : 0;
      continue;
    }
    const tile = /^tile_(\d+)$/.exec(stamp.name);
    if (tile && stamp.ghost < 0.01 && Math.abs(stamp.size - 49.9878) < 0.05) {
      let best = -1;
      let bestD = 1e9;
      for (let x = 0; x < 4; x += 1) {
        for (let y = 0; y < 4; y += 1) {
          const cx = ((82.5 + x * 121 - 264) * (360 / 1220));
          const cy = ((610 - (342.5 + y * 121)) * (360 / 1220));
          const d = Math.hypot(stamp.x - cx, stamp.y - cy);
          if (d < bestD) {
            bestD = d;
            best = y * 4 + x;
          }
        }
      }
      if (bestD < 0.05) tiles[best] = Number(tile[1]);
      else failures.push(`tile ${stamp.name} sits at (${stamp.x}, ${stamp.y}) off the grid`);
    }
    if (stamp.name.startsWith("add_")) addition.push(stamp);
    if (stamp.name.startsWith("overlay_") && stamp.ghost < 0.5) overlays.push(stamp.name);
  }
  const grid = Array.from({ length: 4 }, () => Array(4).fill(0));
  for (const [index, value] of Object.entries(tiles)) {
    const i = Number(index);
    grid[Math.floor(i / 4)][i % 4] = value;
  }
  return { panels, grid, addition, overlays };
}

function visibleTiles() {
  const seen = {};
  for (const stamp of penStamps) {
    const m = /^tile_(\d+)$/.exec(stamp.name);
    if (m && stamp.ghost < 0.5) seen[stamp.name] = (seen[stamp.name] || 0) + 1;
  }
  return seen;
}

let steps = 0;
async function spin(frames = 1) {
  for (let i = 0; i < frames; i += 1) {
    vm.runtime._step();
    steps += 1;
    await Promise.resolve();
  }
}

async function settle(limit = 120) {
  let last = clears;
  let quiet = 0;
  for (let i = 0; i < limit; i += 1) {
    await spin(1);
    if (clears !== last) {
      last = clears;
      quiet = 0;
    } else {
      quiet += 1;
    }
    if (quiet >= 8) return;
  }
  failures.push("the picture never settled");
}

vm.runtime.currentStepTime = FRAME_MS;
const seed = 0x2048;
const vmRng = seeded(seed);
Math.random = () => {
  return vmRng();
};
const referenceRng = seeded(seed);
const reference = new Reference2048(() => referenceRng());
vm.greenFlag();
await spin(2);
await settle();

function checkState(label) {
  const got = picture();
  const want = reference.grid();
  for (let y = 0; y < 4; y += 1) {
    for (let x = 0; x < 4; x += 1) {
      check(got.grid[y][x] === want[y][x], `${label}: cell (${x},${y}) is ${got.grid[y][x]}, expected ${want[y][x]}`);
    }
  }
  check(got.panels.score === reference.score, `${label}: score ${got.panels.score}, expected ${reference.score}`);
  check(got.panels.best === reference.best, `${label}: best ${got.panels.best}, expected ${reference.best}`);
  return got;
}

const firstShot = renderer.penSnapshot("shot-1-start.png");
const initial = checkState("start");
check(initial.overlays.length === 0, "start: an overlay is already visible");
check(initial.grid.length === 4, "start: expected a four-row checked grid");
check(penStamps.length > 0, "start: the board drew no stamps");

const keys = {
  0: ["ArrowUp", "w", "k"],
  1: ["ArrowRight", "d", "l"],
  2: ["ArrowDown", "s", "j"],
  3: ["ArrowLeft", "a", "h"],
};
async function press(key, direction) {
  vm.postIOData("keyboard", { key, isDown: true });
  vm.postIOData("keyboard", { key, isDown: false });
  if (key === "r" || key === "R") reference.newGame();
  else reference.move(direction);
  await settle();
  checkState(`key ${key}`);
}

await press("ArrowLeft", 3);
await press("ArrowUp", 0);
renderer.penSnapshot("shot-2-after-keys.png");

// Page coordinates (the original 528x1220 layout) to stage coordinates.
const S = 360 / 1220;
const pageToStage = (x, y) => [(x - 264) * S, (610 - y) * S];
const canvasFromStage = ([x, y]) => [x + STAGE_W / 2, STAGE_H / 2 - y];
async function mouse(pageX, pageY, isDown) {
  const [sx, sy] = pageToStage(pageX, pageY);
  const [cx, cy] = canvasFromStage([sx, sy]);
  vm.postIOData("mouse", { x: cx, y: cy, canvasWidth: STAGE_W, canvasHeight: STAGE_H, isDown });
}
async function swipe(x0, y0, x1, y1) {
  await mouse(x0, y0, true);
  await spin(2);
  await mouse(x1, y1, true);
  await spin(2);
  await mouse(x1, y1, false);
  await settle();
}
async function tap(pageX, pageY) {
  await mouse(pageX, pageY, true);
  await spin(2);
  await mouse(pageX, pageY, false);
  await settle();
}

async function swipeAndCheck(label, x0, y0, x1, y1, direction) {
  await swipe(x0, y0, x1, y1);
  reference.move(direction);
  await settle();
  checkState(label);
}

// The original touch manager listens on .game-container (x 14..514,
// y 282..782 on the 528x1220 page). A swipe is more than 10 page pixels, and
// the larger axis wins; ties go to the vertical axis.
await swipeAndCheck("swipe down", 100, 360, 100, 620, 2);
await swipeAndCheck("swipe up", 300, 620, 300, 360, 0);
await swipeAndCheck("swipe right on a diagonal", 120, 500, 400, 600, 1);
await swipeAndCheck("swipe left on a diagonal", 400, 600, 120, 640, 3);
await swipeAndCheck("swipe up on a diagonal", 400, 650, 250, 400, 0);
// A perfect 45-degree page drag whose rounded Scratch coordinates also have
// equal deltas: the original's `abs(dx) > abs(dy)` tie goes vertical.
const stageToPage = (sx, sy) => [264 + sx / S, 610 - sy / S];
const [tieX0, tieY0] = stageToPage(-40, 40);
const [tieX1, tieY1] = stageToPage(5, -5);
await swipeAndCheck("diagonal tie is vertical", tieX0, tieY0, tieX1, tieY1, 2);
// A small drag is a click, not a swipe; on the bare board it does nothing.
await swipe(200, 500, 205, 505);
checkState("small drag is not a swipe");
renderer.penSnapshot("shot-3-after-swipe.png");

// New Game button (page 385.23,192 size 128.77x40).
await tap(450, 212);
reference.newGame();
await settle();
checkState("new game button");
renderer.penSnapshot("shot-4-new-game.png");

// Restart with R.
await press("ArrowRight", 1);
vm.postIOData("keyboard", { key: "r", isDown: true });
vm.postIOData("keyboard", { key: "r", isDown: false });
reference.newGame();
await settle();
checkState("R restart");

// Keyboard aliases W/A/S/D and Vim H/J/K/L all reach the same four moves.
for (const [key, dir] of [["w", 0], ["d", 1], ["s", 2], ["a", 3], ["k", 0], ["l", 1], ["j", 2], ["h", 3]]) {
  await press(key, dir);
  await press("r", -1);
}

// Play to game over with a fixed direction cycle, comparing every move.
const order = [2, 3, 1, 0];
let turn = 0;
let moves = 0;
while (!reference.over && moves < 2000) {
  const dir = order[turn % order.length];
  turn += 1;
  if (!reference.move(dir)) continue;
  vm.postIOData("keyboard", { key: keys[dir][0], isDown: true });
  vm.postIOData("keyboard", { key: keys[dir][0], isDown: false });
  await settle();
  checkState(`move ${moves + 1} dir ${dir}`);
  moves += 1;
}
check(reference.over, "the fixed cycle did not reach game over within 2000 moves");
await spin(80);
await settle();
const over = checkState("game over");
check(over.overlays.includes("overlay_over"), `game over: overlay was ${JSON.stringify(over.overlays)}`);
if (over.overlays.includes("overlay_over")) renderer.penSnapshot("shot-5-game-over.png");

// Try again in the game-over overlay (RETRY_OVER_X 256.265625, Y 401, 116.45x40).
await tap(314, 421);
reference.newGame();
await settle();
checkState("try again button");

// The win overlay is reached by feeding the game a board that is one move
// from 2048, then making that move. The board lives in `_vms`; read the slots
// from the kept asm so a compiler renumbering does not break this. `_heap` is
// absent because this project declares its arrays as fixed-size lists.
const winSlots = (() => {
  const asm = readFileSync(join(root, "dist", "asm", "src", "sprites", "Board.rasm"), "utf8");
  const body = /proc new_game\(\) warp \{([\s\S]*?)\n    \}\n    proc actuate/.exec(asm)?.[1];
  if (!body) throw new Error("cannot find new_game in Board.rasm");
  const cellsHandle = Number(/__vm_ensure\((\d+),/.exec(body)?.[1]);
  const rest = /data_replaceitemoflist\((\d+), "_vms", 0\);\s*data_replaceitemoflist\((\d+), "_vms", 0\);\s*data_replaceitemoflist\((\d+), "_vms", operator_equals\(1, 0\)\);\s*data_replaceitemoflist\((\d+), "_vms", operator_equals\(1, 0\)\);\s*data_replaceitemoflist\((\d+), "_vms", operator_equals\(1, 0\)\);(.*)/s.exec(body);
  if (!rest || !Number.isFinite(cellsHandle)) throw new Error("cannot read new_game slots");
  const msg = Number(/data_replaceitemoflist\((\d+), "_vms", 0\);/.exec(rest[6])?.[1]);
  return {
    cellsHandle,
    score: Number(rest[1]),
    lastScore: Number(rest[2]),
    over: Number(rest[3]),
    won: Number(rest[4]),
    keep: Number(rest[5]),
    msg,
  };
})();
const stageVars = Object.values(stageTarget.variables);
const vms = stageVars.find((v) => v.name === "_vms");
const heap = stageVars.find((v) => v.name === "_heap");
if (!vms || heap) throw new Error("2048 should have _vms and no _heap");
const setVms = (slot, value) => {
  vms.value[slot - 1] = value;
};
async function injectBoard(grid) {
  const base = Number(vms.value[winSlots.cellsHandle - 1]);
  for (let y = 0; y < 4; y += 1) {
    for (let x = 0; x < 4; x += 1) setVms(base + y * 4 + x, grid[y][x]);
  }
  setVms(winSlots.score, 0);
  setVms(winSlots.lastScore, 0);
  setVms(winSlots.over, false);
  setVms(winSlots.won, false);
  setVms(winSlots.keep, false);
  setVms(winSlots.msg, 0);
  reference.inject(grid, 0);
}

// Win, then keep going.
const nearWin = [
  [1024, 1024, 0, 0],
  [0, 0, 0, 0],
  [0, 0, 0, 0],
  [0, 0, 0, 0],
];
await injectBoard(nearWin);
await press("ArrowLeft", 3);
await settle();
const won = checkState("win");
check(won.overlays.includes("overlay_won"), `win: overlay was ${JSON.stringify(won.overlays)}`);
check(reference.won, "reference did not reach 2048");
renderer.penSnapshot("shot-6-win.png");

// Keys are ignored while the win overlay waits for a choice.
const frozen = JSON.stringify(picture().grid);
vm.postIOData("keyboard", { key: "ArrowDown", isDown: true });
vm.postIOData("keyboard", { key: "ArrowDown", isDown: false });
await settle();
check(JSON.stringify(picture().grid) === frozen, "win: a key moved the board before Keep going");

// Keep going (page centre 249.33, 421 in the 528x1220 layout).
await tap(249.33, 421);
reference.keepPlaying = true;
await settle();
check(!picture().overlays.includes("overlay_won"), "keep going: the win overlay stayed");
await press("ArrowDown", 2);
check(reference.movesAvailable(), "keep going: reference is stuck");

// Win again, then Try again.
await injectBoard(nearWin);
await press("ArrowLeft", 3);
await settle();
const wonAgain = checkState("win again");
check(wonAgain.overlays.includes("overlay_won"), "win again: no win overlay");
await tap(388, 421);
reference.newGame();
await settle();
checkState("try again in win overlay");
check(!picture().overlays.includes("overlay_won"), "try again: the win overlay stayed");

console.log(`steps      ${steps}`);
console.log(`stamps     ${penStamps.length}`);
console.log(`final      score ${reference.score}, best ${reference.best}, grid ${JSON.stringify(reference.grid())}`);
if (failures.length) {
  console.error(`FAIL (${failures.length})`);
  for (const f of failures.slice(0, 30)) console.error("  " + f);
  process.exit(1);
}
console.log("PASS");
