# Guide overview

This site documents the tools in the raven repository and the two source
languages they compile:

| | raven-asm | raven |
| --- | --- | --- |
| Source extension | `.rasm` | `.rav` |
| Manifest | `raven-asm.toml` | `raven.toml` |
| Command | `raven-asm` | `raven` |
| Unit of code | one statement is one Scratch block | expressions, statements, declarations and macros |
| Compiles to | `.sb3` | raven-asm, then `.sb3` |
| Reverse compiler | `raven-re` reads `.sb3` into `.rasm` | — |

## Which one to use

`raven-asm` is the lower-level language. It is a text representation of Scratch
blocks, targets, variables, lists, procedures and assets. Consider it when you
want direct control over the generated block structure, or when you are
generating source from another tool.

`raven` is the higher-level language. It adds types, expressions, structured
control flow, functions with return values, modules, lists, maps, structs and
compile-time macros. It lowers to raven-asm, and `raven expand` shows the result.
Consider it for writing application-sized projects by hand.

Both compile to standard Scratch 3 projects. Projects built by either compiler
can be opened in the Scratch editor or player. Scratch extensions `pen` and
`music` are supported.

## Repository layout

The workspace contains five crates:

| Crate | Purpose |
| --- | --- |
| `raven-scratch` | Scratch 3 data model: block catalog, `.sb3` container, deterministic identifiers, assets and diagnostics. |
| `raven-asm` | raven-asm parser, compiler and CLI. |
| `raven-opt` | Constant folding, boolean/control-flow simplification, safe function/procedure inlining and block analysis for raven-asm projects. |
| `raven` | raven parser, type checker, macro expander, lowering to raven-asm and CLI. |
| `raven-re` | Scratch `.sb3` reader and raven-asm source generator. |

The dependencies form a chain: `raven-scratch` does not depend on the languages,
the two raven compilers depend on the Scratch model, and `raven` also uses
`raven-asm` and `raven-opt` as libraries.

## Install and run

```sh
git clone https://github.com/raven-scratch/raven
cd raven
cargo install --path crates/raven-asm
cargo install --path crates/raven
cargo install --path crates/raven-re
cargo install --path crates/raven-opt
```

During development, use `cargo run -p raven -- <command>` or the equivalent for
another crate. The [getting started guide](/guide/getting-started) walks through
creating, building and inspecting a first project.

## Documentation map

* [Getting started](/guide/getting-started) — create and build a first project.
* [For LLMs](/guide/for-llms) — `raven explain` and the check/expand/build loop.
* [raven-asm](/raven-asm/) — manifest, target files, syntax, blocks, assets,
  variables, procedures, modules, optimisation and CLI.
* [raven](/raven/) — syntax, types, memory layout, modules, macros, standard
  library, lowering and CLI.
* [raven-re](/raven-re/) — reversing a `.sb3` and the data raven-asm does not
  represent.
* [Block reference](/reference/blocks) — generated from the catalog used by the
  compilers.
