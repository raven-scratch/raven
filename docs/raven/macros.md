# Macros and compile-time code

raven has two kinds of callable declarations:

| Declaration | Runs at | Compiles to |
| --- | --- | --- |
| `macro` | compile time | statements or an expression in the caller |
| `fn` | run time | a Scratch custom block plus VMS result cells |

`macro` produces no blocks of its own; its definition is expanded during
compilation. `fn` is the run-time function; without a return type it is a
procedure, and with one it also carries the returned value through VMS cells.

## `macro`

```rav
macro twice($x: expr<num>) -> num { $x + $x }

macro repeat_n($n: expr<num>, $body: block) -> stmts {
    let count: num = $n;
    repeat_until count >= 0 {
        $body;
        count -= 1;
    }
}

macro tile($x: expr<num>, $y: expr<num> = 0) -> Point { Point { x: $x, y: $y } }
```

Macros are called explicitly with `!`:

```rav
let doubled = twice!(21);
let p = tile!(3);
let q = tile!(3, 4);
repeat_n!(5, {
    motion::change_x_by(1);
});
```

A call is written `name!(args)`, `name![args]`, or, for a statement macro whose
only argument is a block, `name! { ... }`. A statement macro that takes a block
argument after ordinary arguments writes it as `name!(args) { ... }`; an
expression macro never takes a block. A closing semicolon is required for
expression calls, and optional after a trailing block.

Parameters are `expr<T>`, `ident` or `block`. An `expr` parameter is an
expression of the declared type, an `ident` parameter substitutes a name and a
`block` parameter substitutes statements. The return declaration names an
expression type (`type`, `bool`, `num`, `str`, …) or `stmts` for a statement
expansion. A trailing `expr` parameter may have a default (`$y: expr<num> = 0`);
defaults are substituted at the call site with the earlier arguments in scope.

Macros may be overloaded by arity: two declarations with the same name are
allowed when their accepted argument counts do not overlap. A declaration with
defaults accepts every count from its required parameters to its total
parameters, so another overload may not claim any of those counts; two
overloads that accept the same arity are a compile error. Overloads are resolved
by argument count, not by argument type; `expr<T>` annotations are still checked
when the selected expansion substitutes them.

Macro-introduced names are hygienic: each expansion gets fresh VMS cells, so the
expansion does not capture caller names and two expansions do not collide. An
`ident` parameter uses the caller's name. Expression parameters are substituted
at each use; an expression argument used more than once across statements must be
pure, so effectful expressions are not evaluated multiple times.

A bare `name(...)` call is not a macro call. It is parsed as a function or
standard-library call, so an old macro invocation is diagnosed with the missing
`!`.

## Attributes and macros

`#[...]` is a declarative, compile-time annotation with no run-time blocks. In
1.0 the only attributes are the metadata attributes on `costume` and `sound`
declarations (`#[center(x, y)]`, `#[bitmap_resolution(n)]`, `#[format("wav")]`,
`#[rate(n)]`, `#[sample_count(n)]`); see [syntax](syntax.md). Attributes are not
macros. A procedural attribute macro that rewrote the item it is attached to is
not part of raven 1.0: attributes describe metadata, while code generation is
spelled with `!` macro calls. The parser rejects an attribute on any other item,
so an attribute can never silently change the meaning of a function or script.

## `fn`

`fn` is a function: copy parameters (scalars, dropdown values) and struct
parameters by value (`p: Point`), shared reference (`p: &Point`), or mutable
reference (`p: &mut Point`); an optional `warp`; a statement body with an
optional tail expression; and an optional return type (`num`, `str`, `bool` or
a struct, including nested structs):

```rav
fn square(x: num) -> num { x * x }
fn clamp(value: num) -> num {
    if value < 0 { return 0; }
    return value;
}
fn origin() -> Point { Point { x: 0, y: 0 } }
fn move_board(steps: num) warp { ... }
```

Parameters are scalars, dropdown values, or structs; a struct is passed by
value (`p: Point`), borrowed for reading (`p: &Point`), or borrowed mutably
(`p: &mut Point`). `return` and the tail expression are checked against the
return type; `return;` is only for a void `fn` (one without `-> type`). A
scalar-returning call is an expression. A struct-returning call is a place: it
initializes a `let`, is returned, or is another `fn`'s tail; reading `p.x` then
reads the copied frame. Without `warp`, the custom block runs with normal
Scratch yielding; `warp` before the body turns on run-without-screen-refresh.
Each call compiles to a Scratch custom-block call, with result cells, argument
frames, or a result frame in `_vms`; `raven expand` shows that lowering, and
`raven-opt` may replace a safe call with its body when that does not make the
program larger. A recursive `fn` with a return type or a struct parameter is
rejected because its frame cells are fixed per declaration; a recursive void
`fn` without struct parameters is accepted only when it allocates no VMS cells
(`let` or a `for` counter), because those cells would be shared by every call.
See [types](/raven/types) for details.

## Expansion rules

Macro definitions form a call graph. The graph must be acyclic and expansion is
limited to 32 nested expansions. Macros can expand inside other macro bodies,
including a `for` inside another `for`; each nested call is another step in the
expansion. Overloads are checked independently and must not create a cycle in
any selected expansion.

The prelude defines:

- `loop { ... }` → `forever`
- `while cond { ... }` → `repeat_until !cond`
- `abs!`, `floor!`, `ceil!`, `sqrt!`, `ln!`, `log10!`, `exp!`, `pow10!` → one
  `operators::mathop` block each

Prelude names are ordinary visible names and a project may shadow them. The full
prelude is in `crates/raven/src/prelude.rav` and is printed by `raven expand`.

## Core language forms

Five forms have fixed lowerings in the compiler:

- `f"..."` emits a chain of `operator_join` blocks;
- `match` emits nested `control_if_else` blocks;
- compound assignment (`x += e`) emits a read, operation and write;
- `return e` writes the VMS result cell and emits a stop block;
- `for` owns a loop scope, evaluates range bounds once and refuses changes to
  the list or map it walks (its lowerings are described in
  [lowering](/raven/lowering)).

The lowering of every construct is shown in [lowering](/raven/lowering).
