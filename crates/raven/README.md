# raven

The high-level language. It compiles to [`raven-asm`](../raven-asm), which
compiles to a Scratch 3 `.sb3`.

The language is specified in the documentation under `docs/raven/`, and the
specification is the contract. This crate is the implementation.

```sh
cargo install --path .

raven new hello
cd hello
raven check           # parse, resolve, type check and expand; write nothing
raven build           # dist/hello.sb3, and nothing else
raven build --debug   # also dist/asm/ and dist/project.json
raven expand          # the raven-asm this program became
raven fmt --check     # canonical indentation, without writing
raven clean           # remove dist/
```

A raven project declares no Scratch variables: every top-level `let`, block
`let`, `for` counter and returned value is a cell of `_vms`, the project's one
arena, addressed by a constant index; growable runs live in `_heap`. There is
no decorator or watch hatch in 1.0. The five blocks that name a Scratch variable
are refused with an explanation. `let` is the one variable declaration keyword;
top-level `let` initializers are literals written once by the generated
green-flag bootstrap, user `on flag_clicked` scripts are rewritten behind an
internal broadcast so they run after initialization, and `pub` is allowed only
on top-level items with initializers. `pub let` shares one declaration across
targets. `const` is compile-time. `list<T>` and `map<K, V>` are runs of cells
reached through raven's checked methods, and a `struct` is a fixed frame of
cells — an owned place. Block-local struct bindings move when copied as a
whole; top-level/shared state and field reads remain usable. `fn` lowers to one
Scratch custom block plus VMS result cells (or a struct result frame) when it
returns a value, and is a plain custom block when it does not. `warp` is an
optional modifier after the parameter list (and return type) and is off by
default. Standard-library calls are qualified (`motion::move_steps`). Assets
accept metadata as Rust-style attributes (`#[center(x, y)]`,
`#[bitmap_resolution(n)]`, `#[format("wav")]`, `#[rate(n)]`,
`#[sample_count(n)]`). Target and used-module assets install in a deterministic
order, and duplicate asset names are errors.

Attributes are declarative metadata, not macros, and are accepted only on
`costume` and `sound`; there are no procedural attribute macros in 1.0. Macros
are called with an explicit `!` (`twice!(21)`, `repeat_n!(5, { ... })`), may
declare trailing defaults and be overloaded by disjoint arity, and a bare
`name(...)` is never a macro call.

Dropdowns are typed values too: fixed menus take variants such as `Key::Space`
or `Sprite::MousePointer`; project-name menus take `Costume::from("idle")`,
`Sound::from("beep")`, `Backdrop::from("sky")` or `Sprite::from("Player")`.
Literals are checked against the target's declarations, and a computed name is
accepted only where Scratch lets a reporter fill the menu. A fixed dropdown
field refuses a run-time value, and a raw string is never a dropdown value.

Where the pieces live:

| Module | Role |
| --- | --- |
| `lexer.rs`, `parser.rs` | The grammar. |
| `ast.rs` | The surface syntax, with every convenience already a macro call or a keyword. |
| `module.rs` | The manifest, the sources, and the module graph. |
| `lower.rs` | Names, types, macro expansion, the memory system's layout, and the descent to raven-asm, in one traversal. |
| `stdlib.rs` | Every catalog block bound to its raven name: callable, covered by syntax, or refused — with a totality test. |
| `menu.rs`, `ty.rs`, `purity.rs` | Dropdowns as types, the type model (scalars, lists, maps, structs), and the pure/sampled classification. |
| `rasm.rs` | Prints raven-asm source. |
| `driver.rs` | Writes the staging project, or the debug tree, and hands it to `raven-asm`. |
| `cli.rs` | The command line, and what each subcommand reports. |
| `fmt.rs` | `raven fmt`: canonical indentation and blank lines, line by line. |
| `scaffold.rs` | What `raven new` and `raven init` write. |
| `diag.rs` | Turning a compiler error into the rendered diagnostic a user reads. |
| `identity.rs` | The names this tool answers to: crate, binary, manifest, source extension. |
| `prelude.rav` | The prelude, written in raven. |
