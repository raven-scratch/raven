# Coming from Scrust

[Scrust](https://github.com/DilemmaGX/Scrust) was an earlier experiment that
compiled a Rust-like language to Scratch. This page lists the main differences
for users migrating from it to raven.

## Similarities

- Both use Rust-style declarations and expressions such as `if`, `match`,
  function definitions, `let`, lists and operator syntax.
- Both generate Scratch 3 projects from source files.

## Differences

| Topic | Scrust | raven |
| --- | --- | --- |
| Compile-time abstraction | Fixed attributes and compiler passes | `macro`, expanded with typed parameters and hygiene |
| Run-time callables | Procedures with a result cell | `fn` lowered to a Scratch custom block with VMS result cells or a struct result frame; `warp` is optional |
| Storage | List-based allocator with run-time allocation | Fixed cells in `_vms` and growable containers in `_heap`; owned heap allocations are released and reused through free lists; `layout.json` describes the layout |
| Types | Mostly untyped variables | Static `num`, `str`, `bool`, `list<T>`, `map<K, V>` and `struct` types |
| Control flow | `return` wrote a result variable and continued | `return` writes the result cell and stops the current script |
| Events | Attributes such as `#[on_flag_clicked]` | `on flag_clicked { ... }` |
| Modules | `package` blocks | One file per module under `src/`, imported with `use` |
| Scratch data | Variables could map to Scratch variables | Declarations live in the VMS; Scratch variable/list blocks are not exposed |
| Errors | Some unsupported constructs were approximated | Unsupported constructs and invalid names are compile errors |

## Syntax translation

| Scrust | raven |
| --- | --- |
| `package foo { ... }` | A file, `src/foo.rav` |
| `use pkg::thing;` | `use lib::thing;` (see [modules](/raven/modules)) |
| `#[on_flag_clicked] fn main() { }` | `on flag_clicked { }` |
| `#[warp] proc p() { }` | `fn p() warp { }` |
| `public var SCORE = 0;` | `pub let SCORE: num = 0;` (top level in a module) |
| `let x = 1;` (top level) | `let x: num = 1;` or inferred `let x = 1;` |
| `x = 1` | Declare a `let x` binding first, then `x = 1;` |
| `let y = 10;` | `let y = 10;` |
| `proc add(a: number, b: number) -> number { return a + b; }` | `fn add(a: num, b: num) -> num { return a + b; }` |
| `if c { } else if d { }` | `if c { } else { if d { } }` or `match` |
| `match x { 1 => ... }` | `match x { 1 => { ... }, _ => { ... } }` |
| `join("a", "b", "c")` | `f"a{b}{c}"` or nested `operators::join` |

`src/prelude.rav` contains the prelude macro implementations that raven ships
with, and `raven expand` can be used to compare a program's lowering with the
equivalent Scratch blocks.
