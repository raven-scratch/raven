# Syntax

This is the surface of raven 1.0. A **target file** declares `stage` or
`sprite "Name"` and contains scripts; a **module file** has no target and
contains declarations. Every rule below is also reflected by `raven explain
rules`.

## Lexical form

- Line comments `//` and block comments `/* ... */` (non-nesting). Comments in
  source are not carried into the Scratch project.
- Identifiers are `[A-Za-z_][A-Za-z0-9_]*`; paths use `::`.
- Numbers keep their written spelling.
- Strings use `"..."` with the usual escapes and `\u{...}`. An f-string
  `f"score: {score}"` interpolates expressions; double braces are literal.
- `true` and `false` are the only boolean literals.
- Keywords: `bool`, `broadcast`, `const`, `costume`, `else`, `false`, `fn`,
  `for`, `forever`, `if`, `in`, `let`, `list`, `loop`, `macro`, `map`, `match`,
  `num`, `on`, `pub`, `repeat`, `repeat_until`, `return`, `sound`,
  `sprite`, `stage`, `str`, `struct`, `true`, `use`, `warp`, `while`. The old
  `var` keyword is not part of the language; the parser reports a migration
  error pointing at `let`. Likewise `proc` is gone and the parser points at
  `fn`.
- A statement ends in `;`; item declarations and block statements do not.

## Project files

A target file is exactly one of:

```rav
stage {
    // declarations, definitions, scripts
}

sprite "Player" {
    // ...
}
```

`Stage` is reserved for the stage. Sprite names are unique, and the stage must
exist. Declarations may appear in any order; scripts only start with `on`.

A module file has no `stage`/`sprite` and may declare `pub` `let`, `const`,
`struct`, `costume`, `sound`, `fn`, `macro`. Every item in a module except a
`costume` or `sound` must be `pub`. A costume or sound in a module is installed
in every target that uses the module, after that target's own assets and in the
module order described below.

## Declarations

```rav
let score: num = 0;                  // top-level: target-wide VMS cell
pub let total: num = 0;              // top-level: shared across targets
let names: list<str> = ["a", "b"];   // own container by declaration
let flags: map<str, bool> = [];      // maps start empty
const LIMIT: num = 10;               // literal constant
struct Point { x: num, y: num }
broadcast "reset";
#[center(24, 24)]
#[bitmap_resolution(2)]
costume "idle" = "assets/idle.svg";
#[format("wav")]
#[rate(44100)]
sound "beep" = "assets/beep.wav";
```

- There is one declaration keyword for variables: `let`. A top-level `let`
  without `pub` is target-wide VMS state (and module items must be `pub`);
  inside a block it declares a block-scoped binding that shadows an enclosing
  name only inside that block.
- `pub` is allowed only on top-level items. In a module it makes the item
  visible to every target that imports the module; on a target file's
  top-level `let` it makes that state shared project-wide. Other target-level
  items stay local to their target (share code through modules). Every `let`
  has an initializer. `pub` is forbidden inside a block or function body.
- Top-level `let` initializers are literals: a scalar literal, a list literal,
  a struct literal, or `[]` for a map. Computed starting values belong in a
  script. `const` initializers must also be literals.
- Every top-level `let` is initialized once by a generated green-flag bootstrap
  after the project starts. The bootstrap runs before user scripts by taking
  over the green-flag event; existing `on flag_clicked` scripts are rewritten to
  an internal broadcast receiver. A top-level `let` is reset to its initializer
  when the green flag is clicked. `const` is compile-time and has no runtime
  cell.
- Assets keep the base form `costume "name" = "path";` and
  `sound "name" = "path";`. Metadata is written as Rust-style attributes before
  the declaration, one per line or stacked, in any order:
  `#[center(x, y)]`, `#[bitmap_resolution(n)]` (positive whole number) for a
  costume; `#[format("wav")]`, `#[rate(n)]` (positive whole number),
  `#[sample_count(n)]` (non-negative whole number) for a sound. Omitted
  attributes keep Scratch's defaults. A center takes two numbers, never strings.
  Attribute names are snake_case. Unknown, duplicate or malformed attributes
  are errors. There is no bulk array declaration.
- Assets install in a deterministic order: the target's own costumes or sounds
  first, in source order, then those of every module the target uses. Modules
  are visited depth-first in `use` order, dependencies before the module that
  imports them and each module only once, in source order. Reusing an asset name
  in the same target is a compile error, so the order has no hidden duplicates.
