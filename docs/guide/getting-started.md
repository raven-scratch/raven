# Getting started

This walkthrough creates a Scratch 3 project with the raven tools, builds it,
opens the result in Scratch and shows how the same project looks in raven-asm,
raven and the reverse compiler raven-re.

## Install

The repository is a Cargo workspace.

```sh
git clone https://github.com/raven-scratch/raven
cd raven
cargo install --path crates/raven-asm
cargo install --path crates/raven
cargo install --path crates/raven-re
cargo install --path crates/raven-opt
```

The commands can also be run from the checkout:

```sh
cargo run -p raven-asm -- <command>
cargo run -p raven -- <command>
cargo run -p raven-re -- <command>
cargo run -p raven-opt -- <command>
```

## Create a raven-asm project

```sh
raven-asm new hello
cd hello
```

`raven-asm new` creates a project with a manifest, a stage file, one sprite and
two small SVG costumes:

```text
hello/
├── raven-asm.toml
├── .gitignore
├── README.md
├── src/
│   ├── stage.rasm
│   └── sprites/
│       └── sprite1.rasm
└── assets/
    ├── backdrop1.svg
    └── logo.svg
```

## Build and open

```sh
raven-asm build
```

The output is `dist/hello.sb3`. Load it in the [Scratch editor](https://scratch.mit.edu/projects/editor/)
with File ▸ Load from your computer, or in the Scratch player. The project has a
stage backdrop and one sprite wearing the logo costume.

Other commands:

```sh
raven-asm check        # parse and validate without writing files
raven-asm build --debug  # also write dist/project.json
raven-asm clean        # remove dist/
```

## Add a script

Open `src/sprites/sprite1.rasm`:

```rasm
sprite "Sprite1" {
    costume "logo" = "assets/logo.svg";
}
```

Add a green-flag script:

```rasm
sprite "Sprite1" {
    costume "logo" = "assets/logo.svg";

    event_whenflagclicked {
        looks_sayforsecs("Hello, world!", 2);
    }
}
```

Each statement names a Scratch block by its opcode. Every statement ends in a
semicolon, and arguments follow the order shown in the
[block reference](/reference/blocks). Strings and numbers keep the spelling you
write; `2`, `2.0` and `2.00` are stored as written.

Build again and the sprite says "Hello, world!" for two seconds when the green
flag is clicked.

## Blocks with a body

A block with a Scratch `SUBSTACK` takes a block in braces:

```rasm
sprite "Sprite1" {
    costume "logo" = "assets/logo.svg";

    event_whenflagclicked {
        motion_gotoxy(-100, 0);
        motion_pointindirection(90);
        control_repeat(10) {
            motion_movesteps(20);
            looks_sayforsecs("Wheee!", 0.2);
        }
    }
}
```

This is the same as the Scratch blocks:

```text
when green flag clicked
go to x: (-100) y: (0)
point in direction (90)
repeat (10)
    move (20) steps
    say [Wheee!] for (0.2) seconds
```

## Target state

Scratch stores a sprite's starting position, direction, size, visibility and
rotation style beside its blocks. In raven-asm these are written in a `state`
item:

```rasm
sprite "Sprite1" {
    state { visible = true; x = -100; y = 0; direction = 90; }
    costume "logo" = "assets/logo.svg";
}
```

Omitted keys keep Scratch's defaults. See [raven-asm syntax](/raven-asm/syntax)
for the complete list.

## The same project in raven

`raven new` creates a project in the higher-level language. Its default script
says hello:

```rav
// src/sprites/sprite1.rav
sprite "Sprite1" {
    costume "logo" = "assets/logo.svg";

    on flag_clicked {
        let greeting = "Hello, world!";
        looks::say_for_secs(greeting, 2);
    }
}
```

```sh
raven new hello
cd hello
raven check
raven build
raven expand
```

`raven expand` prints the raven-asm source produced from the raven source.
`raven build` writes `dist/hello.sb3`.

`raven new hello --with-module` also creates a module and shows how `use` and
`pub` work:

```rav
// src/lib/greeting.rav
pub const GREETING: str = "Hello, world!";

pub fn greet(message: str) {
    looks::say_for_secs(message, 1);
    control::wait(0.5);
    looks::say_for_secs(message, 1);
}
```

```rav
// src/sprites/sprite1.rav
use lib::greeting::{greet, GREETING};

sprite "Sprite1" {
    costume "logo" = "assets/logo.svg";

    on flag_clicked {
        greet(GREETING);
    }
}
```

The rest of the raven documentation covers the standard library, lists, maps,
structs, modules, macros, functions, `warp` and calls. `raven expand`
shows the raven-asm for any program, and `raven explain` prints a
machine-readable language reference.

## Reading a project back

`raven-re` reads a Scratch 3 `.sb3` and writes an equivalent raven-asm project:

```sh
raven-re dist/hello.sb3 --output hello-asm
cd hello-asm
raven-asm check
raven-asm build
```

The output contains `raven-asm.toml`, `src/stage.rasm`, a file per sprite and
every costume and sound under `assets/`. Projects using blocks outside vanilla
Scratch 3 or unsupported extensions are rejected; data that raven-asm does not
represent is reported as a warning. See [raven-re](/raven-re/).

## Next steps

* [Project structure](/raven-asm/project-structure) — manifest, target files and modules.
* [raven-asm syntax](/raven-asm/syntax) — the complete grammar.
* [Blocks and Scratch](/raven-asm/blocks) — how statements map onto blocks.
* [raven language](/raven/) — syntax, types and the memory layout.
* [Lowering](/raven/lowering) — how raven constructs become raven-asm.
* [raven-re](/raven-re/) — the reverse direction.
* [Block reference](/reference/blocks) — every block in the catalog.
