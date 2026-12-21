# Lowering and the VMS

`raven expand` prints the raven-asm a project becomes. This page describes the
lowering rules and the storage layout used for raven declarations.

## The pipeline

1. **Parse** every `.rav` file. A target file declares `stage` or `sprite`;
   module files are loaded by path from `use`.
2. **Resolve names and types** in one flat namespace per target, with standard
   library calls always qualified.
3. **Expand** macros into core forms and lower every statement and expression to
   raven-asm. The result is a complete raven-asm project, printed as `.rasm`
   files by `raven expand` or kept by `raven build --debug`.
4. **Optimise** with `raven-opt` (unless `--no-opt`; the optimiser is a
   raven-asm-to-raven-asm program).
5. **Compile** with raven-asm to `project.json` and the `.sb3` ZIP. Asset bytes
   are content-hashed; target/block IDs are deterministic from source order and
   content.

`raven build --debug` keeps the generated `.rasm`, `project.json` and
`layout.json` (the VMS cell map) beside the built `.sb3`. `raven-asm` can build
the same `.rasm` tree without raven, and `raven-re` reverses a vanilla `.sb3`
back to `.rasm`.

## The arena

Runtime state is allocated in stage lists:

- `_vms` — fixed cells. Each top-level `let`, block `let`, loop counter, struct
  field, owned handle, procedure result and temporary is a cell numbered from 1
  in source order. A project with no state emits no `_vms`. `const` occupies no
  cell.
- `_heap` — declared only when a container is allocated or can grow. Mutated,
  nested and block-local containers are heap objects: a numeric handle names a
  run of header cells (base, length, capacity) followed by item cells. Static
  top-level containers may keep their initial run in `_vms`; passing one to a
  value or mutable function parameter copies it to the heap and back. Handles
  are ordinary Scratch values, so a list or map can store another handle as an
  item. Growth and access use helpers (`__vh_alloc`, `__vh_push`, `__vh_index`,
  `__vm_ensure`, ...). Allocator free lists are two fixed `_vms` cells, and
  `__vh_free` returns a header and its item run for reuse. Owned block-local
  containers and structs emit drops at scope exit, on `return`, on reassignment
  and when a stored element or field is overwritten or removed. Moves clear the
  source cells so a drop cannot release the same handle twice; top-level and
  shared roots are not dropped.
- `layout.json` records every cell and its source-level meaning.

The arena is project-wide: every target and clone reads the same `_vms` and
`_heap`. A top-level `let` starts from its literal initializer and is reset by
the generated green-flag bootstrap. A `let` in a block is reinitialized when its
block runs; a `let` in a procedure is a single cell per procedure (see
[types](types.md) for details on re-entry and recursion). The bootstrap is one
stage script; user `on flag_clicked` scripts are lowered to `event_whenbroadcastreceived`
hats and started by that script after initialization.

## Core lowerings

