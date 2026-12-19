# Modules and libraries

A module is a `.rav` file without a `stage` or `sprite` declaration. Its path is
its location under `src/`, written with `::` and without `src/` or `.rav`. For
example, `src/geometry/vec.rav` is imported as `geometry::vec`.

```rav
use geometry::vec;
use geometry::vec::{dot, length};
```

- `use path;` makes every public item of the module visible by name in the
  importing target.
- `use path::{a, b};` also requires `a` and `b` to be public items of that
  module. Listing items documents what the file uses; it does not restrict the
  rest of the module's public names.
- The prelude macros (`while`, `for`, `loop`, `abs`, `floor`, ...) are available
  without an import and may be shadowed by a project declaration.

## Names

All names visible in a target share one namespace: the target's own declarations
and the public items of each module it uses. Project modules are not qualified
with their path at use sites, and import aliases do not exist. If two visible
items have the same name, the compiler reports a duplicate-name error.

Standard-library blocks use their module name as a qualifier (`motion::move_steps`),
which separates standard blocks from project declarations.

## Visibility

Module items are declared `pub`, with one exception: a `costume` or `sound` in a
module is attached to every target that uses the module and does not need `pub`.

- A non-`pub` function, macro, constant, `let` declaration or struct
  in a module is a compile error. A `let` declaration requires an initializer.
- `pub` controls visibility on top-level items and is forbidden inside a block
  or function body. Storage for module `pub let` declarations is a shared VMS
  cell; storage for functions is generated per importing target, as described
  below.

## What `use` generates

- `macro` and `const` are compile-time only and add no blocks at run time.
- An `fn` is emitted as a Scratch custom block (with VMS result cells or a
  result frame when it returns a value) in every target that uses the module
  and calls it. Each copy is a separate custom block definition in that target;
  the target shares the project's VMS cells. `warp` is copied from the
  declaration. Struct return types must be visible in the importing target;
  otherwise the call is diagnosed.
- A `pub let` is one shared declaration in the project arena, regardless of how
  many targets import it. Its literal initializer is written once by the
  generated green-flag bootstrap.
- Each `costume` and `sound` is added to every target that uses the module, after
  the target's own assets, in module order. The module order is depth-first in
  `use` order, dependencies before the module that imports them, each module
  visited once. Reusing an asset name in one target is an error.

## Cycles and diagnostics

Import cycles are reported with the path of the cycle. Unknown modules, unknown
items in a `use` list, duplicate visible names and use of private items are
compile errors with source spans. `use` declarations appear before other items
in a file. Modules may import other modules.

## Example

```rav
// src/lib.rav
pub let target_score: num = 0;

pub fn add(a: num, b: num) -> num { a + b }

pub fn reset_score() {
    target_score = 0;
}
```

```rav
// src/stage.rav
use lib;

stage {
    let calls: num = 0;

    on flag_clicked {
        target_score = add(target_score, 1);
        calls += 1;
    }

    on broadcast_received("reset") {
        reset_score();
    }
}
```

Both the stage and other importing targets see `target_score` as the same VMS
cell. `calls` is the stage's own cell. The arena is shared by every target.
