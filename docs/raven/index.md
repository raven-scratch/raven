# The raven language

raven is a statically typed, macro-capable language that compiles to Scratch 3
project files through raven-asm. Programs are written as `.rav` source files
under a project manifest and built with the `raven` command.

```rav
sprite "Player" {
    costume "idle" = "assets/idle.svg";
    let score: num = 0;

    fn clamp(value: num, low: num, high: num) -> num {
        if value < low { return low; }
        if value > high { return high; }
        return value;
    }

    on flag_clicked {
        let speed: num = 0;
        forever {
            speed = clamp(speed + 1, 0, 10);
            motion::change_x_by(speed);
            if sensing::key_pressed(Key::Space) {
                looks::say(f"score: {score}");
            }
        }
    }
}
```

## Features

- **Typed declarations and constants.** `let` is the one variable declaration
  keyword; `const` holds compile-time literals. Top-level `let` declarations are
  target-wide, and `pub let` shares one declaration across targets. Types are
  `num`, `str`, `bool`, `list<T>`, `map<K, V>`, the typed dropdown values such
  as `Key`, `Costume` and `Sprite`, and user-defined `struct` types.
- **Green-flag initialization.** Top-level `let` initializers run once in a
  generated stage bootstrap before user `on flag_clicked` scripts, which are
  started by an internal broadcast after initialization.
- **Owned values and handles.** Scalars and dropdown values copy; lists, maps
  and structs are owned values managed by the VMS. Lists and maps nest and can
  be assigned, passed, returned and deep-cloned; structs may contain container
  fields. Block-local bindings move when used as a whole, while top-level state,
  field reads and indexing stay usable; `clone()` copies without moving. A
  block `let` may shadow an outer local or parameter. Owned heap values are
  released with deterministic scope, reassignment and container-update drops,
  and freed headers and runs are reused from allocator free lists.
- **Functions.** `fn` is the one run-time callable. It takes copy parameters
  and struct or container parameters by value, `&T`, or `&mut T`; may declare a
  return type (`num`, `str`, `bool`, a struct, or a list/map); and lowers to a
  Scratch custom block with VMS frames/handles for arguments/results. Calls
  check borrows across all arguments, and `&mut` changes are copied back.
  Without a return type it is a procedure. `warp` is an optional modifier after
  the parameters; without it the block yields normally.
- **Assets.** Costumes and sounds keep the `costume "name" = "path";` /
  `sound "name" = "path";` form and take metadata as Rust-style attributes:
  `#[center(x, y)]`, `#[bitmap_resolution(n)]`, `#[format("wav")]`, `#[rate(n)]`,
  `#[sample_count(n)]`. Assets are installed in a fixed order (the target's own
  declarations, then used modules depth-first). Attributes are metadata, not
  macros, and are rejected on other declarations. Duplicate asset names are
  errors.
- **Modules.** Files under `src/` can declare `pub` items and be imported with
  `use`. Modules hold macros, functions, constants, structs and shared
  state.
- **Compile-time macros.** `macro` is called explicitly with `!`, expands at
  compile time with typed parameters, hygiene and termination checks, supports
  trailing expression defaults and arity overloads, and is never invoked by a
  bare `name(...)`.
- **Typed dropdowns.** Scratch menus are typed values: fixed menus take variants
  (`Key::Space`, `Sprite::MousePointer`), project-name menus take
  `Costume::from("idle")`, `Sound::from("beep")`, `Backdrop::from("sky")` or
  `Sprite::from("Player")`, and raw strings are rejected. Computed values are
  accepted only where Scratch accepts reporters.
- **Structured data.** Lists and maps support indexing and mutation. Structs
  compose scalar fields and nested structs.
- **Storage model.** Program state is kept in a fixed number of stage lists
  described by the project's virtual memory system (VMS): `_vms` for cells and
  `_heap` for growable containers. No Scratch variable is created for raven
  declarations.
- **Scratch 3 compatibility.** Standard Scratch 3 blocks and the official `pen`
  and `music` extensions are supported. Blocks outside the vanilla Scratch 3
  catalog are not part of the language.
- **Inspectable output.** `raven expand` prints the raven-asm a program lowers
  to. `raven build --debug` leaves the raven-asm, `project.json` and
  `layout.json` beside the `.sb3`.
- **Reproducible builds.** Building the same source tree twice produces the same
  `.sb3` bytes.
- **Optimizer.** `raven-opt` runs by default in `raven build`: it folds
  constants, simplifies boolean conditions, removes dead or empty control flow,
  and can inline small safe local function calls. `--no-optimize` keeps the
  direct lowering.

## Writing and building a project

```sh
raven new hello
cd hello
raven check
raven build
raven expand
```

A project has a `raven.toml` manifest and `.rav` files under `src/`. A target
file declares `stage` or `sprite "Name"`; module files hold reusable
declarations. See [syntax](/raven/syntax), [types](/raven/types),
[modules](/raven/modules), [macros](/raven/macros),
[standard library](/raven/std), [lowering and VMS](/raven/lowering),
[the CLI](/raven/cli) and [design notes](/raven/design).

The manifest's `[project]` table holds `name`, `output`, `extensions` and an
optional `index_base` (`1` by default, matching Scratch; `0` makes list indices
start at zero in raven source). The generated raven-asm and Scratch project
always use Scratch's one-based list blocks; the conversion happens during
lowering.

## Relationship to the other tools

`raven` parses, type-checks and lowers raven source, then calls the raven-asm
compiler and optimiser as libraries. It does not require installed `raven-asm`
or `raven-opt` binaries on `PATH`. The generated raven-asm project can also be
compiled separately with the `raven-asm` command.

`raven-re` independently reads vanilla Scratch 3 projects back into raven-asm.
All components share the Scratch model in `raven-scratch`.
