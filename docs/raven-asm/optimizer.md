# What the optimiser does

The optimiser is a separate program and library. `raven-asm build` emits one
block per statement and does not run optimisation. Optimisation lives in the
`raven-opt` crate, which takes a raven-asm project and writes an optimised
raven-asm project:

```sh
raven-opt --manifest-path raven-asm.toml --output optimised/   # a copy
raven-opt --manifest-path raven-asm.toml --in-place            # over the project
```

The output is raven-asm source, so `raven-asm build` accepts it and every
statement still maps to one block. Because the input and output are both
projects, they can be compared or built separately.

`raven` runs the same crate during a build; `raven build --no-optimize` skips
it.

This page describes the rewrites and the checks used to verify their safety.

## Why it is a separate program for raven-asm and a build step for raven

| | raven-asm | raven |
| --- | --- | --- |
| Source relationship | one statement is one block | statements lower to raven-asm |
| Optimisation | separate `raven-opt` command | `raven build` step, on unless `--no-optimize` |
| Without optimisation | `raven-asm build` | `raven build --no-optimize` |

## Passes

Each pass is checked against Scratch's own behaviour. Some are local identities;
others carry an explicit obligation, such as a matching `warp` mode for an
inlined procedure or an effect-free argument that can be evaluated where it is
used. When that obligation is not met, the rewrite is skipped.

### Constant folding

A reporter whose arguments are all literals is replaced by the value it would
have produced.

```rasm
// before
data_setvariableto("t", operator_add(operator_multiply(2, 3), 4));

// after
data_setvariableto("t", 10);
```

The arithmetic follows the VM's own definitions, not a convenient approximation.
That matters more than it sounds, because Scratch's operators are JavaScript's
and Rust's are not:

| Expression | Scratch | Why |
| --- | --- | --- |
| `mod(-7, 3)` | `2` | Floored, not truncated. The VM computes `n % m` and adds `m` when the signs differ. |
| `mod(1, 0)` | `NaN` | Not an error and not zero. |
| `round(-2.5)` | `-2` | `Math.round` rounds half **up**; Rust's `round` rounds half away from zero. |
| `"1" = 1` | `true` | `=` casts: two numbers compare numerically, anything else as case-insensitive text. |
| `mathop("sin", 90)` | `1` | Degrees, not radians. |

A fold this table cannot answer is not made. An operator whose semantics the
optimiser cannot state exactly is left alone.

### Branch simplification and merging

An `if` whose condition the compiler can see is a literal is replaced by the
branch that runs. Both forms are handled, because both choose on the same test:

```rasm
// before
control_if(operator_gt(2, 1)) {
    looks_say("yes");
}

// after
looks_say("yes");
```

```rasm
// before
control_if_else(operator_gt(2, 1)) {
    looks_say("yes");
} else {
    looks_say("no");
}

// after
looks_say("yes");
```

The `else` half is dropped in the second case because it could not have run, and
the condition goes with it because nothing reads it any more. When the *`else`* is
the taken branch it becomes the body: the same statement with its two halves
swapped.

One case keeps the `if` and still saves work: if the taken branch ends in a
**cap block** (`control_stop`, `control_delete_this_clone`), splicing it into the
statement's slot would put the statements that follow the `if` after a cap, which
the emitter refuses and the source never had. So the statement survives as an
`if` with a literal condition and only the untaken branch is dropped.

The condition has to be a literal *the compiler put there* — either `<true>` in
your source or a fold this pass just performed. A condition that merely looks
constant, or one that reads a variable, is left alone.

### Boolean simplification

Scratch has no boolean **literal**. A hexagonal input holds a boolean *block* and
nothing else, so there is nothing to fold `operator_lt(1, 2)` *into* that is not
itself a block. The smallest block that is always true is `operator_equals(1,
1)`, and that is what the optimiser emits:

```rasm
// before
control_if(operator_lt(1, 2)) { looks_say("yes"); }

// after
control_if(operator_equals(1, 1)) { looks_say("yes"); }
```

Folding a boolean does not always save a block by itself; it exposes the branch
simplification above, which is where the saving is.

In a **boolean input slot** the optimiser also applies boolean identities to the
operand tree itself: double negation collapses to its operand, `and`/`or` drop a
literal identity, and an absorbing literal (`and(false, …)` or `or(true, …)`)
removes the other side when that side is effect-free. The same expressions in a
value slot are not rewritten: `not(not(5))` is a boolean, while `5` is not.

### Local procedure inlining and dead procedures

A call to a local procedure is replaced by the procedure's body when copying it
preserves the program and makes the target smaller. The guards are deliberately
strict:

* the procedure and the caller must agree on `warp` — copying a warp body into a
  yielding caller (or the other way round) changes when the runtime may pause;
* the procedure must not have a top-level cap block and must not contain
  `control_stop` for `this script`, because a stop inside a called procedure
  returns to the caller while the same stop inlined would end the caller;
* recursive procedures are skipped;
* arguments are evaluated once at the call site. A parameter that the body reads
  must therefore receive a pure, repeatable expression (a literal or a pure
  reporter); an unused parameter may be any effect-free expression;
* inlining is accepted only when the whole target's statement count strictly
  decreases after unreachable procedures are removed.

A unique local procedure that no script or reachable procedure calls is removed.
A procedure declaration shared with another target or a module is not pruned from
the target alone. A **module file** is only simplified item by item: its local
procedures may have callers in other files, so module-level inlining and dead
procedure removal are left to each target that uses it.

### What is not done

| Not done | Because |
| --- | --- |
| Propagating a variable | `x` may be assigned between two reads, so replacing the second read with the first value changes the program. |
| Propagating a shared `_vms` list cell | A `let`, a `for` counter and a function result are cells of the shared `_vms` list, and the cells are mutated. |
| Rearranging floating-point arithmetic | `(x + 1) + 2` and `x + 3` can round differently; only literal operands are folded. |
| Folding `sensing_timer()`, `looks_size()`, `sensing_answer()` | These read the world. Two evaluations can differ, so there is no constant to fold to. |
| Duplicating such a reporter | The same reason, from the other side. |
| Folding a condition that only *looks* constant | The optimiser acts on literals, not on inferences. |

This keeps the optimiser conservative about variables and sampled reporters while
still removing real work from generated raven programs. The largest gains usually
come from the combination of constant folding, literal branch removal, and
inlining small local procedures whose call overhead and definition both
disappear.

## Verification

Three checks, each answering a different question:

* **`crates/raven-re/tests/roundtrip.rs`** compiles a project, reverses it with
  raven-re, compiles it again, and compares the two through a fingerprint of
  everything Scratch can observe. It runs with the optimiser on *and* off, so a
  rewrite that changed the emitted blocks fails the build.
* **The unit tests in `crates/raven-opt/src/optimize.rs`** pin the arithmetic
  against the VM's definitions and assert the rewrites that must *not* happen,
  including inlining guards, boolean-slot-only coercions, cap handling, purity,
  warping, and idempotence.
* **`tools/bench-optimize-blocks.mjs`** builds each example project both ways
  and compares the block counts, and reports how many calls the inliner accepted.
  The counts measure the number of blocks in the safe rewrite set; they do not
  predict execution speed.

## Block counts

Run `node tools/bench-optimize-blocks.mjs` against the current examples to see
the numbers for a checkout. The counts change as the examples and the optimiser
change, so this page does not include a fixed table. The optimiser reduces block
count; larger reductions usually come from changing the source structure, such as
removing procedure calls and stored cells.
