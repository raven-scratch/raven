# What is raven-re?

raven-re converts a Scratch 3 `.sb3` project into a raven-asm project:

```
.rav  ──▶  .rasm  ──▶  project.json  ──▶  .sb3
                                  ◀──  raven-re
```

It reads the project's targets, blocks, variables, lists, costumes, sounds and
other JSON data, and writes one raven-asm statement for each Scratch block. The
result is an ordinary raven-asm project with `raven-asm.toml`, `src/stage.rasm`,
one file per sprite, and assets under `assets/`. `raven-re` compiles its output
before exiting, so a successful conversion produces a buildable project.

```sh
raven-re my-game.sb3            # writes ./my-game/
cd my-game && raven-asm build   # writes ./dist/my-game.sb3
```

## Input requirements

raven-re reads vanilla Scratch 3 projects. It checks the project's contents,
not the name of the program that saved it. Conversion is refused, before writing
any files, when the project:

* uses a block from an edited Scratch runtime or incompatible fork;
* uses an extension other than `pen` or `music`, or loads an extension from a
  URL;
* declares `TurboWarp` in `meta.agent`;
* contains a shadow block that is not a dropdown, a custom block prototype or
  one of its parameter reporters;
* omits an asset it refers to, or is zipped with its files under a directory
  instead of at the archive root.

A project saved by the Scratch editor with one of these properties is refused
for the same reason.

## Names

Scratch variable, list, custom block and parameter names can contain characters
that are not valid raven-asm identifiers. Such a name is encoded as `re_`
followed by the name's UTF-8 bytes in hexadecimal:

```rasm
    // the project calls this variable "my score"
    var re_6d792073636f7265 = 0;
```

The encoding depends only on the original name. A name is also reserved when
two names in one target would collide, or when a sprite variable would shadow
a stage variable (which raven-asm rejects). Custom block parameter names use
the same encoding.

## Project data preserved

raven-re emits the following project data in raven-asm 1.0 syntax:

* target state: position, size, direction, visibility, draggable, rotation
  style, volume, current costume, tempo, video transparency and state, and
  text-to-speech language;
* custom block labels (`proccode`);
* costume `bitmapResolution`, rotation centre and name;
* sound `format`, `rate` and `sampleCount`;
* variable and list initial values and monitors;
* broadcasts, costumes, sounds and all vanilla Scratch 3 blocks.

## Data without raven-asm syntax

A few pieces of `.sb3` data have no raven-asm representation. raven-re reports a
warning for each and continues:

| Data | Reason |
| --- | --- |
| Scratch comments | raven-asm source has no comment objects. |
| Monitors watching a reporter block | raven-asm monitors reference variables and lists. |
| Blocks not attached to a script | raven-asm statements belong to scripts. |

Warnings are printed to standard error and do not stop conversion:

```
warning: 1 Scratch comment(s) were dropped
  = note: raven-asm has no syntax for it
```

## Compiler normalisations

Some differences in the output are normalisations that do not change runtime
behaviour:

* An input literal is written as text, so a JSON number `10` becomes the string
  `"10"`. Scratch coerces it back when the block executes.
* Fixed dropdown values are canonicalised: `"color"` becomes `"COLOR"`, and
  `"TIMER"` becomes `"timer"`.
* A lone variable, list or broadcast reporter that the project stored as
  `[12, "score", "id"]` is written as its block, `data_variable("score")`.
* Long list literals are wrapped across several lines. Whitespace between list
  items is insignificant.

## Determinism

raven-re's output depends only on the input file: names are encoded from their
text, collision disambiguation uses a hash of the declaration id in the project,
and files and declarations are written in a fixed order. Two runs over the same
bytes produce identical output, and a subsequent `raven-asm build` is
reproducible.

## Where to go next

* [Command line](/raven-re/cli) — options and exit codes.
* [What is raven-asm?](/raven-asm/) — the language of the output.
* [Block reference](/reference/blocks) — blocks that a reversal can contain.