- `struct` fields are scalar types, other structs, or list/map types; a struct
  is limited to 64 cells.

Types are `num`, `str`, `bool`, `list<T>`, `map<K, V>`, and user `struct` names.
List items and map values may themselves be lists or maps; map keys are scalars,
and containers cannot hold structs. `list` and `map` are type names only; there
are no separate `list` or `map` declaration keywords.

## Definitions

```rav
fn move_board(steps: num, warp_mode: bool) warp { ... }
fn reset_score() { ... }
fn clamp(value: num, low: num, high: num) -> num { ... }
fn square(x: num) -> num { x * x }
fn distance(a: &Point, b: &Point) -> num { ... }
fn advance(p: &mut Point) { p.x += 1; }
fn mirrored(p: Point) -> Point { p.clone() }
macro twice($x: expr<num>) -> num { $x + $x }
macro tile($x: expr<num>, $y: expr<num> = 0) -> Point { Point { x: $x, y: $y } }
let doubled = twice!(21);
```

- `fn` is a function. It takes parameters that are scalars, dropdown values,
  structs or list/map containers; a struct or container parameter is written
  `p: Point` / `xs: list<num>` for an owned value, `p: &Point` for a read
  borrow, or `p: &mut Point` for a mutable borrow. Copy parameters are never
  `&`. It has a statement body and an optional tail expression, and may declare
  a return type: `num`, `str`, `bool`, a struct, or a list/map. A `return`
  statement and a tail
  expression are both checked against the declared type. A function without a
  return type is void. An optional `warp` keyword after the return type runs
  the custom block without screen refreshes; without it the block yields like
  any Scratch custom block. Calls compile to a Scratch custom block plus VMS
  result cells; a struct-returning call is a place, and a container return is a
  value carrying a heap handle. See [types](types.md). A recursive `fn` that
  returns a value or takes a struct or container
  parameter is rejected; a recursive void `fn` without struct parameters is
  accepted only when it allocates no VMS cells in its body (`let` or a `for`
  counter). `raven-opt` may inline a safe call when the result is no larger
  than the call it replaces.
- `macro` is the compile-time abstraction and can return an expression or
  statements. Parameters are `$name: expr[<type>]`, `$name: ident`, or
  `$name: block`; a trailing `expr` parameter may have a default. Macros are
  called with an explicit `!` (`twice!(21)`, `repeat_n!(5, { ... })`, or
  `name! { ... }`), never by a bare `name(...)` call. Overloads are distinguished
  by arity, and their accepted arities must not overlap. Macros are hygienic and
  total (the definition graph is acyclic; the expansion depth limit is 32). A
  macro parameter used more than once across statements must be pure; see
  [macros](macros.md).
- `return value;` is allowed only in a non-void `fn`. In a void `fn` only
  `return;` is accepted. The value is carried by a VMS cell or
  struct frame and the generated Scratch block is still a custom block.
