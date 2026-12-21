//! The language, page by page.
//!
//! These pages are hand-written because the rules live in prose, and are kept
//! next to the constraints they describe: `GRAMMAR` mirrors `parser.rs`,
//! `COSTS` mirrors `lower.rs`, and `TYPES` mirrors `types.rs`.

/// `rules` — everything that rejects code, first, because that is what a
/// generator trips on.
pub const RULES: &str = r#"
## rules
# The restrictions, in the order a generator meets them. Every one is an error.

# # Shape of a file
# A .rav file is either ONE target (`stage { … }` or `sprite "Name" { … }`) or a
# module (no target; items other files import). There is no top-level statement:
# every statement is inside an `on <hat> { … }` script or an `fn` body.
# Sprite names are unique and `Stage` is reserved. Every target needs at least
# one `costume`. Every `use` comes before the first item.
# A module file may contain only `pub` items; the exception is `costume` and
# `sound`, which every target that uses the module installs. Assets install in
# a fixed order: the target's own first, then used modules depth-first with
# dependencies before importers. Duplicate asset names in one target are errors.
# `pub` is allowed only on top-level `let`, `const`, `struct`, `fn` and
# `macro`, and requires an initializer. It is rejected inside blocks and
# function bodies. A top-level `let` needs an initializer; the old `var`
# keyword is rejected with a migration diagnostic.
# Top-level `let` initializers are literals. A generated stage bootstrap writes
# them once after the green flag, and user `on flag_clicked` scripts are
# rewritten to an internal broadcast receiver so they run after initialization.
# A `pub struct` cannot travel through `use`: structs belong to the target that
# declares them.
# There is no shadowing between project-wide names. Duplicate visible names are
# an error, never resolved by import order.

# # Decorators, watch and console do not exist
# There are no decorators. `@name` is rejected with a note explaining that 1.0
# stores every value in the VMS.
# `watch` is rejected. `console::` is rejected. There is no `_console`.
# A program cannot name a Scratch variable or list. The five `data_*` blocks that
# name a Scratch variable or list are refused with a note saying what to write
# instead.

# # Types and ownership
# A declaration may state its type; `let` accepts `name: type = expr` and
# top-level `let` takes its type from the literal initializer when omitted.
# The only conversions are `num(x)` and `str(x)`, and both are free re-tags. There
# is no `bool(x)`: write the comparison you meant.
# `list<T>`, `map<K, V>` and `struct` are owned values. List items and map
# values may be nested lists or maps; a struct field may be a scalar, another
# struct, a list or a map. A list or map cannot hold a struct and map keys are
# scalars. Containers are created by literals, fields, indices, methods or calls,
# may be assigned, compared only through methods, passed to functions, cloned
# and returned. A block-local struct or container binding moves when used as a
# whole value: `let b: T = a;` moves `a`, and later use of `a` in that block is
# an error. Reading a field does not move a struct, indexing does not move its
# container, top-level/shared declarations remain copyable, and `a.clone()`
# deep-copies without moving. An `fn` may take a struct or container by value
# (`p: Point`, `xs: list<num>`), by shared reference (`p: &Point`), or by
# mutable reference (`p: &mut Point`), and may return one. Struct and container
# parameters use per-call VMS frames and handles. `&T`/`&mut T` copy the
# caller's place in, and `&mut T` copies it back after the call. At every call,
# borrows are checked across all arguments: `&`
# borrows may repeat, but `&mut` cannot overlap another borrow or a move of the
# same variable, and a moved or borrowed variable cannot be used as required.
# The check is whole-variable (fields of one variable share its ownership). A
# `&T` parameter cannot write or be passed as `&mut T`; a `&mut T` can write and
# forward. A struct literal initializes a `let` place, or is the return or tail
# expression of a struct-returning `fn`. A block `let` may shadow an outer local
# or parameter.
# A recursive `fn` with a return type or a struct/container parameter is
# refused; a recursive void `fn` without frame parameters is allowed only without a `let`
# (or `for`, which needs a VMS cell) in its body, because every call shares one
# cell per declaration.

