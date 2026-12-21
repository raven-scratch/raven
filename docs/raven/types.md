# Types and memory

raven has a static type system applied at compile time. The types describe the
values and storage a program uses; during execution Scratch blocks still perform
their own numeric and string coercions.

## Types

| Type | Meaning |
| --- | --- |
| `num` | A Scratch number. |
| `str` | A Scratch string. |
| `bool` | A Boolean value used by Scratch's hexagonal inputs. `true` and `false` are emitted as `<1 = 1>` and `<1 = 0>`; a stored Boolean is read by comparing the cell with `"true"`. |
| `list<T>` | A list whose items are scalars or nested lists and maps. |
| `map<K, V>` | A map from scalar keys to scalar or nested container values. |
| `struct` | A record whose fields are scalars, nested structs, lists or maps. |
| `Costume`, `Backdrop`, `Sound`, `Sprite`, `Key`, … | A typed dropdown value. It is stored as Scratch's string but only fills the matching menu slot. |

The scalar types are `num`, `str` and `bool`. Container element types and map
value types may be scalars or containers; map keys are scalars. A list or map
cannot hold a `struct`, and a struct cannot be a map key.

### Conversions and operators

- `num(x)` and `str(x)` change the static type without emitting a block. They do
  not parse, trim, round or otherwise modify the value. Scratch's own coercion
  applies when a block receives the value.
- A Boolean conversion function does not exist; comparisons produce Booleans.
- `==` compares numerically when both sides are numeric, and compares text
  case-insensitively otherwise, matching Scratch's `=` block.
- `<`, `>`, `<=` and `>=` use Scratch comparison blocks. Comparisons do not
  chain.
- `+`, `-`, `*`, `/` and `%` map to the corresponding Scratch operator blocks.
  Unary `-x` lowers to `0 - x`.
- `&&` and `||` map to Scratch's `and` and `or` blocks and evaluate both
  operands. `!` maps to `not`.
- A dropdown parameter requires its menu type. Fixed menus use variants
  (`Key::Space`, `MathOp::Floor`). Project-name menus use `from`: a literal is
  checked at compile time and a computed name is allowed only where Scratch
  accepts a reporter. A raw string is never a dropdown value.

## Storage: the VMS

Storage is allocated in a project-wide arena called the virtual memory system
(VMS). The arena is represented by stage lists:

- `_vms` contains fixed cells. Top-level `let` declarations, block `let`
  bindings, loop counters, handles, struct fields, function frames and
  compiler temporaries are cells in this list.
- `_heap` is created only when a container is allocated or can grow. It stores
  object headers (base, length, capacity) and their item cells.
- A mutable list or map value is a heap object addressed by a numeric handle.
  Static top-level containers may keep their initial cells in `_vms`; passing
  one to a function that can change it copies it to the heap and back. Nested
  containers, block-local containers and function results are heap handles.
- Heap objects are managed without a tracing collector. The generated allocator
  keeps free lists of headers and item runs in fixed `_vms` cells. A block-local
  owned container or struct releases its heap children when its block ends,
  when the binding is reassigned, or when a container element or field is
  overwritten or removed. A move clears the source cells so a value is not
  released twice. Top-level, `pub` and shared values are persistent roots and
  are not released by a local drop. Freed headers and runs are reused, so a
  long-running loop that discards containers does not grow the heap without
  bound; Scratch's 200,000-item list limit still applies.
- All targets and clones share the same project arena.
- Cells are numbered from 1 in deterministic source order. `raven build --debug`
  writes the cell map to `layout.json`; `raven expand` shows the accesses in the
  generated raven-asm.

A project that declares no runtime state does not create `_vms` or `_heap`.
Broadcast messages are stored in the project's broadcast table.

### Declarations and scope

- A top-level `let` without `pub` declares a target-wide cell or container; a
  `pub let` is a shared cell (in a module it is visible to importing targets,
  in a target file it is shared project-wide). Every `let` declaration
  requires an initializer; `pub` is allowed only on top-level items and is
  never allowed inside a block or function body.
- A top-level `let` starts from a literal initializer and is reset by the
  generated green-flag bootstrap. The bootstrap is emitted once on the stage;
  user `on flag_clicked` scripts are rewritten behind an internal broadcast so
  they run after initialization.
- `const` is a compile-time value with a literal initializer and occupies no
  runtime cell.
