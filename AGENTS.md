# AGENTS.md — working in this repository

Instructions for a coding agent (or a human who wants the short version). The
language guide is in `docs/`; this file is about the *code*.

## What this is

Two languages and one target: Scratch 3, plus the decompiler that walks back.

```
raven (.rav)  ->  raven-asm (.rasm)  ->  project.json  ->  .sb3
sugar, types       one statement,          Scratch 3
macros             one block               file format
                              <- raven-re
```

| Crate | What it holds | Depends on |
| --- | --- | --- |
| `crates/raven-scratch` | The Scratch 3 domain model: the 150-block catalog, `.sb3` container, ZIP writer, deterministic ids, assets, diagnostics. | — |
| `crates/raven-asm` | The assembly-level language, its compiler, CLI, and the generated block reference. | `raven-scratch` |
| `crates/raven-opt` | The optimiser, as a program: a raven-asm project in, an optimised raven-asm project out. | `raven-asm`, `raven-scratch` |
| `crates/raven` | The high-level language and compiler. | `raven-scratch`, `raven-asm`, `raven-opt` |
| `crates/raven-re` | The decompiler: a vanilla Scratch 3 `.sb3` back into raven-asm source. | `raven-scratch`, `raven-asm` |

Dependencies only point right. A front end may never be surprised by the layer
above it.

## The three laws

1. **raven-asm never rewrites.** One statement is one Scratch block. A feature
   that needs several blocks belongs in raven, as a macro.
2. **raven never hides.** Every convenience is a macro or a keyword with a
   written lowering, and `raven expand` prints it. A convenience whose shape is
   fixed belongs in `crates/raven/src/prelude.rav`, not as a compiler special
   case.
3. **raven-re never guesses.** A reversal writes one statement per block, reads
   names from the project rather than inventing them, and refuses a project whose
   blocks raven-asm cannot spell — TurboWarp and every other edit of Scratch are
   out of scope.

