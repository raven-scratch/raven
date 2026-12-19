# Design of raven-asm

raven-asm is designed as a direct text representation of a Scratch 3 project.
This page describes how that representation works and what it includes.

## One statement per block

Every statement names a Scratch block and maps to one block in the generated
project. Argument reporters are written as nested calls in the positions where
the editor shows nested reporter blocks.

```rasm
control_if(operator_gt(data_variable("score"), 10)) {
    looks_say("done");
};
```

This source compiles to a `control_if` block whose condition is an
`operator_gt` block with a `data_variable` reporter and a `10` literal.

Blocks with a Scratch `SUBSTACK` take a brace-delimited body. Blocks with two
substacks, such as `control_if_else`, take an `else { ... }` branch. The mapping
between statement shapes and Scratch block inputs is described in
[blocks](/raven-asm/blocks).

Because each statement is one block, changes in the editor can be reflected as
small changes in source, and errors such as an invalid input shape or argument
count can be reported at the statement that caused them.

## Custom blocks

Scratch stores a custom block definition as a `procedures_definition` block
containing a `procedures_prototype` shadow with a mutation, and stores each call
as a `procedures_call` block with a matching mutation. raven-asm represents the
definition with one `proc` declaration and each call as a statement. The
`proccode` (the custom block's label and parameter signature) is part of the
declaration and is preserved.

## Project structure

- One file per target; the manifest lists the stage file and sprite files.
- Module files contain procedures and project-wide declarations that target files
  load with `use`. Module procedures are copied into each using target because
  Scratch custom blocks belong to a target.
- Declarations for variables, lists, broadcasts, costumes, sounds, target state
  and monitors are written directly in raven-asm.
- Assets are read from the project directory, hashed and packed into the `.sb3`
  archive.

More detail is in [project structure](/raven-asm/project-structure),
[variables](/raven-asm/variables), [procedures](/raven-asm/procedures),
[assets](/raven-asm/assets) and [multiple files](/raven-asm/multi-file).

## Checks

The compiler checks:

- block names against the catalog;
- argument counts, literal types and input shapes;
- dropdown values against the fixed menu values;
- costume, sound, backdrop, sprite and broadcast names against the project;
- variable and list scopes and duplicate names;
- procedure calls, parameter types and receiver types;
- top-level statements as hats, and statements after cap blocks;
- module imports and cycles.

These checks are compile-time checks; the compiler does not rewrite statements
to make invalid Scratch blocks compile.

## Reproducibility

Generated identifiers depend on project structure and source order. Asset
identifiers are content hashes. Building the same project twice produces the same
`.sb3` file bytes.

## Relationship to raven

The [raven](/raven/) language provides expressions, types, macros and higher-level
data structures. It compiles to a complete raven-asm project, which can be
inspected with `raven expand` and compiled by raven-asm independently. The two
languages share the same Scratch 3 data model.