- A `let` inside a block declares a mutable local binding scoped to that block.
  It may shadow an outer local binding, and the shadowed name is usable again
  when the inner block ends. Block-local `let` declarations are initialized
  whenever their block runs.
- A `let` inside an `fn` is one cell per declaration, not a per-call frame.
  A recursive `fn` that returns a value or takes a struct or container
  parameter is rejected, because its result or argument frame could re-enter
  itself. A recursive void `fn` is accepted only when it takes no frame
  parameters and allocates no VMS cells (`let` or a `for` counter), which would
  otherwise be shared by every call. Two scripts in the same target that call
  the same yielding `fn` concurrently still share its non-frame cells; struct
  and container parameters live in the per-call frame.

## Values, containers and structs

Scalar values and dropdown values copy. `list<T>`, `map<K, V>` and `struct` are
owned values made of places. A list or map can be initialized from a literal, a
method result, another container, a field, an index or a function return. It
can be assigned, compared only through its methods, passed to a function and
returned. Lists and maps may be nested to any depth; a list or map cannot hold
a struct.

A block-local struct or container binding is the one owner of its value. Using
the whole binding as a value (`let b: Point = a;`, passing it to a value
parameter or destination, or returning it) moves it and leaves `a` unusable in
the rest of that block. Reading a single field does not move a struct; reading
an item through an index or copying a field out does not move its container.
Top-level and shared declarations are persistent state and can be copied from
repeatedly. `a.clone()` makes a deep owned copy without moving `a`: struct
fields and nested containers are copied recursively, so changing the clone's
nested containers leaves the original unchanged. Taking an owned container out
of an index, field or method result requires `.clone()`; local temporaries
made for borrowed calls and discarded owned results are released by the same
scope cleanup as named bindings.

### Lists

List indices are unchecked. By default they are one-based, following Scratch;
`[project] index_base = 0` in `raven.toml` switches every user-written list
index and `index_of` result to zero-based addressing while the generated
Scratch blocks still use Scratch's one-based lists:

- an out-of-range read returns the empty string;
- writing at `length + 1` appends an item;
- writing beyond `length + 1` extends the list with empty items.

Operations include indexing with `xs[i]` or `xs.at(i)`, `xs.first()`,
`xs.last()`, `xs.text()`, `xs.len()`, and the statement methods `push(v)`,
`pop()`, `insert(i, v)`, `set(i, v)`, `remove(i)`, `clear()`, `reverse()` and
`extend(other)`. `set` replaces one item; `reverse` reverses the list in place;
`extend` appends the items of another list with the same element type.
`pop()` is a statement; to keep the popped value, assign it to a declared
scalar in the same way as other list methods. `index_of(v)` returns the item's
position in the project's index base, or `0` in a one-based project and `-1` in
a zero-based project when the value is absent. The index base applies to
`xs[i]`, `at`, `insert`, `set`, `remove`, `index_of` and `for x in xs`;
`.first()` and `.last()` are unaffected. A `for x in xs` loop uses an internal
one-based cursor regardless of the project's index base.

List literals may be nested when the expected type says so, for example
`[[1, 2], [3]]` or `[n, n + 1]` inside a typed struct field or map value.
Lists whose size can change use the heap; growth is performed by shared helper
procedures in the generated raven-asm. `clone()` copies a list and all nested
containers inside it.

### Maps

A map stores alternating key and value cells. Keys are scalars; values may be
scalars or containers. `map { "a": [1, 2] }` builds a non-empty map literal;
`[]` is the empty map form. Methods:

- `m.get(k)` returns the value or the empty string when the key is absent;
- `m.get_or(k, fallback)` returns the value when the key is present, otherwise
  the evaluated `fallback` without modifying the map;
- `m.has(k)` checks whether a key exists;
- `m.set(k, v)` inserts or updates a pair;
- `m.remove(k)` removes a pair;
- `m.len()` returns the number of pairs.

Keys are compared with Scratch `=`. A map starts from `map { ... }` or from `[]`
for an empty map, for example `let scores: map<str, num> = [];`; pairs can be
added with `m.set(k, v)`. Walk a
map with `for k, v in scores { ... }`, which visits each pair once in the map's
stored order. `m.get(k)` returns a handle for a container value; mutating that
handle changes the value stored in the map. `clone()` deep-copies the map and
its container values.