# # Statements
# There is no `break`, no `continue`, no conditional expression, no `as` cast,
# no general attributes (only costume/sound metadata attributes) and no string
# `+`: use `if`, `num(x)`, `str(x)` and `f"…"`.
# `return` is allowed only in an `fn`; a value is required unless the `fn` has
# no `-> type`.
# `&&` and `||` are eager: both sides always run. Comparisons do not chain.
# A statement-only method has no value: `l.push`, `l.pop`, `l.insert`, `l.remove`,
# `l.clear`, `l.set`, `l.reverse`, `l.extend`, `m.set`, `m.remove`, `m.clear`.
# `let v = l.pop();` is an error; use `let v = l.last(); l.pop();`.
# `for` is a core form with block-scoped variables. A range's ends are evaluated
# once before the first turn. `for x in items` and `for key, value in map` name a
# declared list or map, not an arbitrary expression. The body may not change
# the list or map the loop is walking, by index, field, mutating method, or a
# call to a function that can write it.
# `match` arms use literal or `const` patterns; `_` must be last.

# # Macros and functions
# Macros are called with `!`: `name!(args)`, `name![args]` or `name! { ... }`.
# A bare `name(...)` call is a function or standard block, never a macro.
# Trailing `expr` parameters may have defaults; overloads are distinguished by
# arity and must not accept overlapping counts.
# A macro call graph is acyclic; expansion stops at 32 levels.
# A macro parameter used in more than one statement of an expansion must be
# given an expression that is safe to evaluate more than once.
# An `fn` has copy parameters (`num`, `str`, `bool`, menu types) plus optional
# struct or list/map parameters passed by value or `&`/`&mut`, an optional result
# type and an optional `warp` modifier (off by default). It is a real Scratch
# custom block; struct/container parameters and results use VMS frames and
# handles. A recursive `fn` with a return type or frame parameters is refused.
# Module imports must be acyclic.

# # Vanilla Scratch only
# TurboWarp-only blocks (`control_while`, `control_for_each`, the counter blocks
# and `sensing_online`) are refused by every layer.
# Standard-library calls are always qualified (`motion::move_steps`). A bare
# standard-library spelling is an error with the qualified form in the note.
# Menu values are typed: fixed menus use variants (`Key::Space`,
# `MathOp::Floor`), project-name menus use `Costume::from("idle")`,
# `Sound::from("beep")`, `Backdrop::from("sky")` or `Sprite::from("Player")` with
# literal names checked against the declarations in scope, or a computed
# reporter where Scratch accepts one. A raw string is not a dropdown value.

# # What is deliberately absent
#   if c { 1 } else { 2 }     no conditional expression; use an if statement
#   break; continue;           Scratch cannot leave a loop without ending the script
#   a as num                   no `as`; write num(a)
#   @name                      no decorators in 1.0
#   watch x;                   no Scratch mirror variables
#   console::log(…)            no console
#   "score: " + score          no string +; write f"score: {score}"
#   bool(x)                    no meaning; write the comparison you meant
#   l.pop() as a value         statement-only methods have no value
"#;

/// `grammar` — the whole EBNF.
pub const GRAMMAR: &str = r#"
## grammar
# EBNF. `#` is not a comment here; `//` starts a line comment and `/* … */` a
# block comment. Whitespace is insignificant. Items are not terminated;
# statements are.

file        = { use } { item }
use         = "use" path [ "::" "{" ident { "," ident } "}" ] ";"
item        = target | let_decl | const_decl | struct_decl | broadcast
            | costume | sound | fn_def | macro_def | script
target      = "stage" block | "sprite" STRING block
let_decl    = [ "pub" ] "let" IDENT [ ":" type ] "=" initializer ";"
const_decl  = [ "pub" ] "const" IDENT ":" type "=" literal ";"
struct_decl = [ "pub" ] "struct" IDENT "{" { IDENT ":" type [ "," ] } "}"
broadcast   = "broadcast" STRING ";"
costume     = { attr } "costume" STRING "=" STRING ";"
sound       = { attr } "sound" STRING "=" STRING ";"
attr        = '#' '[' IDENT [ "(" attr_arg { "," attr_arg } ")" ] "]"
attr_arg    = NUMBER | "-" NUMBER | STRING
initializer = literal | list_literal | map_literal | struct_literal

type        = "num" | "str" | "bool" | "list" "<" type ">"
            | "map" "<" scalar "," type ">" | IDENT
scalar      = "num" | "str" | "bool"

