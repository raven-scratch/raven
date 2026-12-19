# raven-opt

A raven-asm project in, an optimised raven-asm project out.

```sh
raven-opt --manifest-path raven-asm.toml --output optimised/
raven-opt --manifest-path raven-asm.toml --in-place
```

What comes out is raven-asm source that builds with `raven-asm build` and means
what it meant before, with fewer Scratch blocks in it.

## Why it is a separate program

raven-asm promises that **one statement is one Scratch block**: what you write is
what the editor shows, and a reader can count the blocks. A compiler that folded
behind the reader's back would break that, so `raven-asm` has no way to ask for
this at all — the optimiser is a second command over a second input, and running
it is a decision the reader makes by running it.

`raven` runs it for you, because raven's macros are already lowerings a reader
never wrote. `raven build --no-optimize` is the escape.

## What it rewrites

The passes are checked against Scratch's own semantics. Some are direct
identities; others check an explicit obligation (matching `warp` mode, no
`stop this script` moved into a caller, pure repeatable arguments) and skip the
rewrite when it is not met.

* **Constant folding.** Reporters and booleans whose arguments are all literals
  become the value the VM would produce, using its arithmetic and casting rules:
  `mod(-7, 3)` is `2`, `round(-2.5)` is `-2`, and `"1" = 1` is true.
* **Branch simplification.** `if`/`if_else` with a literal condition keeps only
  the branch that runs. A taken branch ending in a cap stays inside the `if`.
* **Boolean simplification.** In boolean slots, double negation collapses and
  `and`/`or` remove literal identities or an effect-free absorbing side.
* **Local procedure inlining.** A local `proc` call is replaced by its body when
  the procedure and caller agree on `warp`, the body has no top-level cap or
  `stop this script`, parameters receive pure repeatable arguments where needed,
  and the whole target becomes strictly smaller after dead procedures are
  removed.
* **Dead procedure removal.** Unique local procedures unreachable from every
  script and live procedure are removed.

A boolean is spelled as `operator_equals` between two literals, because Scratch
has no boolean literal. Folding a condition exposes the branch removal, which is
where the saving comes from.

## What it will not do

| Not done | Because |
| --- | --- |
| Propagating a variable | `x` may be assigned between two reads. |
| Propagating a shared `_vms` list cell | Variables, counters and function results are cells of the shared list and are mutated. |
| Rearranging floating-point arithmetic | `(x + 1) + 2` and `x + 3` can round differently. |
| Folding `sensing_timer()`, `looks_size()` | They read the world; two evaluations can differ. |
| Folding a condition that only *looks* constant | The optimiser acts on literals, not on inferences. |
| Inlining a procedure that may stop the caller or changes `warp` | Those are observable; the guards refuse them. |

## How you can tell it did not change your program

* `crates/raven-re/tests/roundtrip.rs` compiles a project, reverses it, compiles
  it again, and compares the two through a fingerprint of everything Scratch can
  observe — with the optimiser on **and** off.
* The unit tests in `src/optimize.rs` pin the arithmetic against the VM's
  definitions and assert the rewrites that must *not* happen.
* `tools/bench-optimize-blocks.mjs` prints the block count of every example both
  ways and reports how many calls the inliner accepted.

## What it is worth

Run `node tools/bench-optimize-blocks.mjs` on a checkout for current numbers; the
table moves as examples and passes change. The optimiser removes blocks and
procedure definitions, especially from generated raven code where constants,
literal branches and small local procedures are common. Blocks are a static
measure; fewer blocks do not by themselves guarantee a faster project.
