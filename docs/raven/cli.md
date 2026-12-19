# Command line

`raven` is both the compiler and the project tool. Run it from a project or
point `-m`/`--manifest` at a `raven.toml`; the default is `raven.toml` in the
current directory.

## Creating a project

```sh
raven new hello          # create a project in ./hello
raven init               # add raven.toml and src/ to the current directory
```

`new` and `init` accept `--name` where the template needs a project name.

## `raven check`

```sh
raven check [-m raven.toml]
```

Parses every source reachable from `src/`, resolves modules and names, checks
types and ownership, expands macros, and validates the generated raven-asm. It
writes nothing. A successful check does not run the optimiser.

## `raven build`

```sh
raven build [-m raven.toml] [--debug] [--no-optimize]
```

Builds the `.sb3` at `dist/<name>.sb3` (the manifest names it). By default it
runs the optimiser between lowering and raven-asm compilation. `--no-optimize`
keeps the lowered blocks verbatim. `--debug` additionally leaves the generated
raven-asm tree (`dist/asm/`), the uncompressed `dist/project.json` and the VMS
layout `dist/layout.json`. Builds are reproducible: the same source gives
byte-identical output.

## `raven expand`

```sh
raven expand [-m raven.toml]
```

Prints the complete raven-asm project produced by lowering, before the
optimiser. Debug markers identify the raven source line for every generated
statement, and the VMS cells and helpers are shown in full.

## `raven fmt`

```sh
raven fmt [--check] [paths...]
```

Rewrites `.rav` files in canonical form (the printer owns the formatting).
`--check` reports changed files without writing. Without paths it formats
everything under the project's `src/`.

## `raven clean`

Removes the output directory (`dist/` by default).

## `raven explain`

```sh
raven explain                 # index of pages
raven explain rules           # one page
raven explain rules grammar stdlib
raven explain lang            # a group
raven explain all
raven explain --json
raven explain --grep _vms
```

Prints the language reference written for a machine reader: grammar, types,
memory, modules, macros, lowering, generated standard-library and menu tables,
and the rules. The generated pages come from the same tables as the compiler,
so they cannot drift from the bindings. `--json` prints the index as JSON and
`--grep TEXT` searches page titles and lines.

## Exit codes and diagnostics

Diagnostics point at the source file, line and column, with a caret span and
notes or suggested spellings. A failed check or build exits non-zero; a
successful command exits 0. Invalid inputs are reported as errors.

## Relation to raven-asm and raven-opt

`raven` includes the raven-asm compiler and optimiser as libraries, so it does
not need `raven-asm` or `raven-opt` on `PATH`. Their standalone binaries are
useful when working directly at the block level: `raven-asm build` compiles a
`.rasm` project, `raven-asm check` validates it, and `raven-opt` optimises or
analyses a raven-asm project.

All four front ends share the Scratch 3 domain model in `raven-scratch`. The
generated block reference is regenerated with:

```sh
cargo run -p raven-asm -- catalog --markdown > docs/reference/blocks.md
```