fn_def      = "fn" IDENT "(" [ fn_params ] ")" [ "->" type ] [ "warp" ] block
fn_params   = IDENT ":" [ "&" [ "mut" ] ] type { "," IDENT ":" [ "&" [ "mut" ] ] type }
macro_def   = "macro" IDENT "(" [ macro_params ] ")" "->" macro_result ( "{" expr "}" | block )
macro_params= "$" IDENT ":" macro_kind [ "=" expr ]
macro_kind  = "expr" [ "<" type ">" ] | "ident" | "block"
macro_result= type | "stmts"
script      = "on" hat block
hat         = IDENT [ "(" [ expr { "," expr } ] ")" ]

stmt        = let | assign | op_assign | return | if_stmt | repeat_stmt
            | repeat_until | forever | loop_stmt | while_stmt | for_stmt
            | match_stmt | macro_call [ ";" ] | call ";"
let         = "let" IDENT [ ":" type ] "=" expr ";"
assign      = lvalue "=" expr ";"
lvalue      = IDENT | "$" IDENT | index | field
index       = IDENT "[" expr "]"
field       = IDENT { "." IDENT }
op_assign   = lvalue ( "+=" | "-=" | "*=" | "/=" | "%=" ) expr ";"
return      = "return" [ expr ] ";"
if_stmt     = "if" expr block [ "else" ( if_stmt | block ) ]
repeat_stmt = "repeat" expr block
repeat_until= "repeat_until" expr block
forever     = "forever" block
loop_stmt   = "loop" block
while_stmt  = "while" expr block
for_stmt    = "for" IDENT [ "," IDENT ] "in" ( expr ".." expr | expr "..=" expr | expr ) block
match_stmt  = "match" expr "{" { pattern "=>" ( block | expr "," ) } "}"
call        = path [ "(" [ expr { "," expr } ] ")" ]
macro_call  = IDENT "!" ( "(" [ expr { "," expr } ] ")" | "[" [ expr { "," expr } ] "]"
            | block ) [ block ]

expr        = logic
logic       = compare { ( "&&" | "||" ) compare }
compare     = additive [ ( "==" | "!=" | "<" | ">" | "<=" | ">=" ) additive ]
additive    = term { ( "+" | "-" ) term }
term        = unary { ( "*" | "/" | "%" ) unary }
unary       = ( "!" | "-" ) unary | postfix
postfix     = atom { "[" expr "]" | "." IDENT [ "(" [ expr { "," expr } ] ")" ] }
atom        = NUMBER | STRING | fstring | "true" | "false" | IDENT
            | path | "(" expr ")" | list_literal | map_literal
list_literal= "[" [ expr { "," expr } ] "]"
map_literal = "map" "{" [ expr ":" expr { "," expr ":" expr } ] "}"
"#;

/// `syntax` — the reference form of the syntax guide.
pub const SYNTAX: &str = r#"
## syntax
# # Lexical rules
# Comments are `//` to end of line and `/* … */` (not nested). Identifiers are
# `[A-Za-z_][A-Za-z0-9_]*`. Paths are `a::b`; the segment after `::` may be a
# keyword. Numbers keep their spelling. Strings use normal escapes, including
# `\u{…}`. An f-string is `f"…{expr}…"`; `{{` and `}}` are literal braces.
# Keywords: bool broadcast const costume else false fn for forever if in let
# list loop macro map match num on pub repeat repeat_until return sound
# sprite stage str struct true use warp while. `$name` is a macro parameter,
# not a variable.
# Statements (let, assignment, call, use) end with `;`. Items and block
# statements do not.

# # Files and declarations
# A target file starts with `stage { … }` or `sprite "Name" { … }`. A module file
# has no target. Declarations: top-level `let name[: type] = initializer;` (a
# scalar, list, map or struct literal), `const name: type = literal;`, `struct Name { field: type, … }`,
# `broadcast "name";`, and one asset per declaration:
# `#[center(0, 0)] #[bitmap_resolution(2)] costume "name" = "path";` or
# `#[format("wav")] #[rate(44100)] #[sample_count(32000)] sound "name" = "path";`.
# Attributes are declarative metadata, belong only to `costume` and `sound`, and
# each may appear at most once. `pub` and `use` are described on the modules page.
# Every target needs a costume. Top-level and `const` initializers are literals
# only; computed initial values are assigned in a script. A top-level `let` is
# initialized once by the generated green-flag bootstrap (taking over the flag
# event; user flag hats become an internal broadcast receiver).
# The names `_vms`, `_heap`, `__vm_…` and `__vh_…` are reserved.

