---
layout: home

hero:
  name: raven
  text: Text languages for Scratch 3
  tagline: Write Scratch 3 projects as readable, versioned text, compile them to ordinary .sb3 files, and read vanilla projects back into source.
  image:
    src: /logo.svg
    alt: raven
  actions:
    - theme: brand
      text: Get started
      link: /guide/getting-started
    - theme: alt
      text: GitHub
      link: https://github.com/raven-scratch/raven

features:
  - title: raven-asm
    details: A block-level text form of Scratch 3. Each statement is one Scratch block, so the source and the project opened in the editor have the same block structure.
  - title: raven
    details: A higher-level language with typed variables, procedures, modules, macros, structured control flow and lists, maps and structs. It compiles through raven-asm.
  - title: raven-re
    details: A reverse compiler that reads a vanilla Scratch 3 .sb3 project and writes a raven-asm project which rebuilds it.
  - title: raven-opt
    details: An optimiser and block reporter for raven-asm projects, usable as a command or as a library.
---

## The tools

The repository contains three languages and a set of supporting crates that
share the same Scratch 3 model.

| Component | Input | Output | Use it when |
| --- | --- | --- | --- |
| [`raven-asm`](/raven-asm/) | `.rasm` projects | `.sb3` | You want a direct text representation of Scratch blocks. |
| [`raven`](/raven/) | `.rav` projects | `.sb3` | You want expressions, types, modules and reusable abstractions. |
| [`raven-re`](/raven-re/) | `.sb3` | `.rasm` | You want to inspect or version a Scratch project as block-level source. |
| `raven-opt` | `.rasm` | `.rasm` | You want constant folding, branch simplification or a block report. |

All four are command-line programs. `raven` also uses `raven-asm` and `raven-opt`
as libraries, so installing `raven` is enough to build a raven project.

## How it fits together

```mermaid
flowchart LR
  rav["raven source<br/>.rav"] -->|"raven expand"| asm["raven-asm source<br/>.rasm"]
  asm -->|"raven-asm build"| json["project.json"]
  json -->|"pack"| sb3["project.sb3"]
  sb3 -->|"raven-re"| asm
```

A raven program is lowered to raven-asm, which is compiled to the Scratch project
format. Starting from raven-asm directly is also supported: it is a complete
language with its own manifest, target files, modules and compiler.

## An example

The following raven program declares a sprite, a variable, a procedure and a
green-flag script:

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

`raven expand` prints the raven-asm produced from a program, and `raven build
--debug` keeps that raven-asm, `project.json` and a layout description of the
generated storage beside the `.sb3` file.

## Documentation

| Page | Contents |
| --- | --- |
| [Getting started](/guide/getting-started) | Install, create a project, build and open it in Scratch. |
| [Guide overview](/guide/) | How the components fit together and where each is documented. |
| [For LLMs](/guide/for-llms) | Using `raven explain` and the check/expand/build workflow from a model or script. |
| [raven-asm](/raven-asm/) | Grammar, target files, assets, variables, procedures and the optimiser. |
| [raven](/raven/) | Syntax, types, memory layout, modules, macros, standard library and CLI. |
| [raven-re](/raven-re/) | Reversing projects, supported projects, warnings and output. |
| [Block reference](/reference/blocks) | Every block in the catalog, generated from the compiler tables. |
