# raven

<p align="center">
  <img src="docs/public/logo-banner.svg" alt="raven — two languages and one target: Scratch 3" width="880">
</p>

**Two languages and one target: Scratch 3.**

[![CI](https://github.com/raven-scratch/raven/actions/workflows/ci.yml/badge.svg)](https://github.com/raven-scratch/raven/actions/workflows/ci.yml)
[![Docs](https://github.com/raven-scratch/raven/actions/workflows/docs.yml/badge.svg)](https://raven-scratch.github.io/raven/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

```
raven source (.rav)  ──▶  raven-asm source (.rasm)  ──▶  project.json  ──▶  .sb3
   sugar, types,              one statement,                Scratch 3
   macros                     one block                     file format
                          ◀────────────────────────────────────────────
                                            raven-re
```

* **raven-asm** is the assembly level. Its whole design is one rule: *one
  statement is exactly one Scratch block*. No desugaring, no macros, no operator
  overloading, no implicit anything. If you write `motion_movesteps(10);`, the
  compiler writes one `motion_movesteps` block with `STEPS = 10` — nothing else.
  It is a **lossless block-level representation of vanilla Scratch 3**: target
  state, custom block labels, monitors, costume bitmap resolution and sound
  metadata are written back unchanged; comments and generated IDs are the
  documented boundary.
* **raven** is the level above. It has `if`, `for`, `while`, `match`, operators,
  string interpolation, typed variables, `let`, `struct`s, `map`s, compile-time
  functions and a macro system — and compiles to raven-asm. Every convenience it
  adds is a macro or a keyword with a written lowering, and `raven expand` prints
  the raven-asm it became. It declares **no Scratch variables at all**: every
  value it stores is a cell of the [virtual memory system](docs/raven/design.md)
  (`_vms`) or a growable run in `_heap`, at a constant index, and the raw
  name-at-run-time blocks are refused. There is no watch, console, stack list or
  decorator escape hatch. Standard-library calls are always qualified
  (`motion::move_steps`), modules are explicit, and TurboWarp-only blocks and
  extended keys are refused.

The arrangement is deliberate. The interesting layer is allowed to exist because
the boring layer underneath it cannot be surprised by it.

## The same program, twice

```rasm
// raven-asm: what you write is what the editor shows
sprite "Player" {
    var score = 0;

    event_whenflagclicked {
        control_forever {
            motion_movesteps(10);
            control_if(operator_gt(motion_xposition(), 100)) {
                looks_say(operator_join("score: ", data_variable("score")));
            };
            data_changevariableby("score", 1);
        }
    }
}
```

```rav
// raven: the same program, with the syntax a text file deserves
sprite "Player" {
    let score: num = 0;

    on flag_clicked {
        forever {
            motion::move_steps(10);
            if motion::x_position() > 100 {
                looks::say(f"score: {score}");
            }
            score += 1;
        }
    }
}
```

`raven expand` shows what the second became. It is not the first: `score` is a
cell of the target's `_vms`, so reading it is a `data_itemoflist` and `score += 1`
is a read, an `operator_add` and a write. `raven build --debug` writes that
raven-asm to disk so `raven-asm build` can produce the identical `.sb3`.

## The workspace

| Crate | What it holds | Depends on |
| --- | --- | --- |
| [`raven-scratch`](crates/raven-scratch) | The Scratch 3 domain model: the 150-block catalog, the `.sb3` container, deterministic identifiers, asset hashing, diagnostics. | — |
| [`raven-asm`](crates/raven-asm) | The assembly-level language, its compiler, CLI, and the generated block reference. | `raven-scratch` |
| [`raven-opt`](crates/raven-opt) | The raven-asm optimiser and block reporter, as a library and a CLI. | `raven-asm`, `raven-scratch` |
| [`raven`](crates/raven) | The high-level language and compiler. | `raven-scratch`, `raven-asm`, `raven-opt` |
| [`raven-re`](crates/raven-re) | The decompiler: a vanilla Scratch 3 `.sb3` back into raven-asm source. | `raven-scratch`, `raven-asm` |

Dependencies only ever point right, so a front end cannot be surprised by the
layer above it.

## Install

```sh
git clone https://github.com/raven-scratch/raven
cd raven
cargo install --path crates/raven-asm
cargo install --path crates/raven
cargo install --path crates/raven-re
```

## Use

```sh
raven-asm new hello       # scaffold a project: two targets, no scripts yet
cd hello
raven-asm check           # parse and validate, write nothing
raven-asm build           # write dist/hello.sb3
raven-asm build --debug   # also write dist/project.json to inspect
raven-asm catalog         # every block raven-asm understands
```

| Command | Purpose |
| --- | --- |
| `raven-asm new <name>` | Create a project (`--here`, `--force`, `--with-module`). |
| `raven-asm init [path]` | Scaffold into an existing directory (`--force`). |
| `raven-asm build` | Compile to `dist/<name>.sb3` (`--debug`, `-m <manifest>`). |
| `raven-asm check` | Validate without writing. |
| `raven-asm clean` | Remove the output directory. |
| `raven-asm catalog` | Print the block catalog (`--json`, `--markdown`, `-c, --category <text>`). |

And the decompiler, which reads the other direction. It reverses vanilla Scratch
3 only — a TurboWarp-only block, a foreign extension or a `TurboWarp` agent
string is refused, naming what gave it away — and it verifies its own output by
compiling it before it exits:

```sh
raven-re my-game.sb3      # write ./my-game/, a raven-asm project
raven-re my-game.sb3 -o work/game --force
cd my-game && raven-asm build
```

| Command | Purpose |
| --- | --- |
| `raven-re <input.sb3>` | Write the raven-asm project that reproduces the `.sb3` (`-o, --output <dir>`, `--force`). |

A name Scratch allows but raven-asm does not — `"foo`, `< Perfect`, `a&b` — is
replaced by `re_` followed by its UTF-8 bytes in hex, which is a pure function of
the name, so the same file always reverses to the same source. What raven-asm has
no syntax for at all — Scratch comments and monitors that watch a reporter — is
reported as a warning and dropped.

And the high-level tool, which writes the same kind of project:

```sh
raven new hello           # the same project, in raven
cd hello
raven check               # parse, resolve, type check and expand; write nothing
raven build               # write dist/hello.sb3
raven expand              # print the raven-asm this program became
raven build --debug       # also dist/asm/ and dist/project.json
raven fmt --check         # canonical indentation, without writing
```

| Command | Purpose |
| --- | --- |
| `raven new <name>` | Create a project (`--here`, `--force`, `--with-module`). |
| `raven init [path]` | Scaffold into an existing directory. |
| `raven build` | Compile to `dist/<name>.sb3` (`--debug`, `-m <manifest>`). |
| `raven check` | Run every front-end stage without writing. |
| `raven expand` | Print the raven-asm the project lowers to. |
| `raven explain [page…]` | Print the language reference written for a machine reader (`--json`, `--grep`). |
| `raven fmt` | Canonical indentation and blank lines (`--check`). |
| `raven clean` | Remove the output directory. |

## What raven-asm covers

* **Blocks** — the complete core palette: Motion, Looks, Sound, Events, Control,
  Sensing, Operators, Variables, Lists and My Blocks, plus the bundled **Pen**
  and **Music** extensions. 150 blocks, listed in the
  [block reference](https://raven-scratch.github.io/raven/reference/blocks).
* **Custom blocks** — `proc` definitions with string, number and boolean
  parameters, including `warp`, an explicit `proccode` when the original label
  must be preserved, and the exact `procedures_prototype` / `procedures_call`
  mutations Scratch expects.
* **Target state and metadata** — `state { … }` carries position, size, visibility,
  direction, rotation style, draggable, volume, current costume, tempo, video
  state and text-to-speech language; `bitmapResolution`, `format`, `rate` and
  `sampleCount` preserve asset records; monitors carry their placement, visibility
  and mode.
* **Multi-file projects** — one stage, any number of sprite files, and `use` for
  sharing procedure definitions. `use` is *inclusion*, not name import: a Scratch
  custom block belongs to one target, so the module is copied into each user.
  Project-wide state is the exception — a module declares it with `global`, it
  lands on the stage, and every user shares one instance.
* **Variables and lists** — sprite-local and stage-global, with the scope written
  where it is declared, so a module can never mean two different things to two
  users. Monitor records are written too, so `data_showvariable` works.
* **Assets** — SVG, PNG, JPG, BMP and GIF costumes; WAV and MP3 sounds, hashed
  and packed for you, with rotation centres worked out from the image. Asset
  metadata is written as attributes before the declaration — `#[center(24, 24)]`,
  `#[bitmap_resolution(2)]`, `#[format("wav")]`, `#[rate(44100)]`,
  `#[sample_count(1234)]` — and assets from used modules install in a fixed
  depth-first order after the target's own.
* **Reproducible builds** — identifiers are derived deterministically and the ZIP
  timestamp is pinned, so the same source always produces the same bytes.
* **Reversible output** — because one statement is one block, `raven-re` reads a
  vanilla `.sb3` back into the raven-asm that reproduces it, and refuses a
  project that is not vanilla Scratch 3.

## What raven adds

The language is specified in [`docs/raven/`](docs/raven/), and the specification
is the contract. It is implemented — `raven build` writes a working `.sb3`:

* **Expressions** — Rust's operators and precedence, lowered one block each.
* **Control flow** — `if`/`else`, `repeat`, `repeat_until`, `forever`, `while`,
  `for`, `match`. `while` and `for` are prelude macros; `match` is a keyword with
  a one-line lowering. Every one of them is printable.
* **Types** — `num`, `str`, `bool`, `list<T>`, `map<K, V>` and declared `struct`s,
  checked, with shapes taken from the block catalog: a string in a numeric slot is
  a compile error. Two free, explicit conversions and no others. A `bool` lives in
  a cell, a list or a map like any other value; Scratch has no `true`/`false`
  block, so a literal is the constant comparison `<1 = 1>` and a stored boolean is
  read back as `<value = "true">`.
* **The virtual memory system** — `let` is the one variable declaration keyword;
  top-level `let` declarations, block `let` bindings, `for` counters and returned
  values are cells addressed by constant indices the compiler picks. A top-level
  `let` takes a literal initializer and is reset once by the generated green-flag
  bootstrap; user `on flag_clicked` scripts run after it through an internal
  broadcast. `pub let` declares shared state, `pub` is top-level only, and
  `const` is compile-time. The fixed part of state lives in the project's one
  arena, `_vms`, declared on the stage with one item per cell; growable runs live
  in `_heap`. There is no `_stackN`, `_console`, watch, decorator or per-sprite
  arena: a cell index means the same thing in every target. A program cannot name
  a Scratch variable or list — the blocks that do are refused with an
  explanation. A `struct` is a fixed frame of cells, so `line.to.x` reads a
  constant offset. Lists and maps are owned values: a `list` holds scalar or
  child-container handles, and a `map` holds scalar keys with scalar or
  container values. They support literals, indexing, methods, assignment,
  passing by value or `&`/`&mut`, deep `clone()` and returns. Heap containers
  live in `_heap` as handle-addressed runs, while static top-level runs may stay
  in `_vms`. Block-local struct and container bindings follow a move rule:
  using the whole binding moves it, while top-level/shared state, field reads
  and indexing remain usable; structs may also contain container fields.
* **Assets** — one declaration per costume or sound, with Rust-style metadata
  attributes: `#[center(x, y)] #[bitmap_resolution(n)] costume "idle" = "idle.svg";`
  and `#[format("wav")] #[rate(n)] #[sample_count(n)] sound "beep" = "beep.wav";`.
  Attributes are metadata, not macros; names and paths are checked, and assets
  enter a target in source order: the target's own declarations first, then
  module assets in module order (depth-first in `use` order, dependencies
  before importers, each module once).
* **`macro`** — compile-time, hygienic, acyclic, and expanded at every explicit
  `name!(...)` call site, so macros cost nothing at run time. Trailing expression
  parameters can have defaults, macros can be overloaded by disjoint arity, and
  a bare `name(...)` is never a macro call.
* **`fn`** — the one run-time callable: scalar parameters, an optional `warp`
  after the return type, optional return type (`num`, `str`, `bool` or a struct,
  nested structs included), and `return`/tail expressions. A call is lowered to
  one Scratch custom block plus printed `_vms` result cells or a result frame;
  without a return type it is a procedure. `return` is a real `control_stop`; a
  struct-returning call is a place, accepted in a `let`, `return`, or another
  `fn`'s tail. A recursive `fn` that returns a value is rejected; a recursive
  void `fn` is allowed when its body allocates no VMS cells (`let` or a `for`
  counter), since every call would otherwise share one cell.
* **An optimizer that runs** — `raven-opt` executes by default in `raven build`
  (`--no-optimize` disables it): constant folding, literal branches, boolean
  condition simplification, dead/empty control-flow removal, and inlining of
  small safe local `fn` calls. The optimiser reports the blocks removed.
* **A typed standard library** — every vanilla Scratch 3 catalog block, explicitly namespaced and typed,
  with typed dropdowns (`Key::Space`, `Costume::from("idle")`,
  `Sprite::MousePointer`, and reporters where Scratch accepts them) and a totality test that fails the build when the
  catalog gains a block the binding does not cover. The blocks that name a Scratch
  variable or list are bound only to be refused — they are the layer raven
  compiles *to* — and each refusal says what to write instead. A bare
  standard-library name is an error naming its module. TurboWarp-only blocks
  remain in the catalog as `Extended` and are rejected by every tool.
* **Modules** — `use path` imports public items into the file's namespace;
  duplicate names and non-`pub` module declarations are diagnosed, never
  resolved by shadowing.
* **Visible cost** — `raven expand` prints the raven-asm; `raven build --debug`
  writes it to `dist/asm/` as a project `raven-asm` can build on its own, plus
  `dist/project.json`. A plain `raven build` writes the `.sb3` and nothing else.

## Try it

`raven new hello` writes a project that compiles and runs: a stage, a sprite, one
`let`, and a working `.sb3` three commands later. `raven-asm new hello` writes the
same two targets with no scripts at all, so the first block you write is yours.

```sh
raven new hello
cd hello
raven check       # parse, resolve, type check, expand
raven build       # dist/hello.sb3
```

`examples/raven` has three maintained examples. [`examples/raven/penfont`](examples/raven/penfont)
is the worked example for [`lib/penfont`](lib/penfont): Scratch's pen draws a line
and has no fill block, and a costume cannot carry `<text>`, so this draws
characters as ink — Chinese, Japanese, Korean, Latin, symbols and icons, filled
in one line per scan row — from a table generated out of the complete `cmap` of
the configured font chain, with a glyph sheet you can page through and search.
There is no charset option: every mapped code point is carried, and a character
the fonts do not map advances half an em. Raw ASCII capitals are resolved through
`lib/case`; `\cH` and `\u{...}` remain for explicit glyph choices. One command
installs the engine, the table, and the `case` dependency into any project:

```sh
python lib/penfont/font2vm.py --project path/to/your/project --ligatures
```

[`examples/raven/case`](examples/raven/case) is the worked example for
[`lib/case`](lib/case), drawn with `lib/penfont`: Scratch's `=` folds case, so
it asks the runtime for a character's case through costume names matched
exactly, compares `Raven` with `raven` and `RAVEN`, and prints the case-sensitive
key, first code, and two case-specific searches on the Stage. Its README covers
the controls and the real-VM check.

[`examples/raven/2048`](examples/raven/2048) is the game example: a faithful
port of Gabriele Cirulli's 2048, using the original page's CSS, Clear Sans
type, colours and layout, arrow keys plus WASD/Vim keys and swipe controls,
the original spawn/merge/win/game-over rules, and a real-VM check that compares
every tile and score against a JavaScript port of the original game manager
and records screenshots.

All three examples build and check the same way:

```sh
cargo run -p raven -- check -m examples/raven/penfont/raven.toml
cargo run -p raven -- build -m examples/raven/penfont/raven.toml --debug
node examples/raven/penfont/tools/check.mjs
cargo run -p raven -- check -m examples/raven/case/raven.toml
cargo run -p raven -- build -m examples/raven/case/raven.toml --debug
node examples/raven/case/tools/check.mjs
```

## Documentation

The full guide for both languages is in [`docs/`](docs/) and is published with
VitePress at <https://raven-scratch.github.io/raven/>. Pages pair a source fence
with the Scratch blocks it produces, so the mapping is visible where it is
described rather than one page away.

* [raven and raven-asm](docs/guide/index.md) — how the pieces fit together
* [Getting started](docs/guide/getting-started.md)
* [What is raven-asm?](docs/raven-asm/index.md)
* [What is raven?](docs/raven/index.md) and its [design laws](docs/raven/design.md)
* [Block reference](docs/reference/blocks.md)

To read it locally:

```sh
cd docs
npm install
npm run dev
```

The block reference is generated, so it cannot drift: `raven-asm catalog
--markdown` prints it, and `docs/reference/blocks.md` is checked in already
generated. `raven explain` is the same idea for a machine reader — see
[For LLMs](docs/guide/for-llms.md).

## How it works

```mermaid
flowchart LR
  ravenToml["raven.toml"] --> rav[".rav files"]
  rav --> front["lex · parse · resolve · check · expand"]
  front --> asm["raven-asm"]
  asmToml["raven-asm.toml"] --> rasm[".rasm files"]
  rasm --> symbols["lex · parse · use · symbols"]
  symbols --> blocks["one block per statement"]
  asm --> blocks
  blocks --> sb3[".sb3"]
  sb3 --> reverse["raven-re"]
  reverse --> rasm
```

| File | Role |
| --- | --- |
| `crates/raven-scratch/src/catalog.rs` | The block table: opcode, inputs, fields, shape, docs. The language lives here. |
| `crates/raven-scratch/src/sb3.rs`, `zipw.rs` | The Scratch file format and a dependency-free ZIP writer. |
| `crates/raven-asm/src/compile.rs` | Source files to `project.json`: symbol resolution, block emission, procedures, monitors. |
| `crates/raven-asm/src/parser.rs`, `lexer.rs` | The grammar. |
| `crates/raven-asm/src/source.rs` | Writing raven-asm text: the escapes the lexer reads back. |
| `crates/raven-asm/src/manifest.rs`, `scaffold.rs` | `raven-asm.toml` and `raven-asm new`. |
| `crates/raven-asm/src/docs_gen.rs` | Generates the block reference from the catalog. |
| `crates/raven-re/src/reverse.rs` | The walk back: blocks to statements, the vanilla gate, the warnings. |
| `crates/raven-re/src/names.rs` | Deterministic encodings for names an identifier cannot hold. |
| `crates/raven-re/src/zipr.rs` | The ZIP reader a `.sb3` needs, stored and deflated entries. |
| `crates/raven/src/lexer.rs`, `parser.rs` | raven's grammar. |
| `crates/raven/src/lower.rs` | The whole front end: names, types, macros and the descent to raven-asm, in one traversal. |
| `crates/raven/src/stdlib.rs` | Binds every catalog block to its raven name, with a totality test. |
| `crates/raven/src/menu.rs`, `purity.rs`, `ty.rs` | Dropdowns as types, the pure/sampled classification, and the type model. |
| `crates/raven/src/rasm.rs` | Prints raven-asm source; round-trips through raven-asm's own parser in its tests. |
| `crates/raven/src/driver.rs` | Writes the staging project and hands it to raven-asm. |
| `crates/raven/src/prelude.rav` | The prelude, written in raven. |

Adding a new block is a one-row change to `catalog.rs`; it then compiles,
validates, appears in the documentation, and the `raven` test suite fails until
it is bound in `crates/raven/src/stdlib.rs`.

raven-asm's behaviour can also be checked against the real
[raven-scratch/scratch-editor](https://github.com/raven-scratch/scratch-editor)
virtual machine with `tools/validate-sb3.js`, by hand and outside CI: it loads a
generated project into the VM, checks that every opcode is one the runtime knows,
runs the green-flag scripts and serializes the result back. raven's output can go
through the same check, because raven hands raven-asm a whole project rather than
a `project.json`.

## Relation to Scrust

[Scrust](https://github.com/DilemmaGX/Scrust) was the earlier attempt at this
idea. It accumulated several layers of syntax sugar, which made the compiler hard
to keep extending and the generated projects hard to reason about. This repository
splits the problem instead of abandoning it: raven-asm is the exact layer, and
raven is the sugar layer, with the sugar written as macros so its cost is always
visible. See [Why no syntax sugar](docs/raven-asm/design.md) and
[Coming from Scrust](docs/raven/from-scrust.md).

## Contributing

Issues and pull requests are welcome. Before opening a PR:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

Two rules keep the design intact:

* **raven-asm never rewrites.** A feature that requires turning one construct
  into several blocks does not belong there; it belongs in raven, as a macro.
* **raven never hides.** A feature that cannot be printed by `raven expand` is
  not finished. A convenience whose shape is fixed belongs in
  [`prelude.rav`](crates/raven/src/prelude.rav) as an ordinary macro, not in the
  compiler as a special case.
* **raven-re never guesses.** The first rule is what makes a `.sb3` reversible:
  a reversal writes one statement per block and refuses a project whose blocks
  the language cannot spell, rather than inventing a structure for them.

## Renaming

Every name the workspace answers to is declared once, so a rename is a short list
of edits rather than a search-and-replace:

| Place | What to change |
| --- | --- |
| `crates/raven-scratch/src/identity.rs` | `ORG`, `REPOSITORY_NAME`, `REPOSITORY`, `DOCS` — shared by every crate |
| `crates/raven-asm/src/identity.rs` | `CRATE`, `DISPLAY`, `MANIFEST`, `SOURCE_EXTENSION` |
| `crates/raven-re/src/identity.rs` | `CRATE`, `DISPLAY`; the manifest, extension and layout are raven-asm's |
| `crates/raven/src/identity.rs` | the same, for the high-level language |
| `*/Cargo.toml` | `name`, `[[bin]] name` |
| `Cargo.toml` | `[workspace.package]` `repository`, `homepage`, `documentation` |
| `.github/workflows/*.yml` | the badge URLs in `ci.yml` and the Pages `base` in `docs.yml` |
| `docs/.vitepress/config.mts` | `title`, `base`, the GitHub social link |
| `docs/**`, `README.md` | prose; the two *languages* are still called raven and raven-asm unless you rename those too |

The compilers, the CLIs, the scaffold and the manifest readers all read their
names from those `identity` modules, so changing a binary name, a manifest
filename or a source extension does not require hunting for string literals.

## License

[MIT](LICENSE) © DilemmaGX