# # Definitions
# `fn name(params) [-> type] [warp] { statements }` is a real Scratch custom
# block. Copy parameters are `num`, `str`, `bool` or a menu type; struct and
# list/map parameters are written `p: T`, `p: &T` or `p: &mut T` and travel in a
# per-call VMS frame or handle. A returned value may be a scalar, struct, list
# or map carried through VMS cells or a handle. `warp` runs the custom block
# without screen refreshes and is off by default.
# `macro name(params) -> type|stmts { … }` has expression, identifier and
# statement-block parameters and is expanded at compile time. Trailing `expr`
# parameters may have defaults; overloads by arity are allowed when their
# accepted arities are disjoint.
# `#[...]` attributes are declarative metadata for `costume` and `sound` only.
# There are no procedural attribute macros in 1.0; compile-time code generation
# is spelled with `!` macro calls.

# # Scripts
# A script is `on <hat> block`. Hats are standard-library names with menu types
# for their fields, for example `on flag_clicked`, `on key_pressed(Key::Space)`,
# `on clicked`, `on stage_clicked`, `on clone_start`,
# `on broadcast_received("reset")`, `on backdrop_switches_to("sky")`. There are
# no loose stacks.

# # Statements
# `let name [: type] = expr;` creates a block-scoped cell. Top-level `let` and
# `const` are target/module declarations, never statements; the old `var`
# keyword does not exist. Assignment supports
# `=`, `+=`, `-=`, `*=`, `/=`, `%=`. `return [expr];` is only valid in an `fn`;
# the expression is present exactly when the `fn` declares a result. Loops:
# `repeat n`, `repeat_until cond`, `forever`,
# `loop`, `while cond`, `for x in a..b`, `for x in a..=b`, `for x in listName`
# and `for k, v in mapName`. Range ends are evaluated once; loop variables are
# block-scoped and disappear after the loop. A loop body may not mutate the
# list or map it walks.
# `match` dispatches on literals or `const` patterns; the `_` arm is last. A
# statement-only method call is a statement. There is no `break` or `continue`.

# # Expressions
# Precedence follows Rust: `||`, `&&`, comparisons, `+ -`, `* / %`, unary
# `! -`, then postfix calls and indexing. `==` is Scratch equality (numeric then
# case-insensitive text); `!=`, `<=` and `>=` cost two blocks. `&&` and `||` are
# eager. `-x` is `0 - x`. Comparisons do not chain. `x[i]` and `x.at(i)` read an
# item; `first()` / `last()` are value methods; `text()` is the list's contents.
# List indices are one-based by default. A project manifest may set
# `[project] index_base = 0`; then list indexing, `at`, `insert`, `set`,
# `remove` and `index_of` use zero-based positions (absence is -1), while the
# generated Scratch list blocks remain one-based. A `for` loop's internal cursor
# is always one-based. Statement methods on a list include `reverse` and
# `extend`; on a map, `set` and `remove`. Value methods on a list include
# `contains`; on a map, `get`, `get_or` and `has`. Struct fields are `p.x` cells
# with a constant offset.
# Standard-library calls are qualified: `motion::move_steps(10)`,
# `sensing::answer()`. There is no bare standard-library form in 1.0.
# Menu values have their own types. Fixed menus use variants (`Key::Space`,
# `MathOp::Floor`, `Sprite::MousePointer`); project-name menus use
# `Costume::from("idle")`, `Sound::from("beep")`, `Backdrop::from("sky")` or
# `Sprite::from("Player")`, with literal names checked at compile time or a
# computed reporter where Scratch permits one. Raw strings are not menu values.
# `num(x)` and `str(x)` are the only conversions. A scalar-returning `fn` call
# may appear inside an expression; its call is hoisted before the expression.
# A struct-returning `fn` call is a place and is valid only as the initializer of
# a `let`, a return value, or a tail expression.

# # Comments and formatting
# `raven fmt` rewrites `.rav` files deterministically. Comments are not part of
# the raven-asm layer and do not survive expansion.
"#;

