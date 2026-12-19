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
```

Parameters are `expr<T>`, `ident` or `block`. An `expr` parameter is an
expression of the declared type, an `ident` parameter substitutes a name and a
`block` parameter substitutes statements. The return declaration is optional and
names an expression type (`type`, `bool`, `num`, `str`) or `stmts` for a
statement expansion.

Macro-introduced names are hygienic: each expansion gets fresh VMS cells, so the
expansion does not capture caller names and two expansions do not collide. An
`ident` parameter uses the caller's name. Expression parameters are substituted
at each use; an expression argument used more than once across statements must be
pure, so effectful expressions are not evaluated multiple times.

## `fn`

`fn` is a function: scalar parameters, an optional `warp`, a statement body
with an optional tail expression, and an optional return type (`num`, `str`,
`bool` or a struct, including nested structs):

```rav
fn square(x: num) -> num { x * x }
fn clamp(value: num) -> num {
    if value < 0 { return 0; }
    return value;
}
fn origin() -> Point { Point { x: 0, y: 0 } }
fn move_board(steps: num) warp { ... }
```

Parameters and arguments are scalars. `return` and the tail expression are
checked against the return type; `return;` is only for a void `fn` (one without
`-> type`). A scalar-returning call is an expression. A struct-returning call is
a place: it initializes a `let`, is returned, or is another `fn`'s tail; reading
`p.x` then reads the copied frame. Without `warp`, the custom block runs with
normal Scratch yielding; `warp` before the body turns on
run-without-screen-refresh. Each call compiles to a Scratch custom-block call,
with result cells or a result frame in `_vms`; `raven expand` shows that
lowering, and `raven-opt` may replace a safe call with its body when that does
not make the program larger. Recursive `fn` definitions are rejected because
the result cells are fixed per declaration. See [types](/raven/types) for
details.

## Expansion rules

Macro definitions form a call graph. The graph must be acyclic and expansion is
limited to 32 nested expansions. Macros can expand inside other macro bodies,
including a `for` inside another `for`; each nested call is another step in the
expansion.

The prelude defines:

- `loop { ... }` → `forever`
- `while cond { ... }` → `repeat_until !cond`
- `for i in a..b` and `for i in a..=b` → counted `repeat_until` with a VMS counter
- `for x in items` → index walk over a list name
- `abs`, `floor`, `ceil`, `sqrt`, `ln`, `log10`, `exp`, `pow10` → one
  `operators::mathop` block each

Prelude names are ordinary visible names and a project may shadow them. The full
prelude is in `crates/raven/src/prelude.rav` and is printed by `raven expand`.

## Core language forms

Four forms have fixed lowerings in the compiler:

- `f"..."` emits a chain of `operator_join` blocks;
- `match` emits nested `control_if_else` blocks;
- compound assignment (`x += e`) emits a read, operation and write;
- `return e` writes the VMS result cell and emits a stop block.

The lowering of every construct is shown in [lowering](/raven/lowering).
