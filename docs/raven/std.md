# Standard library

The standard library maps raven syntax to the Scratch 3 block catalog. Calls name
the Scratch category they belong to:

```rav
motion::move_steps(10);
looks::switch_costume_to(Costume::from("idle"));
control::wait(0.5);
sensing::answer();
operators::mathop(MathOp::Floor, 2.5);
sound::play(Sound::from("beep"));
```

A bare name such as `move_steps` is not a standard call. The compiler reports the
qualified form, `motion::move_steps`, in the diagnostic. Module qualifiers also
keep standard blocks distinct from project declarations.

## Blocks and inputs

- Argument order follows the Scratch block: inputs first, then dropdown fields.
- Each parameter takes the input shape Scratch expects: number, text (string or
  number), Boolean, colour (`"#rrggbb"` literal or number) or a menu type.
- Every dropdown has a menu type: fixed menus are variant types such as
  `MathOp`, `GreaterThan`, `RotationStyle`, `Key`, `Effect`, `NumberName`,
  `StopOption`, `DragMode` and `FrontBack`; project-name menus are `Costume`,
  `Backdrop`, `Sound` and `Sprite`.
- `Sprite` is the target selector for goto, glide, point-towards, touching,
  distance and sensing-of blocks. Its special targets are variants such as
  `Sprite::MousePointer`, `Sprite::EdgeOfStage`, `Sprite::RandomPosition`,
  `Sprite::Myself` and `Sprite::Stage`. A menu only accepts the special
  targets Scratch allows for that block.
- A name from the project is written `Costume::from("idle")`,
  `Backdrop::from("sky")`, `Sound::from("beep")` or `Sprite::from("Player")`.
  A literal is checked against the target's declarations and a typo gets a
  suggestion. A computed name such as `Costume::from(name)` is accepted only
  where Scratch's menu accepts reporters.
- Dropdown fields (for example the key on `on key_pressed`) are fixed in the
  block and require a constant variant or literal; a variable or expression is
  rejected. A raw string is not a dropdown value.
- A stored dropdown value has its menu type; for example
  `let c: Costume = Costume::from("idle"); looks::switch_costume_to(c);`.
- `Key` covers the keys in Scratch's key menu, including the printable
  punctuation variants.
- `Key` covers the keys in Scratch's key menu.

## Categories and extensions

The standard modules are `motion`, `looks`, `sound`, `events`, `control`,
`sensing`, `operators`, `data`, `pen` and `music`. `pen` and `music` correspond
to the two official extensions distributed with Scratch 3. Importing
`use std::pen;` or `use std::music;` is accepted when using those blocks.

The `data` module's variable and list blocks are not part of raven's surface.
Variables, lists, maps and structs are declared with raven declarations and
compiled to VMS storage. The compiler reports a declaration form for `data`
block names that are written directly.

Blocks marked `Extended` in the catalog (for example `control_while`,
`control_for_each`, the counter blocks and `sensing_online`) are not part of
vanilla Scratch 3 and are rejected by raven-asm, raven, raven-opt and raven-re.
The catalog still lists them for tools and diagnostics.

## Hats

Scripts start with `on` and a hat name:

```rav
on flag_clicked { ... }
on key_pressed(Key::Space) { ... }
on broadcast_received("reset") { ... }
on backdrop_switches_to(Backdrop::from("sky")) { ... }
on greater_than(GreaterThan::Timer, 5) { ... }
```

Event hats are written without the `events::` prefix.

## Prelude macros

The prelude supplies control forms and arithmetic macros:

`loop`, `while`, `abs`, `floor`, `ceil`, `sqrt`, `ln`, `log10`, `exp` and
`pow10`. (`for` is a core language form, not a prelude macro.)

These are ordinary names expanded at compile time. `raven expand` shows their
blocks. They are described in [macros](/raven/macros).

The generated reference [blocks.md](/reference/blocks) lists every catalog block,
its vanilla or extended status, inputs, fields and raven spelling. Generated
standard-library and menu tables are also available through `raven explain std`
and `raven explain stdlib`.