/// `types` — the type system, the ownership model and purity.
pub const TYPES: &str = r#"
## types
# # The types
# Scalars: `num`, `str`, `bool`. Containers: `list<T>` and `map<K, V>` where T
# and V may be scalars or containers, and K is a scalar. `struct Name { field:
# type, … }` is an owned record whose fields may be scalars, other structs,
# lists or maps. A list or map cannot hold a struct. There is no tuple, union,
# enum or generic type parameter. Menu types (for
# example `Key`, `MathOp`, `Costume`, `Sprite`) are first-class values whose
# constructors and uses are checked against the Scratch menu they belong to.

# # Values and places
# `num`, `str`, `bool` and menu values are copyable scalar values.
# `list<T>`, `map<K, V>` and `struct` are owned values. Containers are created by
# literals (`[1, 2]`, `[[1], [2]]`, `map { "a": [1] }`, or `[]` for an empty
# map/list typed by its context), fields, indices, methods or calls; they can be
# assigned, passed by value or by `&`/`&mut`, cloned and returned. `clone()`
# deep-copies containers and struct fields. A block-local struct or container
# binding moves when used as a whole value; field reads, indexing and
# top-level/shared declarations remain copyable. Calls check borrows across all
# arguments with a whole-variable rule: `&` may repeat, but `&mut` cannot overlap
# another borrow or a move of the same variable; `&T` cannot write or be passed
# as `&mut T`. Struct and container parameters/results use per-call VMS frames
# and heap handles; nested handles are ordinary values stored in item cells.
# A heap container has a header of base index, length and capacity, and its
# item cells live in `_heap`; static top-level containers may live in `_vms`.
# There is no tracing collector. Owned block-local containers and structs
# release their heap children at scope exit, on reassignment, and when a stored
# element or field is overwritten or removed. Moves clear the source cells so
# the same handle is released once; top-level and shared values are persistent
# roots. Freed headers and runs are reused by the allocator.

# # Scalars and Scratch coercion
# `num`, `str` and `bool` are distinct static types. `num(x)` and `str(x)` are
# free re-tags with no runtime block: they change the static type and leave the
# Scratch value alone. Scratch itself coerces values when a block runs (a text
# that looks numeric becomes a number, and so on). There is no `bool(x)`; write
# the comparison you meant. `==` uses Scratch equality: numeric when both sides
# are numeric, otherwise case-insensitive text.
# `!`, `if`, `while`, `repeat_until` and boolean parameters require `bool`.
# `&&` and `||` evaluate both operands; they do not short-circuit.
# Numeric literals may be written as numbers; color fields accept a `#rrggbb`
# string or a number. Menu parameters require the exact menu type; a raw
# string is not a dropdown value.

# # Statements and scopes
# A top-level `let` is a target/module declaration: target-wide, or shared across
# targets when `pub`. It requires a literal initializer and is reset once by the
# generated green-flag bootstrap. It is never block-local. `pub` is top-level
# only.
# A `let` inside a block is block-scoped inside a script or procedure; it may
# infer its type from its initializer and may shadow an outer local or parameter
# of the same name. A `let` in a script or `fn` is one VMS cell per declaration,
# reused on each execution. A recursive `fn` that returns a value or takes a
# struct/container parameter is rejected, so its frame is never re-entered while in use.
# A recursive void `fn` without frame parameters is accepted only when it
# allocates no VMS cells (no `let` or `for` counter) in its body, which would
# otherwise be shared by every call.
# References exist only as `fn` parameter modes: there is no `&place` expression
# and no reference binding, field or return type, so a borrow cannot escape.
# Struct parameter/result frames are fixed VMS cells, not a reentrant stack:
# a recursive `fn` with a struct parameter or result is rejected, and two
# scripts calling the same yielding `fn` at the same time share its frame cells.

# # Purity and macros
# Every standard-library block is classified pure, sampled or effectful. A macro
# parameter used in more than one statement of the expansion must be given an
# expression that may be evaluated more than once; `sensing::timer()` is not
# duplicable, a literal is. Uses within one statement are always safe. A
# procedure call is effectful from the macro's point of view unless the
# procedure's body is known; the once rule is checked before lowering.
"#;

/// `memory` — the VMS, cells and the allocation boundary.
pub const MEMORY: &str = r#"
## memory
# # What a program may name
# A raven program cannot name a Scratch variable or list. It may not read or
# write them directly; the five Scratch blocks that take a variable or list name
# are refused with a note saying what to write instead.
# Every value the program stores lives in the VMS: the fixed, finite set of
# stage lists described below.

