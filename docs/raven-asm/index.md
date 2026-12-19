# What is raven-asm?

raven-asm is a text language for Scratch 3 projects. Each statement corresponds
to one Scratch block, and project structure such as targets, variables, lists,
procedures, assets and target state is written as declarations in `.rasm` files.
The `raven-asm` command compiles a project to a standard `.sb3` file.

```rasm
sprite "Player" {
    costume "idle" = "assets/idle.svg";
    var score = 0;

    event_whenflagclicked {
        data_setvariableto("score", 0);
        control_forever {
            motion_movesteps(10);
            data_changevariableby("score", 1);
        }
    }
}
```

A statement uses the Scratch block's opcode and arguments:

- `motion_movesteps(10);` compiles to one `motion_movesteps` block with `STEPS = 10`.
- `control_if(condition) { ... }` compiles to a `control_if` block with a substack.
- `data_setvariableto("score", 0);` compiles to the `data_setvariableto` block.

`proc` definitions and calls are the exception to the one-statement statement
form: Scratch stores a custom block as a `procedures_definition` containing a
`procedures_prototype`, and calls as `procedures_call` blocks. One `proc`
declaration maps to the definition and one call maps to one call block. Details
are in [blocks](/raven-asm/blocks) and [procedures](/raven-asm/procedures).

## What raven-asm adds to Scratch

- Files and a project manifest, for version control and multiple targets.
- Declarations for variables, lists, broadcasts, costumes, sounds, target state
  and monitors.
- `use` for sharing modules of procedures.
- Target state, custom block labels (`proccode`) and asset metadata such as
  bitmap resolution and sound format, rate and sample count.
- Compile-time checking of opcodes, argument counts, input shapes, dropdown
  values, variable and list names, and procedure calls.
- Deterministic identifiers and reproducible builds.

## Language scope

- Targets: one stage and any number of sprites.
- Blocks: the Scratch 3 core catalog plus the Pen and Music extensions.
- Variables and lists have Scratch's two scopes: stage-global and sprite-local.
- Custom blocks support string, number and Boolean parameters and the `warp`
  flag.
- Assets: SVG, PNG, JPG, BMP and GIF costumes; WAV and MP3 sounds.
- Blocks from Scratch modifications such as TurboWarp are reported as
  unsupported.

## Project workflow

```sh
raven-asm new hello
cd hello
raven-asm check
raven-asm build
```

The output is `dist/hello.sb3`. The project layout, manifest fields and build
output are described in [project structure](/raven-asm/project-structure).

## Related tools

- [raven](/raven/) is the higher-level language. It compiles to raven-asm and
  provides expressions, types, macros, lists, maps and structs.
- [raven-re](/raven-re/) reads a vanilla Scratch 3 `.sb3` and writes a
  raven-asm project.
- `raven-opt` optimises raven-asm projects as a separate command or library.

## Compilation

```mermaid
flowchart TD
  man["raven-asm.toml"] -->|"parse"| targets["target files"]
  targets -->|"use"| modules["modules"]
  modules -->|"one statement, one block"| blocks["blocks"]
  blocks -->|"pack"| sb3[".sb3"]
```

The block catalog in `crates/raven-scratch/src/catalog.rs` defines the available
blocks; the generated [block reference](/reference/blocks) is produced from it.
