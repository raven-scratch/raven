# Architecture and design notes

raven is the high-level language in the pipeline

```
raven (.rav)  ->  raven-asm (.rasm)  ->  project.json  ->  .sb3
```

This page describes the main design choices, how programs are compiled and what
the generated Scratch project contains.

## Relationship to raven-asm

raven-asm is the lower layer. Each raven-asm statement corresponds to one Scratch
block, and raven-asm projects can be compiled without raven. raven adds
expressions, types, structured control flow, modules, macros and higher-level
data types, then lowers programs to a complete raven-asm project.

The lowering is available for inspection:

```sh
raven expand
raven build --debug
```

`raven expand` prints the generated raven-asm source. `raven build --debug`
writes that source, the uncompressed `project.json` and a layout manifest to the
output directory alongside the `.sb3`.

## Compilation pipeline

1. Parse `.rav` files and resolve modules loaded with `use`.
2. Resolve names and types, and check ownership and procedure signatures.
3. Expand macros and lower the program to raven-asm.
4. Optimise the raven-asm with raven-opt unless `--no-optimize` is passed.
5. Compile the raven-asm to `project.json` and pack the `.sb3`.

The components in steps 4 and 5 are the same `raven-opt` and `raven-asm` code used
by their standalone commands. raven embeds them as libraries.

## Storage model

Scratch variables and lists are named objects in the editor's Data panel and are
accessed by name through the `data_*` blocks. raven uses a different storage
model for its declarations, so the generated project keeps all program data in a
fixed set of stage lists and its block structure does not depend on data-panel
variable names.

The runtime arrangement is called the virtual memory system (VMS):

- `_vms` is a stage list holding fixed cells. Each cell is numbered from 1.
- `_heap` is a stage list holding heap objects for lists and maps.
- A heap list or map is addressed by a numeric handle naming a three-cell header
  (starting position, length, capacity) and its item cells in `_heap`.
- Scalars, handles, procedure results, loop counters and temporaries are cells
  in `_vms`; heap objects carry their header and items in `_heap`.
- Heap allocation uses generated helpers and free lists; owned block-local
  containers and structs release their heap children when they leave scope,
  are reassigned, or lose a stored element or field. Freed headers and runs are
  reused, and moves clear the source so a value is released once. Top-level and
  shared values are persistent roots.
- `layout.json` from `raven build --debug` records the meaning of every cell.

The VMS is shared by every target and clone in the project. A project that
declares no runtime state does not create `_vms` or `_heap`. Scratch broadcast
messages are declared in the project's broadcast table.

The Scratch `data_*` variable and list blocks are not exposed as raven
operations. State is declared with `let` and `const`, using the types
`list<T>` and `map<K, V>`, and accessed through names, fields and methods. See
[types and memory](/raven/types) and [lowering](/raven/lowering).

### Scope and re-entry

- A top-level `let` is declared in a target or module and persists for the
  project. A `pub let` is shared by all targets; a top-level `let` is
  target-wide. Its literal initializer is written by one generated green-flag
  bootstrap on the stage. The bootstrap takes over the green-flag event: user
  `on flag_clicked` scripts become receivers of an internal broadcast that runs
  after initialization. The bootstrap is emitted once, not once per target.
- A `let` inside a block is a cell reused each time its block runs. Nested
  `let` bindings may shadow outer local bindings. A `let` inside an `fn` body
  is block-scoped in the same way.
- A `let` inside an `fn` uses one cell per declaration rather than a per-call
  stack cell. A recursive `fn` that returns a value or takes a struct or
  container parameter is rejected, so its frame cannot re-enter itself; a
  recursive void `fn` without such parameters is accepted only without
  VMS-cell allocations in its body. Struct and container parameters use
  per-call VMS frames. Two scripts in one target
  that call the same yielding `fn` concurrently still share its non-frame
  cells.

## Types and values

The scalar types are `num`, `str` and `bool`. Containers are `list<T>` and
`map<K, V>` with scalar keys and scalar or container values; list items may
also be containers. `struct` groups scalar fields, nested structs, lists and
maps. A container cannot hold a struct.

Scalar values copy. Lists, maps and structs are owned values managed by the
VMS. A list or map is a heap handle; it can be created by a literal, assigned,
passed to a function, cloned and returned. Nested containers are handles stored
as items. A struct is created in a `let` initializer, returned by an `fn`, or
copied from another place, and accessed through fields.

A block-local struct or container binding has a move rule: using the whole
binding as a value moves it, after which the original name is reported as used
after a move. Reading one field does not move a struct. Top-level and shared
declarations are persistent state and remain copyable. `clone()` deep-copies a
struct's nested structs and containers. A block-local owner releases its heap
children at scope exit and on reassignment; a moved-from binding is already
cleared, so it is not released twice.