# # _vms
# The stage declares `_vms`, one list of cells. Each top-level or block `let`,
# container handle, struct field and procedure result or temporary is one cell
# at a constant index chosen by the compiler; `const` occupies no cell. The layout
# is written to `layout.json` by `raven build --debug` and printed in the
# expanded raven-asm. A project that declares no state emits no `_vms`.

# # _heap
# Lists and maps that can grow or are nested/block-local live as heap objects in
# `_heap`, at most one stage list. A heap object's handle is the numeric index
# of its three header cells (base, length, capacity); the item cells live in
# `_heap` and nested containers are stored as child handles in item cells.
# Allocation appends a new run or reuses a freed one; growth copies a run to a
# larger region and updates its header. Owned block-local containers and
# structs release their heap children at scope exit, on reassignment, and when
# a stored element or field is overwritten or removed. `__vh_free` returns a
# header and its item run to free lists kept in two fixed `_vms` cells, and
# allocation/reserve reuse them. Moves clear the source cells first so a value
# is not released twice; top-level and shared values are persistent roots and
# are never dropped by a local scope. Scratch refuses `add to list` past
# 200,000 items; the compiler and runtime never address beyond what Scratch
# allows. `_heap` is declared only if some container in the project is
# heap-backed.

# # What is not declared
# There is no `_stackN`, no `_console`, no per-script arena and no Scratch
# variable for a target. Broadcast messages are not variables; they are names in
# the project's broadcast table. Every target and every clone shares the stage
# lists. This is the fixed, finite boundary of raven state.

# # Locals and procedures
# A `let` outside an `fn` is lowered to a VMS cell reused on each pass of its
# block. A `let` inside an `fn` is one VMS cell for the whole function, and a
# recursive `fn` with frame parameters or a result may not declare one. An `fn`
# has copy parameters and optional struct/container parameters in a per-call
# VMS frame, an optional `warp` flag and a VMS result frame/handle when it
# returns a value: a scalar result is read back into an expression, a struct
# result into the caller's place, and a container result is a handle. Borrowed
# arguments are copied in and `&mut` is copied back; value/`&mut` static
# top-level containers are copied to the heap and back.

# # Types and storage
# A scalar `let` is one fixed cell. A `list` or `map` is a handle (or a static
# top-level run); a `struct` is a fixed run of cells laid out in declaration
# order, with a field at a constant offset, and a container field stores a
# handle. Ownership rules are on the types page. There are
# no decorators, no `watch`, no `_console` and no direct Scratch storage.

# # Reproducibility
# Cell indices, handle bases and helper procedure names are deterministic in
# source order. Two builds of the same source produce identical `_vms` and
# `_heap` layouts and identical project JSON.
"#;

/// `costs` — the contract every construct keeps.
pub const COSTS: &str = r#"
## costs
# # Counting blocks
# The table states what each construct lowers to. A procedure body is emitted
# once per target that calls it and only if it is called.

# # Statements
#   let (script, scalar)    1 write; the same cell is reused each pass
#   let (procedure, scalar) 1 write to the procedure's VMS cell
#   let assignment          1 write to a `_vms` cell
#   x += e                  3 blocks (read x, compute, write)
#   if / else              1 + branches
#   repeat n               1 + body
#   repeat_until cond      1 + condition + body
#   forever / loop         1 + body
#   while cond             2 + condition + body
#   for x in a..b          bounds evaluated once; counter and bound cells
#   for x in listName      one-based internal cursor and loop cell
#   for k, v in mapName    key/value cells, cursor advances by two
#   match                  one branch per arm, subject copied when needed
#   return expr            write fn result + stop this script
#   owned local exit       release heap children, then zero the cells; a moved
#                          binding was already cleared, so it costs no drop

# # Expressions
#   + - * / %  < > <= >= == !=   one or two Scratch reporter blocks
#   && ||                       one block each; both sides always evaluated
#   !                           one not block
#   num(x), str(x)              zero blocks (re-tag only)
#   list[i]                     one item block when i is constant, two otherwise
#   list.at(i)                  same
#   list.first() / last()       one or three blocks
#   list.text()                 one listcontents block
#   map.get(key)                key lookup plus a guarded read
#   map.get_or(key, fallback)   key lookup plus a guarded read, fallback ready
#   p.x                         one VMS item at a constant index