### Loops and places

A `for` loop opens a block scope for its variables. A range's start and end are
evaluated once before the first turn; assigning to the loop variable inside the
body does not move the counter. The body may not change the list or map that the
loop is walking, by indexed assignment, field assignment, a mutating method or
a call to a function that can write it: the loop reads that container throughout
the body. A function that only reads the container may be called. Iterate over
another list or map, or collect changes separately and apply them after the
loop.

### Structs

```rav
struct Point { x: num, y: num }
let origin: Point = Point { x: 0, y: 0 };
origin.x = 10;
```

Fields are laid out in declaration order within the struct's frame. Structs can
be nested. A struct field may be a scalar, another struct or a list/map handle.
A struct has at most 64 cells (each list/map field occupies one handle cell).

A struct type belongs to the target or module that declares it. A struct cannot
cross a module boundary. It may be a parameter type and the return type of an
`fn` (including nested structs); a struct-returning call is a place, so it must
appear as a `let` initializer, a `return` value, or another `fn`'s tail
expression.

- Parameters may be `num`, `str`, `bool`, a dropdown type, a struct, or a list/map. Copy
  parameters (`num`, `str`, `bool`, dropdown values) are declared without a
  reference: `fn f(n: num, c: Costume)`. They correspond to Scratch custom-block
  inputs and are read by the generated argument reporter blocks. A struct or
  container parameter is passed by value by default (`p: Point`, `xs: list<num>`),
  moving a block-local argument; `p: &Point` / `xs: &list<num>` borrow for
  reading, and `&mut` borrows for reading and writing. These parameters travel
  in per-call VMS frames, so
  the generated Scratch custom block takes only the copy parameters and the
  `fn` writes borrowed struct frames and fixed top-level container copies back
  after the call.
- Borrows are checked at every call across all arguments: two `&` borrows of
  the same variable are allowed, two `&mut` borrows or an overlapping `&` and
  `&mut` borrow are errors, and a variable cannot be moved while borrowed. The
  check is deliberately whole-variable: `pair.left` and `pair.right` conflict
  when one is read-borrowed and the other mutably borrowed.
- A `&T` parameter cannot change its fields and cannot be passed where `&mut T`
  is required. `&mut T` parameters can write fields and be forwarded to calls
  taking `&mut T`; changes are copied back to the caller's place when the call
  returns. Passing a bridge through `&mut` does not move it.
- References exist only as parameter modes. There is no `&place` expression and
  no reference type for a binding, field or return type, so a borrow cannot be
  stored or returned out of the call.
- Struct/container argument and result frames are fixed VMS cells, not a
  reentrant call stack. A `fn` with a frame parameter or result is rejected if it calls
  itself; two scripts in the same target can still call the same yielding `fn`
  at the same time, and then both calls share its frame cells. Use `warp` or
  arrange for one call to finish before the other starts when that matters.
- There is no separate `proc`. An `fn` without a return type is a procedure
  with no value and compiles to one Scratch custom block.
- An `fn` may declare a return type: `num`, `str`, `bool`, a struct, or a
  list/map. A scalar return value is written to a VMS cell; struct and container
  returns are copied into a VMS frame/handle. The function stops with Scratch's
  stop-this-script block, and a call in an expression calls the generated
  operation and reads the cell (or copies the frame/handle). `return;` is
  accepted only in a void `fn`; a value-returning
  `fn` must return on every path. A recursive `fn` that returns a value is rejected.
- An `fn` may write `warp` after its parameters (and return type, when present)
  and before its body to enable Scratch's run-without-screen-refresh option.
  Without `warp` the generated custom block yields normally.
- A block `let` may shadow an outer parameter or local of the same name; the
  inner name wins until its block ends. A `fn` parameter may be borrowed
  (`&T`/`&mut T`) or taken by value, and a struct/container argument passed by
  value moves its block-local owner.

## Purity and macro arguments

Every standard-library block and expression has a purity classification:

- **pure**: no target state;
- **sampled**: reads changing state such as the timer or mouse;
- **effectful**: changes state, waits, draws or plays sound.

A macro parameter substituted more than once across statements must be given a
pure argument. A parameter used once can receive an effectful argument and its
argument is evaluated once. `let` evaluates its initializer once. Details are in
[macros](/raven/macros) and [lowering](/raven/lowering).