Type checking corresponds to the shapes Scratch 3 blocks accept:

- Number inputs take `num`.
- Text inputs take `str` or `num`.
- Boolean inputs take `bool`.
- Colour inputs take a `"#rrggbb"` literal or a number.
- Dropdowns take their menu type. Fixed menus use a variant such as
  `Key::Space`, `MathOp::Floor` or `Sprite::MousePointer`; project-name menus
  use `Costume::from("idle")`, `Sound::from("beep")`, `Backdrop::from("sky")`
  or `Sprite::from("Player")`. Literals are checked against declarations;
  computed names are accepted only in menus Scratch lets reporters fill.

`num(x)` and `str(x)` change the static type without emitting a block. Scratch
performs its own coercion when a block executes. There is no boolean conversion
function; write a comparison. `==` follows Scratch equality rules: numeric
comparison when both sides are numeric, case-insensitive text comparison
otherwise. `&&` and `||` evaluate both operands.

## Names and modules

Standard-library calls are written with the block's module name:

```rav
motion::move_steps(10);
sensing::answer();
control::wait(0.5);
```

Menu variants use their type name:

```rav
Key::Space
MathOp::Floor
GreaterThan::Timer
```

Names from the project use the menu's `from` constructor:

```rav
Costume::from("idle")
Sprite::from("Player")
```

Project declarations are referred to by name. `use` imports public items of a
module into the importing target's namespace:

```rav
use geometry::vec;
use geometry::vec::{dot, length};
```

Module paths are file paths under `src/` with `::` separators. Project items are
not qualified with a module path. Duplicate visible names are compile errors.
`pub` controls visibility; storage is the same VMS storage for public and
private declarations.

## Compile-time and run-time abstraction

`macro` is the compile-time abstraction. It accepts expression, identifier and
statement-block parameters (with optional trailing expr defaults), is called
with an explicit `!`, may be overloaded by non-overlapping arity, is expanded
hygienically, and has a cycle check and an expansion depth limit. A bare
`name(...)` call is always a function or standard-library call.

`#[...]` attributes are declarative metadata with no procedural macro behavior.
In 1.0 they are accepted only before `costume` and `sound` declarations; all
other uses are diagnosed.

`fn` is the run-time callable abstraction. It takes copy parameters (`num`,
`str`, `bool`, menu values) and struct parameters (`p: T` by value, `p: &T`
shared borrow, or `p: &mut T` mutable borrow), has a statement body and optional
tail expression, an optional `warp`, and may declare a return type: `num`,
`str`, `bool` or a struct (including nested structs). An `fn` without a return
type is a procedure with no result. Every `fn` is emitted once per target that
calls it as one Scratch custom block taking the copy parameters; struct
parameters and results travel through VMS frames. Borrowed arguments are copied
in, `&mut` is copied back after the call, and calls check borrows across all
arguments with a whole-variable rule. `warp` maps to Scratch's
run-without-screen-refresh setting and is off unless written.

A call to a value-returning `fn` uses the custom block plus VMS cells: one
result cell for a scalar, or a result frame of cells for a struct.
Scalar-returning calls are ordinary expressions. A struct-returning call is a
place, so it is written as the initializer of a `let`, as the value of a
`return`, or as another `fn`'s tail; reading a field copies the frame into the
destination. The lowering is a real custom-block call, not a macro expansion.
`raven-opt` may inline a call after lowering when the body is non-recursive, has
no effectful `return`-stopping mismatch, matches the caller's `warp` state and
substitutes each pure argument at most once, and the inlined program is no
larger. Recursion and re-entrant calls would need a per-call stack, so recursive
returning `fn` definitions are rejected.

Scripts start with an `on` hat.

## Scratch compatibility and reproducibility

The compiler emits blocks marked as vanilla Scratch 3 in the catalog, including
the Pen and Music extensions. Blocks from other runtimes such as TurboWarp are
reported as unsupported by raven-asm, raven, raven-opt and raven-re.

Generated identifiers are derived from project structure and source order, and
asset IDs are derived from file content. Two builds of the same source produce
byte-identical `.sb3` files. Diagnostics include source spans, notes and suggested
corrections where applicable.

## Scope

The language covers the Scratch 3 block model and common programming
abstractions. It does not include generics, traits, closures, exceptions,
`break`/`continue`, conditional expressions, casts, operator overloading or
implicit conversions. Scratch comments and loose blocks are not representable in
raven-asm. These limits are also described in the relevant reference pages.