# # Containers
# A heap list/map is addressed by a handle to a three-cell header (base, length,
# capacity) in `_heap`. Access checks the index against length. Growth copies
# the run to a larger run and updates the handle, reusing a freed run when one
# is large enough. Methods such as push, pop, insert, remove, clear, set,
# reverse and extend are statement forms; get, get_or, has, first, last, at and
# text are value forms. Removing or overwriting a stored container value
# releases its handle; owned block-local containers release their children at
# scope exit. An out-of-range read is an empty string, matching Scratch;
# writing past the end extends the list.

# # Definitions
# Top-level `let` and `const` emit data (top-level `let` also receives a
# generated green-flag bootstrap write); `fn` emits a `define` script and a call
# block with `%s`, `%n` or `%b` parameters for copy values, optional `warp`, VMS
# frames for struct parameters, and VMS result cells when it returns a value
# (one cell for a scalar, a frame of cells for a struct); `macro` emits nothing
# at run time because it expands at its call site.
"#;

/// `macros` — the one expansion mechanism.
pub const MACROS: &str = r#"
## macros
# # One mechanism
# raven has four forms of abstraction:
#   macro   a compile-time expression or statement substitution with expression,
#           identifier and block parameters, called with `!`;
#   fn      a run-time function lowered to a real Scratch custom block with copy
#           parameters, struct parameters in VMS frames, optional warp and an
#           optional scalar or struct result;
#   const   a named literal;
#   let     stored state (top-level or block-scoped).
# `macro` disappears at compile time and `raven expand` shows its result. `fn`
# becomes a Scratch custom block and call at run time; a returning `fn` also
# uses VMS result cells.

# # The five keyword forms
# f-strings, `match`, compound assignment, `return` and `for` are keywords with
# written lowerings, not macros. Every other convenience is either a prelude
# macro (`while`, `loop`, `abs`, `floor`, …) or a standard-library call.

# # Calling a macro
# A macro is called explicitly: `name!(args)` for an expression or statement,
# `name![args]` for the same argument list in brackets, or `name! { ... }` for a
# statement macro whose only argument is a block. A statement macro can also
# write a trailing block after its parenthesized arguments: `name!(a, b) { ... }`.
# An expression macro never has a block argument. A bare `name(...)` call is a
# function or standard-library call; old macro calls are diagnosed with the
# missing `!`.
# Overloads share a name when their accepted argument counts do not overlap;
# trailing `expr` parameters can have defaults, which fill omitted arguments at
# the call site. Arity selects the overload, not argument type.

# # Parameters
# A macro parameter is written `$name`: `expr` (optionally with a type),
# `ident` or `block`. An `ident` parameter is replaced by the caller's identifier
# (so `for x in items` can read the list's name and length). A `block` parameter
# is a sequence of statements spliced at each use. An `expr` parameter is
# substituted at each use; a trailing `expr` parameter may write `= default`.
# Hygiene: names a macro introduces are renamed to fresh cells for each
# expansion; names that arrive as arguments resolve where the argument was
# written. This keeps a macro from capturing a caller variable and from being
# captured by one.

# # The once rule
# A parameter used in more than one statement of an expansion must be given an
# expression that is safe to evaluate more than once. `twice!(sensing::timer())`
# is refused; `twice!(2)` is fine. Uses inside a single statement are always
# safe. `let v = expr;` samples the value once.

# # Totality and nesting
# Expansion follows a call graph that must be acyclic; a macro cannot call
# itself. Expansion stops at 32 levels, which is also an error. Macros may nest:
# a `for` inside a `for` is ordinary because each inner call is one step of the
# outer expansion. A `macro` result is either an expression (`-> type`) or
# statements (`-> stmts`). An `fn` has a block body and may branch, loop and
# return; use a `macro` for compile-time abstraction. A void `fn` is the
# hand-written Scratch custom block with no result.

# # Functions
# `fn name(params) [-> type] [warp] block` emits a real Scratch custom block.
# Copy parameters are Scratch inputs; struct parameters use a per-call VMS
# frame and must be written `p: T` (by value), `p: &T` (shared borrow) or
# `p: &mut T` (mutable borrow). `warp` adds Scratch's run-without-screen-refresh
# flag and defaults to off. A returning `fn` also uses VMS result cells: a
# scalar `return` writes the cell and stops the script; a struct `return` copies
# the place into the caller's result frame. The call is a real custom-block
# call; an expression call is hoisted before the expression. Recursive functions
# with a result or struct parameter are refused. A function is emitted once per
# target that calls it and only when called.
"#;

