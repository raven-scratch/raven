# Multiple files

A raven-asm project is a directory of files, and each target lives in its own. This
page covers how they connect.

## Targets

One file declares one target. The manifest lists them:

```toml
[targets]
stage = "src/stage.rasm"
sprites = ["src/sprites/player.rasm", "src/sprites/enemy.rasm"]
```

Targets are independent: they have their own variables, costumes, sounds,
procedures and scripts. The only things shared between them are the stage's
global variables and the project's broadcast messages.

## Modules

Scratch custom blocks belong to one target, so a procedure is not shared at
runtime. raven-asm copies the definition into every target that uses it.

A module is a file with no target:

```rasm
// src/lib/shapes.rasm

proc square(size: num) warp {
    control_repeat(4) {
        motion_movesteps(argument_reporter_string_number("size"));
        motion_turnright(90);
    }
}

proc polygon(sides: num, size: num) warp {
    control_repeat(argument_reporter_string_number("sides")) {
        motion_movesteps(argument_reporter_string_number("size"));
        motion_turnright(operator_divide(360, argument_reporter_string_number("sides")));
    }
}
```

A sprite opts in with `use`:

```rasm
// src/sprites/player.rasm
use "../lib/shapes.rasm";

sprite "Player" {
    costume "costume1" = "assets/costume1.svg";

    event_whenflagclicked {
        square(40);
    }
}
```

`Player` now has its own copy of `square` and `polygon`. If two sprites both
`use` the same module, each gets its own copy — which is exactly what the
Scratch editor would contain if you had dragged the blocks into both.

::: info Inclusion
raven-asm's `use` includes module contents in the importing file. A procedure
from a module becomes a separate custom block in each target that uses it. Use
`global var` and `global list` for state that should be shared across targets.
:::

## Module state

A module has no target of its own, so it cannot own a variable — a plain `var`
in a module is an error. What it *can* declare is state that has exactly one
instance for the whole project, which is a `global`:

```rasm
// src/lib/stats.rasm

global var runs = 0;
global list run_log = [];

proc record(turns: num) {
    data_changevariableby("runs", 1);
    data_addtolist(argument_reporter_string_number("turns"), "run_log");
}
```

`runs` and `run_log` are placed on the stage, and every sprite that uses
`stats.rasm` refers to the same two variables.

Compare this with a procedure that reaches for a name it does not declare:

```rasm
proc note_local() {
    data_changevariableby("per_painter", 1);
}
```

`per_painter` is not declared here. It is resolved in the target that includes
the module, so `painter.rasm` must declare it. If another sprite uses the module
without declaring the name, that sprite gets an error pointing at the line above.

In short, a module declares the state it shares and refers to state that the
including target declares.

## Rules

* **`use` paths are relative to the file that writes them.** A sprite in
  `src/sprites/` reaches a module in `src/lib/` with `use "../lib/shapes.rasm";`.
* **The `.rasm` extension is optional** — `use "../lib/shapes"` works too.
* **Modules may contain `proc` definitions, `broadcast` declarations, and
  `global var` / `global list`.** Everything else belongs to a target: a plain
  `var`, a `costume`, a `sound` or a script in a module is an error, because a
  module has no target to hang them on.
* **Modules may `use` other modules**, which is how a library is assembled.
* **A module is included once per target.** `use`-ing the same file twice from
  two paths does not duplicate its procedures.
* **Cycles are rejected**, with the chain printed:

  ```
  error: circular module inclusion
    = note: a.rasm -> b.rasm -> a.rasm
  ```

* **Included procedures are emitted first**, in the order the module was pulled
  in, followed by the target's own items. That order is stable, so rebuilds are
  reproducible.

## A larger layout

```
my-game/
├── raven-asm.toml
├── src/
│   ├── stage.rasm
│   ├── lib/
│   │   ├── shapes.rasm         drawing helpers
│   │   ├── motion.rasm         movement helpers, uses shapes.rasm
│   │   └── ui.rasm             say/think helpers
│   └── sprites/
│       ├── player.rasm         use "../lib/motion.rasm";
│       ├── enemy.rasm          use "../lib/motion.rasm";
│       └── hud.rasm            use "../lib/ui.rasm";
└── assets/
```

`player` and `enemy` each end up with their own copy of the movement helpers,
and `hud` with its own copy of the UI helpers. The source stays small; the
generated project stays exactly what Scratch expects.
