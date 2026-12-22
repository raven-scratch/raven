# penfont — text and a glyph sheet drawn with the pen

This is the worked example for [`lib/penfont`](../../../lib/penfont). The
library is two files: the generated glyph tables `src/penfont/font.rav` and the
engine `src/penfont/engine.rav` (a copy of `lib/penfont/engine.rav`). This
project adds the stage, a page layout, two modes and the keys.

The table is the complete cmap inventory of the configured font chain, not a
fixed character set. The demo uses the default `maple` chain (Maple Mono NF CN
with Malgun Gothic as the fallback) and `--ligatures`:

- 52,027 code points and 786 ligature rows, 52,813 rows in all;
- 5,713,191 pen runs, 551 sheet pages;
- `font.rav` is 71.1 MB; the built `.sb3` is about 100 MB.

Every character the fonts map can be looked up at run time; a character they
do not map advances half an em and draws nothing.

```
src/penfont/font.rav      generated: every mapped code point, plus ligature rows
src/penfont/engine.rav    the library, copied in — edit lib/penfont/engine.rav instead
src/case/engine.rav       lib/case, installed by the same generator command
src/sprites/text.rav      the demo page: layout, text language samples, keys
src/stage.rav             the paper
tools/check.mjs           real Scratch VM check: lines, stage image, sheet and find
```

The engine calls `lib/case` for raw ASCII capitals, so the page's mixed-case
Latin lines are also the integration check for that module.

`icons.txt` is no longer needed and has been removed.

## Build and run

```sh
# (re)generate the complete table and copy the engine
python lib/penfont/font2vm.py --project examples/raven/penfont --ligatures
# render the opening page from the tables and from FreeType, writing dist/page.gray
python lib/penfont/font2vm.py --project examples/raven/penfont \
  --ligatures --stage examples/raven/penfont/dist/page
cargo run -p raven -- check -m examples/raven/penfont/raven.toml
cargo run -p raven -- build -m examples/raven/penfont/raven.toml --debug
node examples/raven/penfont/tools/check.mjs
```

The generator must use `--ligatures` for every step: the `dist/page.gray`
reference and the built `.sb3` have to come from the same table, or the VM
check will report a stage/page mismatch. `--stats` and `--stage` write their
diagnostic images and do not install the module; the plain `--project` run
installs `font.rav` and `engine.rav`.

## Controls

| Key | the page | the sheet |
| --- | --- | --- |
| B | | switch between the page and the sheet |
| click the stage, or Space | type a line and draw it | find: type text, turn to its page and ring it |
| Enter | cycle the stock lines | back to the first page |
| Up / Down | larger / smaller text | ten pages at a time |
| Left / Right | narrower / wider wrap | previous / next page |
| 1 – 6 | pen colour | pen colour |

On the page, the wrap measure is in stage units, so changing it re-flows the
line. On the sheet, Up/Down and Left/Right page through all rows, including
ligature rows, in table order.

## Text language

The runtime text uses the language documented in the library README:

- a raw ASCII capital draws its capital variant through `case::cs_code!` (`A`
  draws `A`, `a` draws `a`);
- any other raw character draws the default glyph of its Unicode lowercase
  group (`Ω` draws `ω`);
- `\cH` draws the capital variant explicitly (`\cA`, `\cB`, ...);
- `\u{41}` draws exactly U+0041 (1–6 hex digits; `\u{1F600}` reaches astral
  code points directly);
- `\\` is a literal backslash; `\n` or a real newline breaks the line;
- an unknown or malformed escape draws a backslash and leaves the following
  characters to be read normally;
- a code point not in the table advances half an em and draws nothing.

The stock lines include Latin, Simplified/Traditional Chinese, Japanese,
Korean, symbols, Nerd Font icons (including astral private-use glyphs),
ligatures, numbers, exact code points and the case aliases.

## Layout and rendering

The page constants are in `src/sprites/text.rav`: `LEFT`, `TOP`, `CAP`, `size`,
`ink`, `limit` and `text`. The engine wraps before a glyph would cross `limit`,
cuts every run to the pen box `PF_EDGE_X`/`PF_EDGE_Y`, and draws one horizontal
pen stroke per span. The pen is hidden and never stamps.

The page starts with `text` containing a ligature line. With `--ligatures`,
the engine finds the longest matching ligature at each position up to
`PF_LIG_MAX` (16 by default); without ligatures in the table the same text is
drawn character by character.

## Checks

`tools/check.mjs` loads `dist/penfont.sb3` into a real Scratch VM with a
recording renderer, drives Space/B/Space/B/Space, and checks:

1. the opening page's recorded lines against an independent JS implementation
   of the table lookups and layout;
2. the Stage rasterised from the VM's pen strokes against `dist/page.gray`
   (`--stage` output) — the opening page must overlap 1.000;
3. a second answered line containing digits, hex-looking text, escapes,
   capitals, out-of-range and malformed escapes, and a spread of raw and
   `\u{...}` samples drawn from the whole 52k-code-point table;
4. the sheet's 96 cells, pen-box confinement, the find ring at the found
   glyph's row and page, and that the sprite never stamped.

Expected numbers from the current full table (the exact counts depend on the
installed font chain and on how many ligature rows the font's features yield):

```
glyphs      52813 in the table, 5713191 runs, 551 sheet pages, ligatures 1
drawn       4594 lines at pen size 1, 0 stamps
expected    4594 lines, scale 0.7083333333333334
numbers     6083 lines, the tables say 6083
stage       x -224..204, y -157..147, page overlap 1.000
sheet       96 cells, 16038 strokes, x -217..224, y -139..147
find        "中" at 9769, page 102
PASS
```

`--stage` also prints the table-vs-FreeType check for the opening page:

```
page: 86 glyphs, 20239 inked pixels at size 34
page: 5 of them ligatures, which the FreeType side below does not draw
page: ink x -223.5..204.0, y -157.4..146.5 in a box of +/-225 by +/-165
page: tables against FreeType, 1.000 of the pen's ink on the font's, 1.000 of the font's on the pen's, within a pixel
```

The full guide is at <https://raven-scratch.github.io/raven/>.