/// `modules` — files, `use`, visibility and what an import costs.
pub const MODULES: &str = r#"
## modules
# # Files
# The source root is `src/`. A module path is its file path below `src/` with
# `::` between directories and no extension. A file containing `stage` or
# `sprite` is a target file; a file with only items is a module. A target file
# can only be a target, and a module file can declare no target.
# Standard-library modules (`motion`, `looks`, `sound`, `events`, `control`,
# `sensing`, `operators`, `pen`, `music`) are intrinsic and need no `use`; they
# are called with a qualified path such as `motion::move_steps(10)` or
# `data::add_to`.

# # `use`
# `use path;` imports the module's public items into the file's namespace.
# `use path::{a, b};` documents and checks the names the file intends to use;
# it is still a check at the use site, not a rename or qualification. Imported
# names are referenced bare (`area(2)`). Duplicate visible names and a name that
# shadows a project-wide declaration are diagnosed. A target's own declarations
# are in the same namespace as its imports. Imports must be acyclic. A module is
# compiled once for each target that uses it; `pub fn` calls are copied per
# target as Scratch custom blocks naturally are.

# # Visibility
# `pub` may appear on `let`, `const`, `struct`, `fn` and `macro`, only
# at top level, and requires an initializer.
# `pub` controls visibility only; it never changes storage. Every module item
# must be `pub`; a non-pub item in a module is an error. A module's `costume`
# declarations are the one exception to the targetless rule: every target that
# uses the module wears them (in addition to its own costumes). A sound cannot
# be declared in a module because a module has no target to own it.
# A `pub struct` cannot cross a `use`: a struct type belongs to the target that
# declares it. (This is checked and diagnosed, never silently reinterpreted.)
# A `pub let` or `pub const` is shared across the project; a private top-level
# `let` in a module is not allowed.

# # Standard-library calls
# A standard-library call must be written with its module: `motion::move_steps`,
# `sensing::answer`, `control::wait`. A bare spelling is a diagnostic with the
# qualified name in the note. Extensions are modules too: `pen::pen_down`,
# `music::play_note(60, 0.5)`. TurboWarp-only blocks have no module call: they
# are refused. Dropdowns use their menu type: fixed menus take variants
# (`Key::Space`, `Sprite::MousePointer`), project-name menus take
# `Costume::from("idle")`, `Sound::from("beep")`, `Backdrop::from("sky")` or
# `Sprite::from("Player")`, and a computed name is allowed only where Scratch
# accepts a reporter. Broadcast names remain string literals validated against
# declared broadcasts.

# # Names and fidelity
# A name that Scratch permits but that is not a raven-asm identifier is encoded
# deterministically by raven-re (prefix `re_` followed by UTF-8 bytes in hex)
# and printed with a comment recording the original. raven-asm itself never
# invents a name.
"#;

/// `errors` — the diagnostic format and the classes of error.
pub const ERRORS: &str = r#"
## errors
# Diagnostics have a severity, a source span, a message and optional notes.
# The first line is `error: <message>` with `--> path:line:col`; notes follow
# indented with `note:`. One file is one failure unless a stage reports several
# independent errors.
# The classes a program can expect:
#   parse/lex        malformed token, missing delimiter, unknown keyword;
#   unknown name     the closest declaration is suggested;
#   type mismatch    expected type, found type, and the expression span;
#   ownership        assigning/passing/returning/ comparing an owned place;
#   shape            wrong literal shape, colour not #rrggbb, menu variant not
#                    a member of its type, string where a declared name is
#                    required (the note lists the names in scope);
#   macro            once-rule violation, recursion/cycle, expansion depth;
#   module           non-pub item in a module, private module item, duplicate
#                    visible name, import cycle, struct crossing a use;
#   rejected         decorators/watch/console, raw Scratch variables/lists,
#                    bare standard-library calls, TurboWarp-only blocks;
#   diagnostics from raven-asm are mapped back to .rav line numbers through
#                    markers in the generated file.
# `raven check` exits non-zero on any error and writes nothing. `raven expand`
# prints the raven-asm tree to stdout. `raven build --debug` writes the `.rasm`
# files, `project.json` and `layout.json` beside the `.sb3`.
"#;