| Source | Blocks and storage |
| --- | --- |
| top-level `let x: num = 0;` | one cell in `_vms`; its literal initializer is written once by the green-flag bootstrap |
| `pub let x: num = 0;` | the same cell, declared on the stage and shared across targets; initialized once by the bootstrap |
| block `let x = e;` | one cell; assignment stores `e` in the enclosing block |
| block lifetime | owned container/struct bindings release their heap children at scope exit, on reassignment, or on `return`; moves clear the source cells first |
| `x` | `item (x) of _vms` (one block) |
| `x = e;` | one cell store |
| `x += e;` | read, `+`, store (3 blocks) |
| `x.y` | item of `_vms` at a constant field offset |
| `x[i]` | for a heap-backed container, a handle read plus the index helper; a static flat container keeps direct Scratch list access |
| `l[i] = e` | ensure capacity if needed, then write through the handle or `replace item (i)` |
| `l.push(v)` / `pop` / `insert` / `remove` / `set` / `reverse` / `extend` | list block or a shared helper; these are statements |
| map `get`/`get_or`/`set`/`remove`/`has` | key scan helpers and list access; `get` on a missing key is `""`, `get_or` uses its fallback |
| `if c { a } else { b }` | one `control_if_else` (or `control_if`) |
| `repeat n { b }` | one `control_repeat` |
| `repeat_until c { b }` | one `control_repeat_until` |
| `forever`/`loop` | one `control_forever` |
| `while c { b }` | `repeat_until` with `not c` (2 blocks over the condition) |
| `for i in a..b` | counter, bound and loop-variable cells; both bounds evaluated once; `repeat_until` + increment |
| `for x in items` | internal one-based cursor, loop-variable cell, `length of` and item read |
| `for k, v in map` | internal cursor stepping by 2, key and value cells, map `length` (pairs) |
| `f"…{x}…"` | `operator_join` per hole/piece |
| `match v { ... }` | nested `if_else` chain; a non-duplicable subject is stored once in a cell |
| `a == b` | one `operator_equals` (numeric then case-insensitive text) |
| `a != b` | equals + `not` (2 blocks) |
| `a < b`, `a > b` | one comparison; `<=`/`>=` are compare + `not` |
| `a && b`, `a || b` | one eager `operator_and`/`operator_or` (both sides always run) |
| `fn` call statement | setup frame cells/arguments, one `procedures_call` to the generated custom block, then copy back borrowed `&mut` arguments |
| scalar-returning `fn` call in an expression | call, copy the result cell, read it (2 blocks extra) |
| struct-returning `fn` call in a `let`/`return`/tail | call, then copy the result frame into the destination cells |
| list/map-returning `fn` call | call, read the result handle cell; assigning or passing it moves the handle from a block-local caller |
| `macro` call | inlined at compile time, zero blocks of its own |
| `return e` | store the result cell, `control_stop("this script")` |
| `bool` literal | comparison `<1 = 1>` / `<1 = 0>` |
| boolean read from a cell | `<cell = "true">` because Scratch stores booleans as text |

The table is a guide to the shape; `raven expand` is authoritative for a given
version. Costs are counted per block and do not include helpers emitted once
per project (`__vh_*`, `__vm_*`) when a program uses them.

`for` is a core form, not a prelude macro. Its variables are block-scoped and
disappear after the loop; assigning to a loop variable does not move the
counter. The body may not change the list or map the loop is walking (via
indexed assignment, field assignment, a mutating method, or a call to a
function that can write it), because the loop reads that container through the
whole body. A function that only reads the container may be called. `while` and
`loop` remain prelude
macros.

## Procedures, functions and names

A generated `fn` custom block is emitted once per target that calls it, using
that target's custom-block name and parameter display strings. A module
function used by two targets produces one definition in each target. The
procedure's `proccode`
(label + `%s`/`%n`/`%b` signature) is explicit in raven-asm and preserved by
`raven-re`; the raven compiler generates it from the declaration in source
order. Parameter names and the return shape are visible in the expansion. An
`fn` runs with `warp` only when the declaration says so; its result is stored in
VMS cells that the call site copies or reads. Struct and list/map parameters,
and struct/container returns, travel in per-call frames or handle cells and are
not Scratch custom-block inputs. `raven-opt` can inline a safe
call after lowering; use `raven build --no-optimize` to see the direct custom
block call.

## Macros

Macros are called explicitly with `!` and expanded before blocks exist. The
selected overload is chosen by argument count; omitted trailing parameters with
defaults are filled with their default expressions at the call site. Names
introduced by a macro are renamed per expansion (hygiene) to fresh cells; an
`ident` parameter uses the caller's name; an expression parameter used once may
be effectful, while one used more than once across statements must be pure.
Expansion is total: the macro definition graph is acyclic and expansion stops
at depth 32.

## Reproducibility

- Source order fixes cell numbering and procedure emission.
- Scratch IDs come from a deterministic sequence seeded by project structure;
  they do not depend on time, hash-map iteration or the machine.
- Asset MD5s and file names are content-derived. No timestamps are embedded in
  generated assets or ZIP metadata.
- Two builds of the same source tree therefore produce byte-identical `.sb3`
  files. `raven-re` rebuilds the same observable project from its reversal.
