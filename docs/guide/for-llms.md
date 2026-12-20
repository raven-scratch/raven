# Using raven from an LLM or script

A model or generated program can write raven without opening the Scratch editor
by using the compiler's printable reference and validation commands.

## Reference commands

```sh
raven explain              # index of language reference pages
raven explain rules grammar stdlib
raven explain all
raven explain --json       # index as JSON
raven explain --grep loop  # search page titles and lines
raven-asm catalog --json   # blocks, inputs, fields and stability
```

`raven explain` contains a language reference and an embedded copy of the
documentation in this site. Pages generated from compiler tables — standard
library bindings, menus and block catalog — match what the compiler accepts.
Use it as the current reference for a given build.

## Commands

```sh
raven check        # parse, resolve, type check and expand; writes nothing
raven expand       # print the lowered raven-asm project
raven build        # write dist/<name>.sb3
raven build --debug  # also keep dist/asm, dist/project.json and dist/layout.json
```

`raven check` reports syntax, name and type errors with source spans. `raven
expand` shows the raven-asm for a program, including the storage cells generated
for variables and containers. `raven build` runs raven-asm and raven-opt to
produce the `.sb3`.

For end-to-end validation, `tools/validate-sb3.js` loads a built `.sb3` into a
Scratch VM and runs it. It needs a checkout of Scratch's `scratch-vm`.

## Workflow

1. Read `raven explain overview rules grammar stdlib` once before writing code.
2. Create `.rav` files under the project's `src/` directory.
3. Run `raven check` and fix diagnostics.
4. Run `raven expand` to inspect the generated raven-asm when needed.
5. Run `raven build` and, when available, validate the `.sb3` in the Scratch VM.

## Language facts

These points are useful when generating raven code:

- Standard-library calls use their module name, for example
  `motion::move_steps(10)`. Project-defined functions, macros and
  constants are called by bare name after `use`.
- `let` is the only variable declaration keyword. At the top level of a target
  or module it declares persistent VMS state and requires an initializer;
  `pub let` shares that state across targets. Inside a block it is a
  block-scoped binding. `pub` is allowed only on top-level items.
- Top-level `let` initializers are literals written once by a generated
  green-flag bootstrap. User `on flag_clicked` scripts are rewritten to an
  internal broadcast so they run after initialization. `const` is compile-time.
- All variables and temporary values use a project-wide virtual memory system
  stored in the stage lists `_vms` and `_heap`. Scratch variable and list blocks
  are not part of the raven language. `raven expand` and `layout.json` show the
  cell layout.
- One raven-asm statement corresponds to one Scratch block. raven constructs
  that need multiple blocks are lowered to raven-asm, which `raven expand` shows.
- Macros are called with `!` (`twice!(21)`, `repeat_n!(5, { ... })`) and
  expanded at compile time; bare `name(...)` is only for functions and standard
  blocks. Macro parameters may have trailing defaults and macros may be
  overloaded by arity; expansion stops at the documented depth limit of 32. A
  `for` inside another `for` is allowed.
- Dropdowns are typed values. Fixed menus take variants such as
  `Key::Space` or `Sprite::MousePointer`; project-name menus take
  `Costume::from("idle")`, `Sound::from("beep")`, `Backdrop::from("sky")` or
  `Sprite::from("Player")`, with raw strings rejected. Asset metadata is
  written as attributes (`#[center(x, y)]`, `#[bitmap_resolution(n)]`,
  `#[format("wav")]`, `#[rate(n)]`, `#[sample_count(n)]`) before `costume` or
  `sound`; attributes are metadata, not macros.
- `&&` and `||` evaluate both operands, as Scratch's `and` and `or` blocks do.
  Comparisons do not chain.
- List, map and struct values are owned values managed by the VMS: declare them
  with `let` and the types `list<T>`, `map<K, V>` or a `struct`, then mutate
  them through methods or field access. List items and map values may be
  nested lists or maps; struct fields may also be lists or maps. Containers
  cannot hold structs. Containers can be literals, assigned from expressions,
  passed to functions, cloned and returned. Statement methods: `push`, `pop`, `insert`, `remove`,
  `clear`, and `set` for lists and maps, plus list `reverse` and `extend`.
  Value methods: list `first`, `last`, `at`, `len`, `contains`, `index_of`,
  `text`; map `get`, `get_or`, `has`, `len`. A map starts from `map { ... }`,
  or `[]` when empty; add pairs with `set`.
- `for i in a..b`, `for i in a..=b` (bounds evaluated once), `for x in xs`
  (list), and `for k, v in map` are core forms with block-scoped loop
  variables. A loop body may not mutate the list or map it is walking. The
  list/map must be a declared name.
- List indices are one-based by default (Scratch's convention). A project can
  set `[project] index_base = 0` in `raven.toml`; then `xs[i]`, `xs.at(i)`,
  `insert`, `remove`, `index_of` and `for x in xs` use zero-based positions
  (absence is `-1`). `first()` and `last()` are unaffected, and generated
  Scratch blocks remain one-based.
- Using a block-local struct or container binding as a whole value moves it,
  leaving the original name unusable in that block; reading a field does not
  move a struct, and indexing a container does not move it. Top-level and
  shared declarations remain copyable, and `a.clone()` deep-copies a struct or
  container without moving it. Block `let` bindings may shadow outer names.
- `fn` is the only run-time callable: parameters may be scalars, dropdown values,
  structs or list/map containers (`p: Point` by value, `p: &Point` shared
  borrow, `p: &mut Point` mutable borrow), with optional `warp`, an optional
  return type (`num`, `str`, `bool`, a struct or a list/map), and a statement
  body with an optional tail expression.
  Without a return type it maps to one Scratch custom block with no result.
  With one, it uses the custom block plus VMS result cells (or a struct result
  frame). Struct parameters use per-call VMS frames; `&`/`&mut` arguments are
  copied in and `&mut` is copied back. Calls check borrows across all
  arguments: shared borrows may repeat, but mutable borrows cannot overlap
  another borrow or a move of the same variable (whole-variable rule).
  `&T` parameters cannot write or become `&mut T`.
- `warp` is written after the parameters/return type and before the body; it
  maps to Scratch's run-without-screen-refresh option and is off by default.
- `return value;` belongs only to non-void `fn`; void functions accept `return;`.
  A recursive `fn` that returns a value or takes a struct/container parameter
  is rejected; a recursive void `fn` without frame parameters is accepted only
  when it allocates no VMS cells in its body.

## Editing the compiler

`AGENTS.md` at the repository root describes the crate layout, block catalog,
generated references, test commands and conventions. The generated block
reference can be refreshed with:

```sh
cargo run -p raven-asm -- catalog --markdown > docs/reference/blocks.md
```