## Commands

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
cargo run -p raven -- explain rules        # the language, for a machine reader
cargo run -p raven-asm -- catalog --markdown > docs/reference/blocks.md   # regenerate
cargo run -p raven-opt -- -m <raven-asm.toml> -o <dir>   # the optimiser, on its own
cd docs && npm install && npm run build                                   # docs site
node tools/validate-sb3.js <file.sb3> --steps 1500   # real Scratch VM
node tools/check-audio.mjs                 # the generated WAVs, against the tunes
```

`tools/validate-sb3.js` needs a checkout of `scratch-editor`'s `scratch-vm`, and
`tools/vm-root.mjs` is the one place that finds one: it looks in `$SCRATCH_VM_ROOT`
and then in the `ref/` checkouts and siblings every example's README names. It is
the only end-to-end runtime check — use it whenever a change alters emitted
blocks.

## Releasing and docs

Releases are manual: the `Release` workflow takes a version, and two flags.

```sh
# from anywhere, with a token that has the workflow scope
pwsh ./tools/release.ps1 0.1.0                    # a release, notes from commits
pwsh ./tools/release.ps1 0.2.0 -Prerelease        # a beta
pwsh ./tools/release.ps1 0.2.0 -Draft -Notes "…"  # a draft, with written notes
```

The workflow refuses to run unless `[workspace.package] version` in the root
`Cargo.toml` already equals the version you pass. It builds a standalone binary
for each platform — `+crt-static`, so the Windows `.exe` needs no runtime
installed — and attaches them to the release as

```
raven-v<version>-windows-x86_64.exe        raven-asm-v<version>-windows-x86_64.exe
raven-opt-v<version>-windows-x86_64.exe    raven-re-v<version>-windows-x86_64.exe
raven-v<version>-linux-x86_64              raven-asm-v<version>-linux-x86_64
raven-opt-v<version>-linux-x86_64          raven-re-v<version>-linux-x86_64
raven-v<version>-macos-aarch64             raven-asm-v<version>-macos-aarch64
raven-opt-v<version>-macos-aarch64         raven-re-v<version>-macos-aarch64
```

Every binary can be carried to another machine and run as it is; `raven`
compiles raven to raven-asm itself, and `raven-re` hands its result to the
raven-asm library rather than to an installed `raven-asm`, so neither needs the
other on the `PATH`. `raven-opt` is the optimiser as a program — a raven-asm
project in, an optimised raven-asm project out — and `raven` links it as a
library rather than running it, so it is not on the `PATH` either.
Re-running the workflow for a version that already has a release replaces the
binaries in it instead of failing, which is how to rebuild them for an existing
tag.

Docs deploy themselves: `.github/workflows/docs.yml` regenerates the block
reference, builds `docs/` with VitePress and publishes to GitHub Pages on every
push to `main` that touches `docs/`. The repository's Pages source has to be set
to **GitHub Actions** once, in Settings ▸ Pages.

## Examples

`examples/raven` contains three maintained examples. They are not wired into CI:
build one by hand when a change touches the emitted blocks.

`examples/raven/penfont` is the worked example for `lib/penfont`: complete
`cmap` glyph tables, a runtime text walker, a glyph sheet and the real-VM check.
`examples/raven/case` is the worked example for `lib/case`, drawn with penfont;
penfont's engine calls `case` for raw ASCII capitals, so the two libraries are
installed and checked together:

```sh
python lib/penfont/font2vm.py --project examples/raven/penfont --ligatures
cargo run -p raven -- check -m examples/raven/penfont/raven.toml
cargo run -p raven -- build -m examples/raven/penfont/raven.toml --debug
node examples/raven/penfont/tools/check.mjs
cargo run -p raven -- check -m examples/raven/case/raven.toml
cargo run -p raven -- build -m examples/raven/case/raven.toml --debug
node examples/raven/case/tools/check.mjs
```

`examples/raven/2048` is the worked game example: a faithful raven port of
Gabriele Cirulli's 2048 (original CSS and JS under `tools/original/`, generated
tile/digit/panel/overlay assets and layout). `tools/check.mjs` compares every
tile and both scores in a real TurboWarp VM against a JavaScript port of the
original game manager, across keys, swipes, buttons, game over and a win:

```sh
node examples/raven/2048/tools/assets.mjs
node examples/raven/2048/tools/codegen.mjs
cargo run -p raven -- check -m examples/raven/2048/raven.toml
cargo run -p raven -- build -m examples/raven/2048/raven.toml --debug
node examples/raven/2048/tools/check.mjs
```

The README of each example is the place to read what it is for. `check` passing
is the minimum; build and run the example's own check when a change touches its
emitted blocks or library.
## Where things live

| Need | File |
| --- | --- |
| A block's opcode, inputs, fields, shape, stability | `crates/raven-scratch/src/catalog.rs` |
| The `.sb3` format and ZIP writing | `crates/raven-scratch/src/sb3.rs`, `zipw.rs` |
| Asset loading, rotation centres, md5 ids | `crates/raven-scratch/src/assets.rs`, `ids.rs` |
| raven-asm grammar | `crates/raven-asm/src/parser.rs`, `lexer.rs` |
| raven-asm semantics | `crates/raven-asm/src/compile.rs` |
| The optimiser: what it folds and what it refuses to | `crates/raven-opt/src/optimize.rs` |
| The optimiser's project I/O and its CLI | `crates/raven-opt/src/lib.rs`, `main.rs` |
| Writing raven-asm source back out | `crates/raven-asm/src/print.rs` |
| The block reference generator | `crates/raven-asm/src/docs_gen.rs` |
| Writing raven-asm text: the escapes | `crates/raven-asm/src/source.rs` |
| Reading a `.sb3`: the ZIP reader | `crates/raven-re/src/zipr.rs` |
| The reversal: the vanilla gate and the block walk | `crates/raven-re/src/reverse.rs` |
| Deterministic encodings of names Scratch allows | `crates/raven-re/src/names.rs` |
| raven grammar | `crates/raven/src/parser.rs`, `lexer.rs` |
| raven semantics: names, types, macros, cells | `crates/raven/src/lower.rs` |
| The raven name of every block | `crates/raven/src/stdlib.rs` |
| Dropdowns as enum types | `crates/raven/src/menu.rs` |
| Pure/sampled/effectful per block | `crates/raven/src/purity.rs` |
| The machine-readable language reference | `crates/raven/src/explain/mod.rs`, and one file per group beside it |
| The prelude, in raven | `crates/raven/src/prelude.rav` |

## Adding a block

1. One row in `catalog.rs`. It compiles, validates and appears in the generated
   reference immediately.
2. Run `cargo test`: `crates/raven/src/stdlib.rs` has a totality test that fails
   and names the block until it is bound to a raven name (a callable, a syntax
   spelling, a hat, or a deliberate refusal with a reason).
3. If it is not a one-to-one block, bind it as `Syntax` and implement the
   lowering in `lower.rs`, and say what it costs in `docs/raven/lowering.md`.

The same shape holds for everything else that must not drift: the block
reference is generated from the catalog, `explain`'s `stdlib`, `std` and `menus`
pages are generated from the binding and menu tables, and the docs are checked
against the code.

## What a change must not break

* `cargo test --workspace` — includes the headline memory law: a built project
  declares only the VMS lists (`_vms`, and `_heap` when needed), never a Scratch
  variable or per-target list.
* `crates/raven-re/tests/roundtrip.rs` compiles a project, reverses it, compiles
  it again and compares the two through a fingerprint of everything Scratch can
  observe. A change that alters emitted blocks breaks it.
* `docs/reference/blocks.md` is generated: regenerate it rather than editing it.
* The `identity` modules are the single place a name is declared. Read names from
  them; never hardcode a crate name, manifest filename, source extension, or the
  repository/docs URL in a new string.
* Diagnostics, not panics. A malformed input is a rendered error with a span, a
  note and the closest match when there is one.

## Conventions

* Comments say what the code does now; no history, no "used to". Prefer a short
  paragraph that explains a non-obvious rule over a line per function.
* Rust: 2021 edition, `rust-version = 1.82`, no new dependencies without a
  reason a reader can check.
* Never write a Scratch variable or Scratch list from raven code; the five
  `data_*` blocks stay refused and raven state is only `_vms` / `_heap`.
* `docs/` prose is written for humans, in complete sentences. Explanations of
  *why* belong there, not in the code.

## Known warts (do not "fix" by documentation drift)

* `for x in items` takes the list's *name*, not an expression: the macro reads the
  list's length through an `ident` parameter, so `items.at(2)` is refused.
* A `sound` or any non-`pub` item in a *module* file is diagnosed: a module has no
  target of its own, so it cannot own sounds or private items. `costume` is the
  one deliberate exception: every target that uses the module wears it.
* A module is compiled into each target that uses it, and a procedure parameter
  does not survive that as a local: if the target has a variable of the same
  name, the *target's* wins inside the procedure, silently. `lib/penfont` spells
  every parameter `pf_something` rather than find out what its callers called
  things.
* `control_while`, `control_for_each`, the counter blocks and `sensing_online`
  are extended (TurboWarp-only): they remain named in the catalog but are
  refused by raven-asm, raven, raven-opt and raven-re. There is no `--strict`
  flag; vanilla Scratch 3 is the only accepted target.
