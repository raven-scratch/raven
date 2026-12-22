# penfont — text and a glyph sheet for raven projects

Scratch has no text primitive. The pen draws lines and has no fill block, so
this library precomputes a font's outlines into horizontal pen spans and emits
them as a raven module. A project then draws arbitrary text and browses the
font's complete inventory as a sheet, without carrying outlines or font files
into Scratch.

The table is the **complete cmap inventory of the font chain you configure**:
there is no charset list and no subsetting option. If a configured font maps a
code point, the table has its glyph; a character the fonts do not map advances
half an em and draws nothing. Runtime text is looked up by code point, so the
engine does not contain a fixed alphabet either.

## Install

```sh
python lib/penfont/font2vm.py --project path/to/project
```

This writes the two penfont files and installs its `case` dependency:

```
path/to/project/src/penfont/font.rav      generated tables
path/to/project/src/penfont/engine.rav    copy of lib/penfont/engine.rav
path/to/project/src/case/engine.rav       copy of lib/case/engine.rav
path/to/project/assets/cs_blank.svg       the 53 blank case costumes
```

Re-run the same command to update the engine or regenerate the tables. The
generator needs Python with `fontTools`; `--stats` and `--stage` also need
Pillow. `--out DIR` writes the same files to a module directory instead of
`--project` (the case module goes beside it and the blank asset under the
parent's `assets`). The engine imports `case::engine`; `use penfont::engine;`
is still the only import a project's own source needs.

A minimal sprite:

```rav
use penfont::engine;

sprite "Text" {
    costume "blank" = "assets/blank.svg";   // one-unit, transparent

    fn paint() warp {
        pen::clear();
        draw_text("\\cHello, 世界", -224, 120, 34, "#1f2430", 448);
    }

    on flag_clicked {
        looks::hide();
        paint();
    }
}
```

The sprite must exist and be hidden; the pen belongs to the sprite.

## API

| | |
| --- | --- |
| `draw_text(content, x, y, em, colour, wide)` | draw a block of text from the baseline origin; `wide` is the wrap measure (`0` disables wrapping) |
| `draw_sheet(page, mark, note, colour, accent)` | draw 96 table rows for `page`; `mark` rings a 1-based glyph index, `note` prints a line below |
| `glyph(g, x, y, em, colour)` | draw one 1-based table row |
| `ink_glyph(g, x, y, scale, pen)` | draw a row with scale and pen width already computed |
| `stroke_width(em)` | pen width for an em size |
| `stroke(x0, y0, x1, y1)` | one pen segment |
| `glyph_cp(cp)` | row for one exact Unicode scalar, or `0` |
| `glyph_of(text)` | row for the first unit of runtime text, using the text language below |
| `raw_row(char)` | primary row for one raw character: ASCII capitals through `case`, others through the fold table |
| `find_glyph(token)` | row for a canonical token such as `g0000041`, or `0` |
| `find_fold(char)`, `find_cap(char)` | alias lookups used by the text walker |
| `glyph_page(g)`, `sheet_pages()` | sheet page geometry |
| `token_of_cp`, `code_at`, `hex_digit`, `text_unit` | text scanner helpers |
| `PF_EDGE_X`, `PF_EDGE_Y` | mask box the pen moves inside |
| `PF_LEAD` | baseline-to-baseline distance in ems |
| `PF_LIG_MAX` | longest ligature search, in code points |
| `PF_COLS`, `PF_ROWS`, `PF_SHEET_CELLS`, `PF_CELL`, `PF_STEP`, `PF_SHEET_LEFT`, `PF_SHEET_TOP`, `PF_SHEET_EM` | sheet layout |
| `FONT_ROWS`, `FONT_CAP`, `FONT_LIG` | scan rows per em, capital ink height, and whether the table carries ligatures |

`em` is the em size in stage units. A capital of `h` units is an em of
`h * FONT_ROWS / FONT_CAP`.

## Runtime text language

Scratch string comparison is case-insensitive, so the table uses canonical
keys. `case::engine` supplies the one fact Scratch cannot compare — whether an
ASCII letter is a capital. The runtime text carries the remaining intent
explicitly:

```
A–Z             capital variant, through case::cs_code! (A draws A)
other raw char  default glyph of its Unicode lowercase group (Ω draws ω)
\cH             capital variant of H (falls back to the default when absent)
\u{41}          exactly U+0041; 1–6 hexadecimal digits, so \u{1F600} and BMP
                characters outside the font's basic range are addressed directly
\\              a literal backslash
\n              a line break; a real newline does the same (CRLF counts once)
```

A malformed or unknown escape draws the backslash glyph and leaves the
following characters to be read normally. A character missing from the table
advances half an em and draws nothing.

The text language is processed at run time, so any character in the installed
table can be placed in a run-time answer or string literal; the project does
not need a glyph-specific macro or variable.

## Tables and lookup

A canonical token is `g` followed by seven decimal digits, e.g. `g0000041`
(U+0041). Tokens are case-invariant and sort in code-point order, which is the
order `font_chars` uses.

`font.rav` contains:

- `font_chars`, `font_at`, `font_runs`, `font_adv`, `font_run`: one row per
  code point and optional ligature, with runs stored as three numbers
  `(row, first column, past-last column)`, 48 scan rows per em.
- `font_fold_chars` / `font_fold_at`: raw character to the default row of its
  Unicode lowercase group; raw ASCII capitals first ask `case::cs_code!` and
  take the capital row through this group.
- `font_cap_chars` / `font_cap_at`: `\c` alias to the group's capital row.
- `FONT_ROWS`, `FONT_CAP`, `FONT_LIG`.

Lookup tables are sorted in Scratch's case-folded UTF-16 comparison order.
Each comparison is wrapped with the `PF_KEY` (`!`) sentinel on both sides so a
key such as `0` is compared as text, never as a number. Lookups are binary
search, not contains or index scans.

## Generator

```sh
python lib/penfont/font2vm.py --project DIR [options]
python lib/penfont/font2vm.py --out DIR [options]
```

| option | effect |
| --- | --- |
| `--project DIR` | install into `DIR/src/penfont` |
| `--out DIR` | install into `DIR` instead |
| `--fonts "A.ttf,B.ttc:2"` | the whole fallback chain; the first font owning a code point draws it |
| `--font PATH`, `--face N` | replace the first chain entry |
| `--set maple\|yahei` | choose a built-in font chain preset (default `maple`) |
| `--instance TAG=VAL,...` | pin a variable font instance before building |
| `--axes` | print axes/named instances and exit |
| `--ligatures` | add the first font's GSUB ligatures as extra rows |
| `--features TAG,...` | OpenType features to read for ligatures (default `rlig,clig,liga,calt`) |
| `--name NAME` | name in the generated header |
| `--lay FILE` | layout file for `--stats`/`--stage`/`--preview`; default `<project>/src/sprites/text.rav` |
| `--engine FILE` | engine file to copy/read constants from |
| `--stats` | compare a sample of table glyphs against FreeType; writes nothing |
| `--stage PREFIX` | render the layout text to `PREFIX-tables.png`, `PREFIX-freetype.png` and `PREFIX.gray`; fails if ink leaves the pen box |
| `--preview PNG` | render the layout text from tables only |
| `--size N` | override layout size for the three checks |

There is no charset selection, glyph-set option, `--bold`, `--chars-file` or
text subsetting: every configured font's mapped code points are included.
The built-in `maple` and `yahei` presets carry machine-specific font paths
from the development environment; on another machine pass `--fonts` (or
`--font`) with the font files available there.

The `--lay` file supplies the layout constants it reads: `LEFT`, `TOP`, `CAP`,
`size`, `ink`, `limit`, `accent`, `text`; it may use `const`, `var` or `let`.
`--stage` does not pass ligature ink through FreeType (Pillow has no shaper),
so it excludes ligature rows from that comparison and reports how many; the
project's VM checker is where ligature rows are verified end to end.

## Ligatures

With `--ligatures`, the generator reads the first font's GSUB rules, composes
rows whose keys are the concatenation of the sequence's canonical tokens, and
stores the whole sequence's advance and runs. No sequences are hardcoded. The
engine searches only when `FONT_LIG` is non-zero and `PF_LIG_MAX > 1`, takes
the longest match at the current position, and never starts a ligature at an
escape or line break. The generator reads `PF_LIG_MAX` from `engine.rav` so it
cannot write a key longer than the reader searches for. Set `PF_LIG_MAX` to 1
in a project to disable ligature matching without changing the table.

## Layout, wrapping and limits

The pen can only move inside `PF_EDGE_X` by `PF_EDGE_Y` (225 by 165 stage
units). The engine cuts each run to that box. A run narrower than the pen is
drawn as a short dot, and the pen width is `max(1, ceil(em / FONT_ROWS))`.

Text wraps between any two code units when the next glyph would cross `wide`;
there is no word-boundary or line-break algorithm. Missing glyphs advance half
an em. There is no kerning, no hinting beyond the 48-row reference raster, and
one configured font chain/size/colour per call. A second weight or style is a
separate generated table/module.

## Module naming

A raven module is compiled into each target that uses it, and a target's own
variable can shadow a procedure parameter with the same name. Every engine
parameter is therefore prefixed `pf_`, every engine constant `PF_`, and every
generated table name `FONT_`/`font_`. Public items are required for module
items; a private item is not exported and is diagnosed.

## Checking

```sh
python lib/penfont/font2vm.py --project examples/raven/penfont --stats
python lib/penfont/font2vm.py --project examples/raven/penfont \
  --ligatures --stage examples/raven/penfont/dist/page
cargo run -p raven -- check -m examples/raven/penfont/raven.toml
cargo run -p raven -- build -m examples/raven/penfont/raven.toml --debug
node examples/raven/penfont/tools/check.mjs
```

`--stage` must precede the VM check: `check.mjs` compares the Stage drawn by
the real Scratch VM with `dist/page.gray` produced by `--stage` (and also
compares recorded lines with the tables and script-side text handling). The
demo README covers the example's keys and checks.