- `#[...]` attributes are declarative metadata, not macros. In 1.0 they are
  accepted only on `costume` and `sound` declarations; there are no procedural
  attribute macros. Compile-time code generation uses macro calls with `!` (or
  the prelude's keyword macros `while` and `loop`).

Scripts are attached only through hats:

```rav
on flag_clicked { ... }
on key_pressed(Key::Space) { ... }
on clicked { ... }
on stage_clicked { ... }
on clone_start { ... }
on broadcast_received("reset") { ... }
on backdrop_switches_to("sky") { ... }
on greater_than(GreaterThan::Timer, 5) { ... }
```

## Statements

- `let [name [: type] = expr];`, assignment, and `+=`, `-=`, `*=`, `/=`, `%=`.
- `if cond { ... } else if cond { ... } else { ... }`.
- `repeat n { ... }`, `repeat_until cond { ... }`, `forever { ... }`,
  `while cond { ... }`, `loop { ... }`.
- `for i in a..b { ... }` (exclusive), `for i in a..=b { ... }` (inclusive),
  `for x in list { ... }` and `for key, value in map { ... }`. A range's two
  ends are evaluated once before the first turn. A list or map loop names a
  declared container, not an arbitrary expression. The loop variables live only
  in the loop; assigning to one does not change the iteration. The body may not
  change the list or map it is walking, directly or through a called function
  that writes it.
- `match value { 0 => ..., 1 => ..., _ => ... }` — a literal or const pattern
  per arm; `_` must be last.
- Procedure calls used as statements, and container method statements.
- There is no `break`, `continue`, `pub` inside a block or function, or `as`.

## Expressions

Rust precedence and the usual operators, but the operators are Scratch's:

- `+ - * / %` are one block each; unary `-x` is `0 - x`.
- `==` follows Scratch equality (numeric when both sides are numeric,
  otherwise case-insensitive text). `!=` is equality plus `not`. Relational
  operators are Scratch comparisons and do not chain.
- `&&` and `||` are eager, like Scratch's `and`/`or`. `!` is `not`.
- Lists: literals `[1, 2]` (nested when the expected type says so),
  `l[i]`, `l.at(i)`, `l.first()`, `l.last()`, `l.text()`; assignment to
  an index grows the list. Statement methods are `push`, `pop`, `insert`,
  `set`, `remove`, `clear`, `reverse` and `extend`. Indices are unchecked (an
  out-of-range read is the empty string). They are one-based by default, or
  zero-based when the manifest sets `[project] index_base = 0`; see
  [types](types.md).
- Maps: literals `map { "a": [1] }` (and `[]` for the empty map), `m.get(k)`,
  `m.get_or(k, fallback)`, `m.has(k)`, `m.set(k, v)`,
  `m.remove(k)`.
- Struct fields: `p.x` (a statically known VMS cell).
- Conversions: `num(x)` and `str(x)` are free re-tags with no parsing or
  rounding. There is no `bool(x)`; write a comparison.

A standard-library call must name its module: `motion::move_steps(10)`. A
project-defined procedure, macro, `fn` or `const` is called by its bare name after
`use`. Dropdowns use their menu type: fixed menus are variant types such as
`Key::Space`, `MathOp::Floor`, `GreaterThan::Timer` or `Sprite::MousePointer`;
project-name menus use `Costume::from("idle")`, `Sound::from("beep")`,
`Backdrop::from("sky")` or `Sprite::from("Player")`. A literal is checked
against the project's declarations, and a computed name is accepted only in a
menu Scratch lets a reporter fill. A raw string is not a dropdown value.

## Ownership and places

`num`, `str`, `bool` and dropdown values copy. `list<T>`, `map<K, V>` and
`struct` are owned values. Lists and maps can be created by literals, method
results, fields, indices or function calls, assigned, passed to functions,
cloned and returned. Structs are created by a `let` initializer, returned by an
`fn`, or built as a place. A struct-returning call is accepted only where a
place is made (`let`, `return`, or a tail expression).

A block-local struct or container binding follows a move rule. Writing
`let b: Point = a;` moves the whole value out of `a`; `a` is then unusable in
that block. Copying one field out of a struct does not move the struct; an
index or field read borrows or shares that container; taking an owned copy out
of it requires `.clone()`. Top-level and shared declarations are persistent
state, not owning local bindings, so copying from them is always allowed.
`a.clone()` makes a deep copy without moving `a`. An owned local releases its
heap children when its block ends, when it is reassigned, or when a stored
element or field is overwritten or removed; moved-from cells are cleared first.

Struct and container parameters are copied into a per-call VMS frame.
`p: Point` moves a block-local argument into that frame (the caller's binding
becomes unusable); `p: &Point` and `p: &mut Point` borrow the caller's place
instead. Borrowed arguments are copied in and, for `&mut`, copied back after the
call. A call is
checked as a whole: two `&` borrows of one variable are allowed, but a `&mut`
borrow cannot overlap another borrow or a move of the same variable. A shared
`&` parameter rejects field writes and forwarding to `&mut`; a mutable `&mut`
parameter may write and forward. Borrow conflicts are reported at the call
site. A block `let` may shadow an outer local or parameter of the same name.
See [types](types.md).

## Modules

Module paths are file paths under `src/` joined with `::` (without the `.rav`
extension). `use geometry;` imports the module's public items into the target's
single namespace; `use geometry::{dot, length};` additionally checks that those
items exist and are public. There are no module-local aliases or qualified
project paths: standard-library paths are the only qualified calls. Duplicate
visible names are compile errors. `src/lib.rav`, if present, is the default
module entry; other modules are found by path.

## Standard library

See [std](std.md). The language covers all vanilla Scratch blocks plus the
official Pen and Music extensions. Blocks outside vanilla Scratch 3 are rejected.
Scratch variable and list blocks are not part of the raven surface; state is
declared through the forms described in [types](types.md).
