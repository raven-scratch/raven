# 2048

A raven port of [Gabriele Cirulli's 2048](https://github.com/gabrielecirulli/2048) (MIT).
It is a faithfulness port, not a lookalike: the page, tile colours and type,
layout, easing curves, input map, spawn rule and merge rule all come from the
original repository's own files, which are kept under `tools/original/` and
`tools/page.css`. The original page is laid out at 528 × 1220 CSS pixels and
fitted onto the 480 × 360 Stage uniformly at `360 / 1220`; the board sprite is
hidden and the whole page, including the footer, is on Stage.

## Play

- **Arrow keys**, **W A S D**, or **H J K L** move the tiles.
- **Drag / swipe** on the Stage with the mouse or a finger.
- **R** restarts. **New Game** restarts from the page. The **Try again** and
  **Keep going** buttons appear in the overlays, as in the original.

The four move directions, the swipe threshold of 10 page pixels, the
`0.9` probability of a 2 versus a 4, the empty-cell scan order, win at 2048,
continuing after a win, and game-over detection follow the original
`keyboard_input_manager.js`, `touch_input_manager.js`, `game_manager.js`,
`grid.js` and `tile.js`.

## How it is built

`src/stage.rav` and `src/sprites/board.rav` contain the game. Every block that
moves, merges, draws or scores a tile is raven source; `src/art.rav` and
`src/layout.rav` are generated:

```sh
node examples/raven/2048/tools/assets.mjs    # draw assets from the original CSS in a browser
node examples/raven/2048/tools/codegen.mjs   # write src/art.rav and src/layout.rav
cargo run -p raven -- check  -m examples/raven/2048/raven.toml
cargo run -p raven -- build  -m examples/raven/2048/raven.toml --debug
node examples/raven/2048/tools/check.mjs
```

`assets.mjs` needs a Chromium browser (`tools/cdp.mjs` finds Edge or Chrome) and
Python with Pillow and fontTools. It serves `tools/page.html` and `page.css` in a
real browser, captures the backdrop and every tile, digit, panel and overlay at
four pixels per Stage unit, and records the measured CSS box of each one in
`tools/assets.json`. `codegen.mjs` turns those boxes into the rounded Stage
sizes stamped by the board. The generated `src/art.rav` and `src/layout.rav` are
checked in, so the build itself needs neither the browser nor Python. The
Clear Sans WOFF files (Apache License 2.0, `tools/fonts/LICENSE-APACHE-2.0.txt`)
and the original MIT sources used for the measurements are in `tools/fonts/`
and `tools/original/`.

## Check

`node examples/raven/2048/tools/check.mjs` loads `dist/2048.sb3` in a real
TurboWarp Scratch VM with a recording pen renderer. It starts from the green
flag and compares **every tile and both scores** with a JavaScript port of the
original `GameManager` after every move:

- initial spawn, all four keys and their WASD/Vim aliases;
- swipes in every direction, including a diagonal drag resolved as horizontal;
- New Game button, R restart, Try again, and Keep going;
- a fixed direction cycle played to game over;
- a 2048 merge followed by both overlay choices.

The Stage — digits, tiles, panels and overlays — is parsed from the recorded pen
stamps and checked against the generated size table, not trusted from the
project's variables. The check writes `dist/shot-1-start.png`,
`shot-2-after-keys.png`, `shot-3-after-swipe.png`, `shot-4-new-game.png`,
`shot-5-game-over.png` and `shot-6-win.png`.
