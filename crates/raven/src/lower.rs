//! Elaboration: names, types, macros and the descent to raven-asm.
//!
//! This is the whole front end, in one traversal, and it is one traversal on
//! purpose. Macro expansion and type checking cannot be separated: a macro
//! argument's type decides whether an expansion is legal, and a macro body's
//! names resolve at the call site, so there is no point at which "the program
//! before expansion" is a checkable thing. What *is* kept separate is the
//! artifact — [`crate::rasm`] — which `raven expand` prints and which the build
//! hands straight back to `raven-asm`.
//!
//! The rules this implements, in the order they matter:
//!
//! * a name resolves against the target's own items, then the public items of
//!   every module it uses, then the intrinsic modules, then the prelude;
//! * a macro parameter of kind `expr` is substituted, so a parameter used more
//!   than once across statements must have a pure argument
//!   ([`crate::purity`]);
//! * a name a macro introduces is renamed per expansion, so two expansions of
//!   the same macro cannot collide;
//! * macro expansion is acyclic, and a cycle is reported with the whole chain.
//!
//! # The virtual memory system
//!
//! Every raven local — a `let`, a `for` counter, a function's return value —
//! lives in one list for the whole project, `_vms`, addressed by a compile-time
//! constant 1-based cell index. There is **one** arena: the stage declares it,
//! every target reads the same cells, and no sprite owns a private arena. A cell
//! belongs to its **declaration site**, not to a
//! call: it is allocated once, the same way for every run, and every execution
//! of the code that reads it sees the same cell. That is what makes the emitted
//! project a fixed tree of blocks, and it is why a recursive `fn` is refused:
//! every level of the recursion would share the one cell, and the program would
//! quietly read another level's value. [`Unit`] builds the function call graph
//! and refuses recursion.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use raven_asm::ast as rasm;
use raven_scratch::catalog::{self, BlockSpec, Shape, Wire};
use raven_scratch::diag::{Diag, Error, Pos, Result, Source};

use crate::ast::{self, Block, Expr, Ident, Item, LoopKind, MacroArg, MacroBody, Stmt};
use crate::diag::Span;
use crate::menu;
use crate::module::{Program, TargetPlan, Unit as FileUnit};
use crate::purity::{self, Purity};
use crate::rasm::{
    block as mk_block, block_else as mk_block_else, boolean as mk_bool, call as mk_call,
    num as mk_num, stmt as mk_stmt, str_ as mk_str,
};
use crate::stdlib::{self, Binding, Value};
use crate::ty::{self, Scalar, Ty};

/// The prelude, written in raven. It is a normal module: every item in it is an
/// ordinary macro that a program may read, and shadow.
const PRELUDE: &str = include_str!("prelude.rav");

/// The name of the one list the whole project's fixed cells live in.
///
/// There is exactly one VMS, and the stage declares it: every top-level and
/// block `let`, every function frame, and every list or map that is only ever
/// read or written in place are cells or runs of this one list, so an index
/// means the same thing in every target.
const VMS: &str = "_vms";

/// The one list the whole project's *growing* runs live in.
///
/// Scratch refuses to add to a list that already holds 200,000 items, so the
/// fixed arena may not also be the heap: a program with a large table declared
/// in `_vms` could never grow a list again. The heap therefore holds only the
/// runs that grow, and stays small.
const HEAP: &str = "_heap";

/// Cells one `list` or `map` handle occupies, in order: the 1-based cell the
/// items start at, how many items there are, and how many cells are allocated.
///
/// A complex value is not a cell; it is a **run** of the arena, and the run is
/// the program's own to grow. Reading the handle's cells is how a method finds
/// the run, and it is why the arena can hold a list whose length only the run
/// knows.
const HANDLE: usize = 3;
/// The cell the run starts at — or `0` when nothing is allocated yet.
const H_BASE: usize = 0;
/// How many items the run holds. A map counts two cells per entry.
const H_LEN: usize = 1;
/// How many cells the run has. Growing doubles it.
const H_CAP: usize = 2;

/// How many cells one struct may occupy.
///
/// A struct is a run of cells in one arena list, and the arena is declared with
/// one item per cell. A bound is what keeps a typo from declaring a struct that
/// makes a project's `project.json` enormous.
const MAX_STRUCT_SIZE: usize = 64;

/// How deep macro expansion may nest before it is refused.
const MAX_EXPANSION_DEPTH: usize = 32;

/// What a compiled project is: one raven-asm file per target.
#[derive(Debug)]
pub struct Output {
    pub files: Vec<rasm::File>,
    pub warnings: Vec<Diag>,
    /// Where each complex value's run ended up, for `--debug` and for the
    /// example checkers that have to read a name the project does not carry.
    pub layouts: Vec<Layout>,
}

/// Where one name lives in a built project.
#[derive(Clone, Debug)]
pub struct Layout {
    /// The target the name belongs to.
    pub target: String,
    /// The raven name.
    pub name: String,
    /// The Scratch list its cells are in, or its own name when it is a real
    /// Scratch variable or list.
    pub list: String,
    /// The 1-based cell of its handle, its own cell for a scalar, or `0` for
    /// anything that is Scratch's own: a `watch`ed list or a Scratch-storage
    /// declaration.
    pub handle: usize,
    /// Whether the run is the growable one.
    pub dynamic: bool,
    /// A scalar cell rather than a list.
    pub scalar: bool,
}

/// The project's one virtual memory system, shared by every target.
///
/// Cell indices are handed out once for the whole project, so the same index
/// means the same cell in every target's emitted blocks. [`compile`] finishes
/// every target before the stage declares the arena, because only then is the
/// size of `_vms` known.
#[derive(Debug, Default)]
struct Memory {
    /// How many cells the fixed arena, [`VMS`], holds.
    fixed: usize,
    /// The starting value of each fixed cell, by cell index - 1.
    fixed_init: Vec<Option<rasm::Literal>>,
    /// How many cells the heap, [`HEAP`], holds.
    heap: usize,
    /// The starting value of each heap cell, by cell index - 1.
    heap_init: Vec<Option<rasm::Literal>>,
    /// Two fixed cells holding the heap allocator's free-list heads:
    /// `[header list, chunk list]`. Allocated on first use so a program
    /// with no memory-manager helper does not pay for them.
    alloc_meta: Option<[usize; 2]>,
}

impl Memory {
    /// The two cells that hold the heap allocator's free-list heads.
    fn allocator_meta(&mut self) -> [usize; 2] {
        if let Some(meta) = self.alloc_meta {
            return meta;
        }
        let first = self.alloc_fixed_cells(2);
        let meta = [first, first + 1];
        let zero = rasm::Literal::Number("0".to_string());
        self.set_fixed_init(meta[0], zero.clone());
        self.set_fixed_init(meta[1], zero);
        self.alloc_meta = Some(meta);
        meta
    }

    /// Hand out the next fixed cell. Cells are 1-based, as Scratch lists are.
    fn alloc_fixed(&mut self) -> usize {
        self.fixed += 1;
        self.fixed
    }

    /// Hand out `n` fixed cells and return the first one, 1-based.
    fn alloc_fixed_cells(&mut self, n: usize) -> usize {
        let base = self.fixed + 1;
        self.fixed += n;
        base
    }

    /// Lay a run out in the fixed arena and return its handle.
    fn alloc_complex(&mut self, items: &[rasm::Literal]) -> usize {
        lay_out_complex(&mut self.fixed, &mut self.fixed_init, items)
    }

    /// Lay a run out in the heap and return its handle.
    fn alloc_heap_complex(&mut self, items: &[rasm::Literal]) -> usize {
        lay_out_complex(&mut self.heap, &mut self.heap_init, items)
    }

    /// Hand out `n` cells of the heap.
    fn alloc_heap(&mut self, n: usize) -> usize {
        let base = self.heap + 1;
        self.heap += n;
        base
    }

    /// Record the value a fixed cell starts with.
    fn set_fixed_init(&mut self, cell: usize, value: rasm::Literal) {
        while self.fixed_init.len() < cell {
            self.fixed_init.push(None);
        }
        self.fixed_init[cell - 1] = Some(value);
    }
}

/// Compile every target.
pub fn compile(program: &Program) -> Result<Output> {
    let prelude = Prelude::load()?;
    let mutations = mutated_lists(program);
    let written = written_lists(program);
    let mut memory = Memory::default();
    let globals = Globals::collect(program, &mutations, &mut memory)?;
    let mut boot_writes = Vec::new();
    for var in &globals.vars {
        if var.is_list {
            if let Some((_, resets)) = globals
                .nested_resets
                .iter()
                .find(|(name, _)| name == &var.name)
            {
                boot_writes.extend(resets.iter().cloned());
            } else {
                boot_writes.extend(list_reset_stmts(
                    var.cell,
                    var.dynamic,
                    &var.items,
                    written.contains(&var.name),
                ));
            }
        } else {
            boot_writes.push(cell_write(var.cell, literal_to_expr(&var.init)));
        }
    }
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut layouts = Vec::new();
    let mut stage_file = None;
    for (index, plan) in program.targets.iter().enumerate() {
        let mut unit = Unit::new(
            program,
            plan,
            &globals,
            &mut memory,
            &prelude,
            mutations.clone(),
            written.clone(),
        )?;
        let file = unit.run()?;
        if plan.kind == ast::TargetKind::Stage {
            stage_file = Some(index);
        }
        warnings.extend(unit.warnings.iter().cloned());
        layouts.extend(unit.layouts());
        boot_writes.extend(unit.bootstrap.iter().cloned());
        files.push(file);
    }
    // Every target allocates from the one arena, so the arena is declared once
    // the last of them has been compiled, on the stage that owns project state.
    if let Some(index) = stage_file {
        emit_globals(&globals, &memory, &mut files[index]);
        if let Some(boot) = &globals.boot_broadcast {
            let mut body = boot_writes;
            body.push(mk_stmt("event_broadcast", vec![mk_str(boot.clone())]));
            if let Some(target) = &mut files[index].target {
                target.items.push(rasm::Item::Stmt(mk_block(
                    "event_whenflagclicked",
                    Vec::new(),
                    body,
                )));
            }
        }
    }
    Ok(Output {
        files,
        warnings,
        layouts,
    })
}

/// Which lists a program pushes to or inserts into.
///
/// A list whose run never grows is a *table*: its items can sit in the fixed
/// arena, where a literal initializer costs nothing at run time and may be as
/// long as `project.json` allows. A run that grows cannot live there: Scratch
/// refuses to add to a list of 200,000 items, so one large table would stop
/// every list in the program from growing. Growing is what `push`, `insert` and
/// a map's `set` do — an index write only replaces an item that is already
/// there, or grows a small arena — so those three are the whole question.
///
/// The answer is read from the source, and it is exact: a mutating method is a
/// *statement*, and the parser builds one only with a single declared name as
/// its receiver, so a macro cannot push to a list it was handed. The block
/// parameters it can take are scanned where they are written.
fn mutated_lists(program: &Program) -> HashSet<String> {
    let mut names = HashSet::new();
    for plan in &program.targets {
        scan_items(&items_of(&plan.main), &mut names);
    }
    for unit in program.modules() {
        scan_items(&items_of(unit), &mut names);
    }
    names
}

fn scan_items(items: &[Item], names: &mut HashSet<String>) {
    for item in items {
        match item {
            Item::Script(script) => scan_stmts(&script.body, names),
            Item::Fn(decl) => scan_stmts(&decl.body, names),
            Item::Macro(decl) => {
                if let MacroBody::Stmts(stmts) = &decl.body {
                    scan_stmts(stmts, names);
                }
            }
            Item::Target(target) => scan_items(&target.items, names),
            _ => {}
        }
    }
}

fn scan_stmts(stmts: &[Stmt], names: &mut HashSet<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Method(call) => {
                if matches!(
                    call.name.name.as_str(),
                    "push" | "insert" | "set" | "extend"
                ) {
                    if let Expr::Name(path) = &call.receiver {
                        if path.is_single() {
                            names.insert(path.last().name.clone());
                        }
                    }
                }
            }
            Stmt::If(stmt) => {
                scan_stmts(&stmt.then_branch, names);
                if let Some(otherwise) = &stmt.else_branch {
                    scan_stmts(otherwise, names);
                }
            }
            Stmt::Loop(stmt) => scan_stmts(&stmt.body, names),
            Stmt::For(stmt) => scan_stmts(&stmt.body, names),
            Stmt::Match(stmt) => {
                for arm in &stmt.arms {
                    scan_stmts(&arm.body, names);
                }
            }
            Stmt::Call(call) => {
                if let Some(body) = &call.body {
                    scan_stmts(body, names);
                }
            }
            Stmt::Macro(call) => {
                for arg in &call.args {
                    if let MacroArg::Block(block) = arg {
                        scan_stmts(block, names);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Lists and maps a program writes to at run time.
///
/// Growth decides which arena a list lives in. A top-level `let` also has to
/// be put back to its initial contents on the green flag, and a read-only
/// literal table never changes, so only declarations in this set get their
/// items rewritten by the bootstrap script. This is a superset of the writes
/// and includes every mutating method and index assignment.
fn written_lists(program: &Program) -> HashSet<String> {
    let mut names = HashSet::new();
    for plan in &program.targets {
        scan_written(&items_of(&plan.main), &mut names);
    }
    for unit in program.modules() {
        scan_written(&items_of(unit), &mut names);
    }
    names
}

fn scan_written(items: &[Item], names: &mut HashSet<String>) {
    for item in items {
        match item {
            Item::Script(script) => scan_written_stmts(&script.body, names),
            Item::Fn(decl) => scan_written_stmts(&decl.body, names),
            Item::Macro(decl) => {
                if let MacroBody::Stmts(stmts) = &decl.body {
                    scan_written_stmts(stmts, names);
                }
            }
            Item::Target(target) => scan_written(&target.items, names),
            _ => {}
        }
    }
}

fn scan_written_stmts(stmts: &[Stmt], names: &mut HashSet<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Assign(assign) => {
                if matches!(assign.target.path.first(), Some(ast::Accessor::Index(_))) {
                    names.insert(assign.target.name.name.clone());
                }
            }
            Stmt::CompoundAssign(assign) => {
                if matches!(assign.target.path.first(), Some(ast::Accessor::Index(_))) {
                    names.insert(assign.target.name.name.clone());
                }
            }
            Stmt::Method(call) => {
                if matches!(
                    call.name.name.as_str(),
                    "push" | "insert" | "remove" | "clear" | "pop" | "set" | "reverse" | "extend"
                ) {
                    if let Expr::Name(path) = &call.receiver {
                        if path.is_single() {
                            names.insert(path.last().name.clone());
                        }
                    }
                }
            }
            Stmt::If(stmt) => {
                scan_written_stmts(&stmt.then_branch, names);
                if let Some(otherwise) = &stmt.else_branch {
                    scan_written_stmts(otherwise, names);
                }
            }
            Stmt::Loop(stmt) => scan_written_stmts(&stmt.body, names),
            Stmt::For(stmt) => scan_written_stmts(&stmt.body, names),
            Stmt::Match(stmt) => {
                for arm in &stmt.arms {
                    scan_written_stmts(&arm.body, names);
                }
            }
            Stmt::Call(call) => {
                if let Some(body) = &call.body {
                    scan_written_stmts(body, names);
                }
            }
            Stmt::Macro(call) => {
                for arg in &call.args {
                    if let MacroArg::Block(block) = arg {
                        scan_written_stmts(block, names);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The places each function and macro can write, directly or through the calls
/// it makes.
///
/// This is the conservative side of the loop borrow check: a `for` body may call
/// a function that only reads the container it walks, but not one that can
/// change it. The scan works on source statements, so a write hidden in a local
/// shadow or a same-named item in another module can only make the rule
/// stricter, never weaker.
fn compute_fn_effects(
    plan: &TargetPlan,
    macros: &HashMap<String, Vec<Rc<MacroDef>>>,
) -> HashMap<String, HashSet<String>> {
    #[derive(Default)]
    struct Effects {
        writes: HashSet<String>,
        calls: Vec<String>,
    }
    fn scan_items(items: &[Item], nodes: &mut HashMap<String, Effects>) {
        for item in items {
            match item {
                Item::Fn(decl) => {
                    let node = nodes.entry(decl.name.name.clone()).or_default();
                    scan_written_stmts(&decl.body, &mut node.writes);
                    collect_calls_block(&decl.body, &mut node.calls);
                    if let Some(tail) = &decl.tail {
                        collect_calls_expr(tail, &mut node.calls);
                    }
                }
                Item::Target(target) => scan_items(&target.items, nodes),
                _ => {}
            }
        }
    }

    let mut nodes: HashMap<String, Effects> = HashMap::new();
    scan_items(&items_of(&plan.main), &mut nodes);
    for module in &plan.modules {
        scan_items(&items_of(module), &mut nodes);
    }
    for (name, defs) in macros {
        let node = nodes.entry(name.clone()).or_default();
        for def in defs {
            match &def.body {
                MacroBody::Stmts(stmts) => {
                    scan_written_stmts(stmts, &mut node.writes);
                    collect_calls_block(stmts, &mut node.calls);
                }
                MacroBody::Expr(expr) => collect_calls_expr(expr, &mut node.calls),
            }
        }
    }

    let mut writes: HashMap<String, HashSet<String>> = nodes
        .iter()
        .map(|(name, node)| (name.clone(), node.writes.clone()))
        .collect();
    loop {
        let snapshot = writes.clone();
        let mut changed = false;
        for (name, node) in &nodes {
            let entry = writes.entry(name.clone()).or_default();
            for call in &node.calls {
                let Some(callee) = snapshot.get(call) else {
                    continue;
                };
                for written in callee {
                    if entry.insert(written.clone()) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    writes
}

/// Whether any target or module declares a top-level `let`.
fn has_top_lets(program: &Program) -> bool {
    let has = |unit: &FileUnit| {
        items_of(unit)
            .iter()
            .any(|item| matches!(item, Item::Var(_)))
    };
    program.targets.iter().any(|plan| has(&plan.main)) || program.modules().any(|unit| has(unit))
}

// ---------------------------------------------------------------------------
// Project-wide declarations
// ---------------------------------------------------------------------------

/// A variable or list, and where it lives.
///
/// Where a declaration's storage is.
///
/// This is the axis a decorator picks, and it is separate from whether the name
/// is `pub`: `pub` decides who may *name* the declaration, never where its value
/// lives. A VMS declaration is always a cell of the project's one arena, whoever
/// can see the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Storage {
    /// A cell or run of the project's one virtual memory system.
    Vms,
}

impl Storage {
    /// Whether the storage is Scratch's own rather than a VMS cell.
    fn is_scratch(self) -> bool {
        false
    }
}

/// A scalar is not a Scratch variable: it is a **cell** in the virtual memory
/// system, addressed by the constant index in [`VarInfo::cell`] — unless a
/// decorator asked for a real Scratch variable, which [`VarInfo::addr`] gives
/// back as [`Addr::Scratch`]. A list is a run of an arena or, when a decorator
/// or a `watch` asked, a Scratch list of its own.
#[derive(Clone, Debug)]
struct VarInfo {
    name: String,
    ty: Ty,
    /// The starting value of a scalar, already in raven-asm form.
    init: rasm::Literal,
    /// The starting items of a list, one per item: Scratch keeps a list's value
    /// as an array, not as one string.
    items: Vec<rasm::Literal>,
    /// A list, as opposed to a scalar variable.
    is_list: bool,
    /// Where the declaration lives. A Scratch scalar is reached as
    /// `data_variable`, a Scratch list by name.
    storage: Storage,
    /// `true` when the list's run may grow. A run that grows lives in the heap,
    /// which is a list of its own so a large fixed table cannot stop it.
    dynamic: bool,
    /// The cell a scalar lives in, or the first cell of a list's handle, 1-based.
    cell: usize,
}

impl VarInfo {
    /// Where this declaration's storage is: a cell of the one VMS arena, or the
    /// Scratch variable a decorator asked for.
    fn addr(&self) -> Addr {
        match self.storage {
            Storage::Vms => Addr::cell(self.cell, Arena::Vms),
        }
    }
}

/// Everything that belongs to the project rather than to one target.
#[derive(Debug, Default)]
pub struct Globals {
    vars: Vec<VarInfo>,
    broadcasts: Vec<String>,
    /// Reset statements for nested containers whose initial trees are laid out
    /// statically in the heap.
    nested_resets: Vec<(String, Vec<rasm::Stmt>)>,
    /// The hidden broadcast that starts user green-flag scripts after the
    /// top-level `let` bootstrap has run, when the program has one.
    boot_broadcast: Option<String>,
    stage_costumes: Vec<String>,
    stage_sounds: Vec<String>,
    sprite_names: Vec<String>,
}

impl Globals {
    fn collect(program: &Program, mutates: &HashSet<String>, memory: &mut Memory) -> Result<Self> {
        let mut globals = Globals::default();
        // The names that belong to the whole project: every `pub` declaration,
        // and every Scratch-global declaration whether or not it is `pub`,
        // because a real Scratch variable is one variable however few files can
        // name it. Two of them may not share a name.
        let mut seen: HashMap<String, PathBuf> = HashMap::new();

        let mut visit = |unit: &FileUnit, globals: &mut Globals| -> Result<()> {
            let is_stage = unit
                .file
                .target()
                .is_some_and(|t| t.kind == ast::TargetKind::Stage);
            let is_module = unit.file.target().is_none();
            for item in items_of(unit) {
                if is_module
                    && !item.is_public()
                    && !matches!(item, Item::Costume(_) | Item::Sound(_))
                {
                    let (name, pos) = item
                        .name()
                        .map(|name| (name.name.clone(), name.span.pos))
                        .unwrap_or_else(|| ("?".to_string(), Pos::new(1, 1)));
                    return Err(Error::new(unit.source.error(
                        pos,
                        format!("`{name}` is declared in a module without `pub`"),
                    ))
                    .note("a module has no target, so every item it declares must be `pub`")
                    .note(
                        "write `pub` for an item other files may import, or move it into a target",
                    ));
                }
                match &item {
                    Item::Var(var) => {
                        if is_module && !var.public {
                            return Err(Error::new(
                                unit.source
                                    .error(
                                        var.name.span.pos,
                                        format!(
                                            "`{}` is declared in a module without `pub`",
                                            var.name.name
                                        ),
                                    )
                                    .span(var.name.span.len.max(1))
                                    .note("a module has no target, so a name it declares is either `pub` — visible to every file that `use`s it — or nowhere")
                                    .note("write `pub let` for shared state, or move the declaration into the target that needs it"),
                            ));
                        }
                        if let Some(error) = reserved(&var.name.name, var.name.span, &unit.source) {
                            return Err(error);
                        }
                        let storage = storage_of(var, &unit.source, is_stage, is_module)?;
                        // A file-private VMS declaration belongs to its target:
                        // `Unit` registers it and allocates its cell, while the
                        // name stays out of the project-wide table.
                        if !var.public {
                            continue;
                        }
                        if let Some(first) = seen.get(&var.name.name) {
                            return Err(Error::new(unit.source.error(
                                var.name.span.pos,
                                format!(
                                    "`{}` is declared project-wide more than once",
                                    var.name.name
                                ),
                            ))
                            .note(format!("the first declaration is in {}", short(first)))
                            .note("a project-wide declaration lives on the stage, so there can only be one"));
                        }
                        seen.insert(var.name.name.clone(), unit.path.clone());
                        if !var.public {
                            continue;
                        }
                        if let Some(ty) = var.ty {
                            if nested_container_ty(ty) {
                                let (handle, resets) =
                                    nested_container_decl(var, ty, &unit.source, memory)?;
                                let info = VarInfo {
                                    name: var.name.name.clone(),
                                    ty,
                                    init: rasm::Literal::Str(String::new()),
                                    items: Vec::new(),
                                    is_list: true,
                                    storage,
                                    dynamic: true,
                                    cell: handle,
                                };
                                globals.nested_resets.push((info.name.clone(), resets));
                                globals.vars.push(info);
                                continue;
                            }
                        }
                        let mut info = var_info(var, storage, &unit.source)?;
                        if info.ty.is_place() {
                            return Err(Error::new(
                                unit.source
                                    .error(
                                        var.name.span.pos,
                                        format!(
                                            "`{}` is a struct, which belongs to one target",
                                            var.name.name
                                        ),
                                    )
                                    .span(var.name.span.len.max(1))
                                    .note("a struct is a frame of cells in one target, so it cannot be shared by `pub`")
                                    .note("declare it inside the `sprite` or `stage` block, without `pub`"),
                            ));
                        }
                        if info.is_list {
                            if mutates.contains(&var.name.name) {
                                // A run that may grow lives in the heap.
                                info.dynamic = true;
                                info.cell = memory.alloc_heap_complex(&info.items);
                            } else {
                                info.cell = memory.alloc_complex(&info.items);
                            }
                        } else {
                            // A project-wide scalar is a cell of the one arena;
                            // the index means the same thing in every target.
                            info.cell = memory.alloc_fixed();
                            memory.set_fixed_init(info.cell, info.init.clone());
                        }
                        globals.vars.push(info);
                    }
                    Item::Watch(watch) => {
                        return Err(Error::new(
                            unit.source
                                .error(watch.span.pos, "`watch` is not part of raven 1.0")
                                .span(watch.span.len.max(1))
                                .note("raven programs own no Scratch variables; all state lives in the VMS"),
                        ));
                    }
                    Item::Broadcast(broadcast) => {
                        if !globals.broadcasts.contains(&broadcast.name) {
                            globals.broadcasts.push(broadcast.name.clone());
                        }
                    }
                    Item::Costume(costume) if is_stage => {
                        globals.stage_costumes.push(costume.name.clone());
                    }
                    Item::Sound(sound) if is_stage => {
                        globals.stage_sounds.push(sound.name.clone());
                    }
                    _ => {}
                }
            }
            Ok(())
        };

        for plan in &program.targets {
            visit(&plan.main, &mut globals)?;
            // A module's costumes are worn by the target that uses it, and on
            // the stage that makes them backdrops the bodies may name.
            if plan.kind == ast::TargetKind::Stage {
                for module in &plan.modules {
                    for item in items_of(module) {
                        match item {
                            Item::Costume(costume)
                                if !globals.stage_costumes.contains(&costume.name) =>
                            {
                                globals.stage_costumes.push(costume.name.clone());
                            }
                            Item::Sound(sound) if !globals.stage_sounds.contains(&sound.name) => {
                                globals.stage_sounds.push(sound.name.clone());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        for unit in program.modules() {
            visit(unit, &mut globals)?;
        }
        for plan in &program.targets {
            if plan.kind == ast::TargetKind::Sprite {
                globals.sprite_names.push(plan.name.clone());
            }
        }
        if has_top_lets(program) {
            let mut name = "__raven_boot".to_string();
            while globals.broadcasts.iter().any(|b| b == &name) {
                name.push('_');
            }
            globals.boot_broadcast = Some(name);
        }
        Ok(globals)
    }

    fn var(&self, name: &str) -> Option<&VarInfo> {
        self.vars.iter().find(|v| v.name == name)
    }

    /// Where a project-wide scalar lives: a cell of the one arena, or the real
    /// Scratch variable a decorator asked for.
    fn scalar_addr(&self, name: &str) -> Option<(Addr, Ty)> {
        let var = self.vars.iter().find(|v| v.name == name && !v.is_list)?;
        Some((var.addr(), var.ty))
    }
}

/// Record the value a cell of a declared arena starts with.
fn set_cell_init(cell_init: &mut Vec<Option<rasm::Literal>>, cell: usize, value: rasm::Literal) {
    while cell_init.len() < cell {
        cell_init.push(None);
    }
    cell_init[cell - 1] = Some(value);
}

/// Lay a list or map out in an arena: a [`HANDLE`]-cell handle, then one cell
/// per starting item, and return the handle's first cell.
///
/// The starting items are part of the arena's own declaration, so a project
/// with a million literal items pays nothing to start: the editor loads them
/// the way it loads a Scratch list's items. Only growth appends at run time.
fn lay_out_complex(
    cells: &mut usize,
    cell_init: &mut Vec<Option<rasm::Literal>>,
    items: &[rasm::Literal],
) -> usize {
    let handle = *cells + 1;
    *cells += HANDLE;
    let region = if items.is_empty() { 0 } else { *cells + 1 };
    *cells += items.len();
    set_cell_init(
        cell_init,
        handle + H_BASE,
        rasm::Literal::Number(region.to_string()),
    );
    set_cell_init(
        cell_init,
        handle + H_LEN,
        rasm::Literal::Number(items.len().to_string()),
    );
    set_cell_init(
        cell_init,
        handle + H_CAP,
        rasm::Literal::Number(items.len().to_string()),
    );
    for (index, item) in items.iter().enumerate() {
        set_cell_init(cell_init, region + index, item.clone());
    }
    handle
}

/// Every item a file declares, whether at the top level or inside a target.
///
/// A file that declares a target may still declare items beside it — a
/// `struct`, or an `fn` shared by the target's scripts — and they belong to
/// that target. Before this, they were parsed and then silently ignored.
fn items_of(unit: &FileUnit) -> Vec<Item> {
    match unit.file.target() {
        Some(target) => unit
            .file
            .items
            .iter()
            .filter(|item| !matches!(item, Item::Target(_)))
            .cloned()
            .chain(target.items.iter().cloned())
            .collect(),
        None => unit.file.items.clone(),
    }
}

fn short(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A user declaration of a name the virtual memory system owns.
fn reserved(name: &str, span: Span, source: &Source) -> Option<Error> {
    if name == VMS || name == HEAP {
        Some(Error::new(
            source
                .error(
                    span.pos,
                    format!("`{name}` is reserved for the virtual memory system"),
                )
                .span(span.len.max(1))
                .note("every variable, `let`, `for` counter and function return value lives in it; pick another name"),
        ))
    } else if ["__vm_", "__vh_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        Some(Error::new(
            source
                .error(
                    span.pos,
                    format!("`{name}` is reserved for the memory manager"),
                )
                .span(span.len.max(1))
                .note("`__vm_` and `__vh_` name the helpers that grow a run of an arena; pick another name"),
        ))
    } else {
        None
    }
}

/// Which storage a declaration's decorators ask for.
///
/// The decorators exist for exactly one decision, and it is written down rather
/// than inferred from the file the declaration happens to sit in:
/// `@scratch_global` stores the declaration as a real Scratch variable or list
/// on the stage, `@scratch_sprite` stores it as one of the declaring sprite's
/// own. A declaration with neither decorator is a cell or run of the one VMS
/// arena.
///
/// Raven 1.0 has no storage decorators: every declaration is lowered into the
/// VMS, and a decorator is refused with a diagnostic pointing at the decorator.
fn storage_of(
    var: &ast::VarDecl,
    source: &Source,
    _is_stage: bool,
    _is_module: bool,
) -> Result<Storage> {
    if let Some(decorator) = var.decorators.first() {
        return Err(Error::new(
            source
                .error(
                    decorator.name.span.pos,
                    format!("`@{}` is not available in raven 1.0", decorator.name.name),
                )
                .span(decorator.name.span.len.max(1))
                .note("raven 1.0 forbids raw Scratch variables and lists; every declaration is lowered into the VMS")
                .note("remove the decorator"),
        ));
    }
    Ok(Storage::Vms)
}

fn var_info(var: &ast::VarDecl, storage: Storage, source: &Source) -> Result<VarInfo> {
    let name = var.name.name.clone();
    let declared = var.ty;
    let mut ty = declared;
    let mut init = rasm::Literal::Str(String::new());
    let mut items = Vec::new();
    let mut is_list = false;

    match &var.init {
        ast::Initializer::Value(expr) => {
            if let Some(declared) = declared {
                if !declared.is_scalar() {
                    return Err(Error::new(
                        source
                            .error(
                                var.name.span.pos,
                                format!(
                                    "`{name}` is `{}`, so it starts with `[ … ]` or a struct literal",
                                    declared.name()
                                ),
                            )
                            .span(var.name.span.len.max(1)),
                    ));
                }
            }
            let literal = top_level_literal(expr, source)?;
            if let Some(declared) = declared {
                if literal.ty() != declared {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!(
                                    "`{name}` is `{}`, but its value is `{}`",
                                    declared.name(),
                                    literal.ty().name()
                                ),
                            )
                            .span(expr.span().len.max(1)),
                    ));
                }
            }
            ty = Some(literal.ty());
            init = to_literal(&literal);
        }
        ast::Initializer::Items(exprs) => {
            match declared {
                Some(Ty::Map(..)) => {
                    if !exprs.is_empty() {
                        return Err(Error::new(
                            source
                                .error(
                                    var.name.span.pos,
                                    format!("`{name}` is a map, so it starts as `= []`"),
                                )
                                .span(var.name.span.len.max(1)),
                        ));
                    }
                }
                Some(Ty::List(element)) => {
                    for expr in exprs {
                        let literal = top_level_literal(expr, source)?;
                        if literal.ty() != *element {
                            return Err(Error::new(
                                source
                                    .error(
                                        expr.span().pos,
                                        format!(
                                            "`{name}` is `{}`, but this item is `{}`",
                                            Ty::List(element).name(),
                                            literal.ty().name()
                                        ),
                                    )
                                    .span(expr.span().len.max(1)),
                            ));
                        }
                        items.push(to_literal(&literal));
                    }
                }
                Some(other) => {
                    return Err(Error::new(
                        source
                            .error(
                                var.name.span.pos,
                                format!(
                                    "`{name}` is `{}`, so it takes one value rather than a list",
                                    other.name()
                                ),
                            )
                            .span(var.name.span.len.max(1)),
                    ));
                }
                None => {
                    let Some(first) = exprs.first() else {
                        return Err(Error::new(
                            source
                                .error(
                                    var.name.span.pos,
                                    format!("`{name}` needs a type: an empty list cannot infer its element type"),
                                )
                                .span(var.name.span.len.max(1))
                                .note(format!("write `let {name}: list<num> = [];`")),
                        ));
                    };
                    let first = top_level_literal(first, source)?;
                    let element = match first.ty() {
                        Ty::Num => Scalar::Num,
                        Ty::Str => Scalar::Str,
                        Ty::Bool => Scalar::Bool,
                        _ => unreachable!("a literal is always scalar"),
                    };
                    for expr in exprs {
                        let literal = top_level_literal(expr, source)?;
                        if literal.ty() != Ty::from(element) {
                            return Err(Error::new(
                                source
                                    .error(
                                        expr.span().pos,
                                        format!(
                                            "`{name}` is `{}`, but this item is `{}`",
                                            Ty::list(Ty::from(element)).name(),
                                            literal.ty().name()
                                        ),
                                    )
                                    .span(expr.span().len.max(1)),
                            ));
                        }
                        items.push(to_literal(&literal));
                    }
                    ty = Some(Ty::list(Ty::from(element)));
                }
            }
            is_list = true;
        }
        ast::Initializer::Fields(struct_name, _) => {
            let inferred = Ty::Struct(crate::ty::intern_struct(&struct_name.name));
            if let Some(declared) = declared {
                if !matches!(declared, Ty::Struct(_)) {
                    return Err(Error::new(
                        source
                            .error(
                                var.name.span.pos,
                                format!(
                                    "`{name}` is `{}`, so it cannot be built from fields",
                                    declared.name()
                                ),
                            )
                            .span(var.name.span.len.max(1)),
                    ));
                }
                if declared != inferred {
                    return Err(Error::new(
                        source
                            .error(
                                struct_name.span.pos,
                                format!(
                                    "`{name}` is declared `{}`, but its initializer is `{}`",
                                    declared.name(),
                                    struct_name.name
                                ),
                            )
                            .span(struct_name.span.len.max(1)),
                    ));
                }
            }
            ty = Some(inferred);
        }
    }

    let ty = ty.expect("every initializer determines a type");
    if !ty.is_place() {
        is_list = ty.is_list();
    }
    Ok(VarInfo {
        name,
        ty,
        init,
        items,
        is_list,
        storage,
        dynamic: false,
        cell: 0,
    })
}

fn is_container_ty(ty: Ty) -> bool {
    matches!(ty, Ty::List(_) | Ty::Map(_, _))
}

/// Whether a type contains a list or map inside another list or map.
fn nested_container_ty(ty: Ty) -> bool {
    match ty {
        Ty::List(element) => is_container_ty(*element) || nested_container_ty(*element),
        Ty::Map(key, value) => {
            is_container_ty(*key)
                || nested_container_ty(*key)
                || is_container_ty(*value)
                || nested_container_ty(*value)
        }
        _ => false,
    }
}

/// Add one part of a nested literal: a scalar becomes an item, a container
/// becomes a handle to the child laid out before it.
fn static_nested_part(
    expr: &Expr,
    want: Ty,
    source: &Source,
    memory: &mut Memory,
    items: &mut Vec<rasm::Literal>,
    resets: &mut Vec<rasm::Stmt>,
) -> Result<()> {
    if is_container_ty(want) {
        let (handle, mut child) = static_nested_expr(expr, want, source, memory)?;
        resets.append(&mut child);
        items.push(rasm::Literal::Number(handle.to_string()));
        return Ok(());
    }
    let literal = top_level_literal(expr, source)?;
    if literal.ty() != want {
        return Err(Error::new(
            source
                .error(
                    expr.span().pos,
                    format!(
                        "this item is `{}`, but the container holds `{}`",
                        literal.ty().name(),
                        want.name()
                    ),
                )
                .span(expr.span().len.max(1)),
        ));
    }
    items.push(to_literal(&literal));
    Ok(())
}

fn static_nested_items(
    exprs: &[Expr],
    want: Ty,
    span: Span,
    source: &Source,
    memory: &mut Memory,
) -> Result<(usize, Vec<rasm::Stmt>)> {
    let Ty::List(element) = want else {
        return Err(Error::new(
            source
                .error(
                    span.pos,
                    format!("expected `{}`, found a list literal", want.name()),
                )
                .span(span.len.max(1)),
        ));
    };
    let mut items = Vec::new();
    let mut resets = Vec::new();
    for expr in exprs {
        static_nested_part(expr, *element, source, memory, &mut items, &mut resets)?;
    }
    let handle = memory.alloc_heap_complex(&items);
    resets.extend(nested_node_reset(handle, &items));
    Ok((handle, resets))
}

fn static_nested_expr(
    expr: &Expr,
    want: Ty,
    source: &Source,
    memory: &mut Memory,
) -> Result<(usize, Vec<rasm::Stmt>)> {
    match (want, expr) {
        (Ty::List(_), Expr::List { items, span }) => {
            static_nested_items(items, want, *span, source, memory)
        }
        (Ty::Map(key, value), Expr::Map { entries, span }) => {
            let mut items = Vec::new();
            let mut resets = Vec::new();
            for (key_expr, value_expr) in entries {
                static_nested_part(key_expr, *key, source, memory, &mut items, &mut resets)?;
                static_nested_part(value_expr, *value, source, memory, &mut items, &mut resets)?;
            }
            let handle = memory.alloc_heap_complex(&items);
            resets.extend(nested_node_reset(handle, &items));
            let _ = span;
            Ok((handle, resets))
        }
        (Ty::Map(..), Expr::List { items, .. }) if items.is_empty() => {
            let handle = memory.alloc_heap_complex(&[]);
            let resets = nested_node_reset(handle, &[]);
            Ok((handle, resets))
        }
        (want, _) => Err(Error::new(
            source
                .error(
                    expr.span().pos,
                    format!(
                        "a top-level `let` of type `{}` starts from a literal without computed expressions",
                        want.name()
                    ),
                )
                .span(expr.span().len.max(1))
                .note("use a matching list or map literal"),
        )),
    }
}

fn nested_node_reset(handle: usize, items: &[rasm::Literal]) -> Vec<rasm::Stmt> {
    let base = if items.is_empty() { 0 } else { handle + HANDLE };
    let mut out = vec![
        arena_write(
            handle + H_BASE,
            Space::Heap.list(),
            mk_num(base.to_string()),
        ),
        arena_write(
            handle + H_LEN,
            Space::Heap.list(),
            mk_num(items.len().to_string()),
        ),
        arena_write(
            handle + H_CAP,
            Space::Heap.list(),
            mk_num(items.len().to_string()),
        ),
    ];
    for (index, item) in items.iter().enumerate() {
        out.push(arena_write(
            handle + HANDLE + index,
            Space::Heap.list(),
            literal_to_expr(item),
        ));
    }
    out
}

fn nested_container_decl(
    var: &ast::VarDecl,
    ty: Ty,
    source: &Source,
    memory: &mut Memory,
) -> Result<(usize, Vec<rasm::Stmt>)> {
    match (ty, &var.init) {
        (Ty::List(_), ast::Initializer::Items(exprs)) => {
            let items = match &var.init {
                ast::Initializer::Items(items) => items,
                _ => exprs,
            };
            static_nested_items(items, ty, var.name.span, source, memory)
        }
        (Ty::List(_), ast::Initializer::Value(Expr::List { items, span })) => {
            static_nested_items(items, ty, *span, source, memory)
        }
        (Ty::Map(..), ast::Initializer::Value(expr @ Expr::Map { .. })) => {
            static_nested_expr(expr, ty, source, memory)
        }
        (Ty::Map(..), ast::Initializer::Items(items)) if items.is_empty() => {
            let handle = memory.alloc_heap_complex(&[]);
            let resets = nested_node_reset(handle, &[]);
            Ok((handle, resets))
        }
        _ => Err(Error::new(
            source
                .error(
                    var.name.span.pos,
                    format!(
                        "`{}` is `{}`, so it starts from a matching list or map literal",
                        var.name.name,
                        ty.name()
                    ),
                )
                .span(var.name.span.len.max(1)),
        )),
    }
}

/// A top-level `let` starts from a literal, so its value can be written by the
/// single green-flag bootstrap without pulling target-local code into it.
fn top_level_literal(expr: &Expr, source: &Source) -> Result<ast::Literal> {
    literal_of(expr).ok_or_else(|| {
        Error::new(
            source
                .error(expr.span().pos, "a top-level `let` starts from a literal")
                .span(expr.span().len.max(1))
                .note("a computed starting value belongs in an `on flag_clicked` script"),
        )
    })
}

fn to_literal(literal: &ast::Literal) -> rasm::Literal {
    match &literal.kind {
        ast::LiteralKind::Number(text) => rasm::Literal::Number(text.clone()),
        ast::LiteralKind::Str(text) => rasm::Literal::Str(text.clone()),
        ast::LiteralKind::Bool(value) => rasm::Literal::Bool(*value),
    }
}

/// `item (cell) of _vms` — the project's one arena.
fn cell_read(cell: usize) -> rasm::Expr {
    arena_read(cell, VMS)
}

/// `replace item (cell) of _vms with value`.
fn cell_write(cell: usize, value: rasm::Expr) -> rasm::Stmt {
    arena_write(cell, VMS, value)
}

/// `item (cell) of <list>`.
fn arena_read(cell: usize, list: &str) -> rasm::Expr {
    mk_call(
        "data_itemoflist",
        vec![mk_num(cell.to_string()), mk_str(list)],
    )
}

/// `replace item (cell) of <list> with value`.
fn arena_write(cell: usize, list: &str, value: rasm::Expr) -> rasm::Stmt {
    mk_stmt(
        "data_replaceitemoflist",
        vec![mk_num(cell.to_string()), mk_str(list), value],
    )
}

/// A constant cell read, with the space named.
fn read_cell(cell: usize, space: Space) -> rasm::Expr {
    arena_read(cell, space.list())
}

/// A constant cell write, with the space named.
fn write_cell(cell: usize, space: Space, value: rasm::Expr) -> rasm::Stmt {
    arena_write(cell, space.list(), value)
}

/// Which list a run of cells lives in.
///
/// A run that never grows is a table: it sits in the fixed arena, where a
/// literal initializer costs nothing at run time and may be as long as
/// `project.json` allows. A run that grows is a heap object, and the heap is a
/// list of its own so that a large table cannot stop it growing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Space {
    /// The project's fixed arena, `_vms`.
    Fixed,
    /// The project's heap, `_heap`.
    Heap,
}

impl Space {
    /// The list this space is.
    fn list(self) -> &'static str {
        match self {
            Space::Fixed => VMS,
            Space::Heap => HEAP,
        }
    }

    /// The prefix of this space's memory helpers.
    fn prefix(self) -> &'static str {
        match self {
            Space::Fixed => "__vm_",
            Space::Heap => "__vh_",
        }
    }
}

/// Where a `list` or a `map` keeps its storage.
#[derive(Clone, Debug)]
enum Container {
    /// A watched list: a real Scratch list, reached by name.
    Scratch(String),
    /// A run of an arena: a [`HANDLE`]-cell handle at a constant index, and the
    /// items after it at indices only the run's length knows.
    Vms { handle: usize, space: Space },
    /// A handle computed at run time, in a cell of the space's arena.
    Dynamic { handle: rasm::Expr, space: Space },
}

impl Container {
    /// `item i of <container>`, with `i` 1-based.
    fn read(&self, index: rasm::Expr) -> rasm::Expr {
        match self {
            Container::Scratch(name) => {
                mk_call("data_itemoflist", vec![index, mk_str(name.clone())])
            }
            Container::Vms { handle, space } => mk_call(
                "data_itemoflist",
                vec![item_at(*handle, *space, index), mk_str(space.list())],
            ),
            Container::Dynamic { handle, space } => mk_call(
                "data_itemoflist",
                vec![dynamic_item_at(handle, *space, index), mk_str(space.list())],
            ),
        }
    }

    /// `replace item i of <container> with value`.
    fn write(&self, index: rasm::Expr, value: rasm::Expr) -> rasm::Stmt {
        match self {
            Container::Scratch(name) => mk_stmt(
                "data_replaceitemoflist",
                vec![index, mk_str(name.clone()), value],
            ),
            Container::Vms { handle, space } => mk_stmt(
                "data_replaceitemoflist",
                vec![item_at(*handle, *space, index), mk_str(space.list()), value],
            ),
            Container::Dynamic { handle, space } => mk_stmt(
                "data_replaceitemoflist",
                vec![
                    dynamic_item_at(handle, *space, index),
                    mk_str(space.list()),
                    value,
                ],
            ),
        }
    }

    /// `length of <container>`.
    fn length(&self) -> rasm::Expr {
        match self {
            Container::Scratch(name) => mk_call("data_lengthoflist", vec![mk_str(name.clone())]),
            Container::Vms { handle, space } => read_cell(handle + H_LEN, *space),
            Container::Dynamic { handle, space } => dynamic_header(handle, *space, H_LEN),
        }
    }
}

/// The index of the `i`-th item of a handle's run, 1-based: `base + i - 1`.
///
/// The run's first cell is itself a value the program wrote, so every read and
/// write adds two blocks — that is the price of a length the arena does not
/// keep for us. A constant index folds its `- 1` at compile time, which is what
/// keeps `xs[1]` a single read.
fn item_at(handle: usize, space: Space, index: rasm::Expr) -> rasm::Expr {
    let base = read_cell(handle + H_BASE, space);
    let literal = match &index {
        rasm::Expr::Number(text, _) => text.parse::<i64>().ok(),
        _ => None,
    };
    match literal {
        Some(1) => base,
        Some(value) => mk_call("operator_add", vec![base, mk_num((value - 1).to_string())]),
        None => mk_call(
            "operator_add",
            vec![base, mk_call("operator_subtract", vec![index, mk_num("1")])],
        ),
    }
}

/// `item (handle + offset) of <space>`, for a handle computed at run time.
fn dynamic_header(handle: &rasm::Expr, space: Space, offset: usize) -> rasm::Expr {
    let at = if offset == 0 {
        handle.clone()
    } else {
        mk_call(
            "operator_add",
            vec![handle.clone(), mk_num(offset.to_string())],
        )
    };
    mk_call("data_itemoflist", vec![at, mk_str(space.list())])
}

/// The index of the `i`-th item of a dynamic handle's run.
fn dynamic_item_at(handle: &rasm::Expr, space: Space, index: rasm::Expr) -> rasm::Expr {
    let base = dynamic_header(handle, space, H_BASE);
    let literal = match &index {
        rasm::Expr::Number(text, _) => text.parse::<i64>().ok(),
        _ => None,
    };
    match literal {
        Some(1) => base,
        Some(value) => mk_call("operator_add", vec![base, mk_num((value - 1).to_string())]),
        None => mk_call(
            "operator_add",
            vec![base, mk_call("operator_subtract", vec![index, mk_num("1")])],
        ),
    }
}

/// Whether every path through a block leaves the function.
///
/// This is deliberately conservative: a macro is treated as falling through
/// because its body is expanded during lowering, not here.
fn block_diverges(stmts: &[Stmt]) -> bool {
    stmts.iter().any(stmt_diverges)
}

fn stmt_diverges(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return(_) => true,
        Stmt::If(if_stmt) => if_stmt.else_branch.as_ref().is_some_and(|else_branch| {
            block_diverges(&if_stmt.then_branch) && block_diverges(else_branch)
        }),
        Stmt::Match(match_stmt) => {
            match_stmt.arms.iter().any(|arm| arm.pattern.is_none())
                && match_stmt.arms.iter().all(|arm| block_diverges(&arm.body))
        }
        Stmt::Loop(loop_stmt) => matches!(loop_stmt.kind, LoopKind::Forever),
        _ => false,
    }
}

/// The expression a helper sees its handle as: the cell index it was passed.
fn handle_param() -> rasm::Expr {
    mk_call("argument_reporter_string_number", vec![mk_str("h")])
}

/// `item (h + offset) of <space>`, the handle's own cells.
fn handle_cell(space: Space, offset: usize) -> rasm::Expr {
    let list = space.list();
    if offset == 0 {
        return mk_call("data_itemoflist", vec![handle_param(), mk_str(list)]);
    }
    mk_call(
        "data_itemoflist",
        vec![
            mk_call(
                "operator_add",
                vec![handle_param(), mk_num(offset.to_string())],
            ),
            mk_str(list),
        ],
    )
}

/// The cell a helper's handle says its run starts at.
fn handle_base(space: Space) -> rasm::Expr {
    handle_cell(space, H_BASE)
}

/// The index of the `i`-th item of the run a helper's handle names.
fn handle_item_at(space: Space, index: rasm::Expr) -> rasm::Expr {
    mk_call(
        "operator_add",
        vec![
            handle_base(space),
            mk_call("operator_subtract", vec![index, mk_num("1")]),
        ],
    )
}

/// `item i of <space>`, for an item of the run a helper's handle names.
fn handle_item(space: Space, index: rasm::Expr) -> rasm::Expr {
    mk_call(
        "data_itemoflist",
        vec![handle_item_at(space, index), mk_str(space.list())],
    )
}

/// `replace item (h + offset) of <space> with value`.
fn handle_write(space: Space, offset: usize, value: rasm::Expr) -> rasm::Stmt {
    let list = space.list();
    let index = if offset == 0 {
        handle_param()
    } else {
        mk_call(
            "operator_add",
            vec![handle_param(), mk_num(offset.to_string())],
        )
    };
    mk_stmt("data_replaceitemoflist", vec![index, mk_str(list), value])
}

/// `item i of <space>`, for an index a helper keeps in a temporary.
fn temp_read(space: Space, cell: usize) -> rasm::Expr {
    read_cell(cell, space)
}

/// `replace item (cell) of <space> with value`, for a helper's temporary.
fn temp_write(space: Space, cell: usize, value: rasm::Expr) -> rasm::Stmt {
    write_cell(cell, space, value)
}

/// `item (out) of <space>`, the cell the caller asked for the answer in.
fn out_write(space: Space, value: rasm::Expr) -> rasm::Stmt {
    mk_stmt(
        "data_replaceitemoflist",
        vec![param("out"), mk_str(space.list()), value],
    )
}

/// `item (out) of <space>`: the answer a caller asked for.
fn out_read(space: Space) -> rasm::Expr {
    mk_call("data_itemoflist", vec![param("out"), mk_str(space.list())])
}

/// `item (index) of <space>` at a raw, 1-based arena cell.
fn arena_item_at(space: Space, index: rasm::Expr) -> rasm::Expr {
    mk_call("data_itemoflist", vec![index, mk_str(space.list())])
}

/// `replace item (index) of <space> with value` at a raw, 1-based arena cell.
fn arena_write_at(space: Space, index: rasm::Expr, value: rasm::Expr) -> rasm::Stmt {
    mk_stmt(
        "data_replaceitemoflist",
        vec![index, mk_str(space.list()), value],
    )
}

/// `length of <space>`.
fn arena_length(space: Space) -> rasm::Expr {
    mk_call("data_lengthoflist", vec![mk_str(space.list())])
}

/// `add value to <space>`.
fn arena_add(space: Space, value: rasm::Expr) -> rasm::Stmt {
    mk_stmt("data_addtolist", vec![value, mk_str(space.list())])
}

/// Which memory-manager helper a program needs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Helper {
    /// Allocate a fresh empty container in the heap.
    Alloc,
    /// Grow a handle's capacity to at least `want`.
    Reserve,
    /// Append one item.
    Push,
    /// Insert one item at a 1-based index.
    Insert,
    /// Remove the item at a 1-based index.
    Remove,
    /// Grow a handle so the 1-based index `want` exists.
    Ensure,
    /// Drop the last item.
    Pop,
    /// Find a value's 1-based index, or `0`.
    Index,
    /// The whole list as one string.
    Text,
    /// Return a heap object (header and data chunk) to the free lists.
    Free,
}

impl Helper {
    /// How many temporaries the helper's body needs.
    fn temps(self) -> usize {
        match self {
            Helper::Alloc => 2,
            Helper::Reserve => 10,
            Helper::Push => 1,
            Helper::Insert => 3,
            Helper::Remove => 2,
            Helper::Ensure => 1,
            Helper::Pop => 0,
            Helper::Index => 3,
            Helper::Text => 4,
            Helper::Free => 2,
        }
    }

    /// How many parameters the helper takes, not counting the handle.
    fn params(self) -> &'static [(&'static str, rasm::ParamKind)] {
        use rasm::ParamKind;
        match self {
            Helper::Alloc => &[("out", ParamKind::Number)],
            Helper::Reserve => &[("want", ParamKind::Number)],
            Helper::Push => &[("value", ParamKind::String)],
            Helper::Insert => &[("at", ParamKind::Number), ("value", ParamKind::String)],
            Helper::Remove => &[("at", ParamKind::Number)],
            Helper::Ensure => &[("want", ParamKind::Number)],
            Helper::Pop => &[],
            Helper::Index => &[("value", ParamKind::String), ("out", ParamKind::Number)],
            // `out` is last in every value helper: the caller appends the cell it
            // wants the answer in, and a function call's arguments are
            // positional.
            Helper::Text => &[("letters", ParamKind::Number), ("out", ParamKind::Number)],
            Helper::Free => &[],
        }
    }
}

/// The raven-asm name of a helper, by the space it works in.
fn helper_name(kind: Helper, space: Space) -> String {
    let word = match kind {
        Helper::Alloc => "alloc",
        Helper::Reserve => "reserve",
        Helper::Push => "push",
        Helper::Insert => "insert",
        Helper::Remove => "remove",
        Helper::Ensure => "ensure",
        Helper::Pop => "pop",
        Helper::Index => "index",
        Helper::Text => "text",
        Helper::Free => "free",
    };
    format!("{}{word}", space.prefix())
}

/// A helper's parameter read, by name.
fn param(name: &str) -> rasm::Expr {
    mk_call("argument_reporter_string_number", vec![mk_str(name)])
}

/// A two-argument operator block.
fn op(name: &str, left: rasm::Expr, right: rasm::Expr) -> rasm::Expr {
    mk_call(name, vec![left, right])
}

/// A one-argument operator block.
fn un(name: &str, operand: rasm::Expr) -> rasm::Expr {
    mk_call(name, vec![operand])
}

/// The parameters a helper is declared and called with: the handle first.
fn helper_params(kind: Helper) -> Vec<rasm::Param> {
    let mut params = vec![rasm::Param {
        name: "h".to_string(),
        kind: rasm::ParamKind::Number,
    }];
    params.extend(kind.params().iter().map(|(name, kind)| rasm::Param {
        name: (*name).to_string(),
        kind: *kind,
    }));
    params
}

/// The body of one memory-manager helper.
///
/// Every helper is `warp`, so it runs to its end without a screen refresh and
/// without another script slipping in between two of its blocks. That is what
/// lets it keep its working cells in the arena: nobody else can be using them.
fn helper_proc(kind: Helper, space: Space, temps: &[usize], meta: [usize; 2]) -> rasm::Item {
    let r = |index: usize| temp_read(space, temps[index]);
    let w = |index: usize, value: rasm::Expr| temp_write(space, temps[index], value);
    let len_cell = || handle_cell(space, H_LEN);
    let base = || handle_base(space);
    let header_head = || read_cell(meta[0], Space::Fixed);
    let chunk_head = || read_cell(meta[1], Space::Fixed);
    let mut body: Vec<rasm::Stmt> = Vec::new();
    match kind {
        Helper::Alloc => {
            // Pop a free header if there is one; otherwise grow the arena by
            // one three-cell header. A free header keeps the next free header
            // in H_BASE and carries -1 in H_LEN as the freed marker.
            body.push(w(0, header_head()));
            let reuse = vec![
                w(1, arena_item_at(space, r(0))),
                write_cell(meta[0], Space::Fixed, r(1)),
                arena_write_at(space, r(0), mk_num("0")),
                arena_write_at(space, op("operator_add", r(0), mk_num("1")), mk_num("0")),
                arena_write_at(space, op("operator_add", r(0), mk_num("2")), mk_num("0")),
                out_write(space, r(0)),
            ];
            let fresh = vec![
                w(0, op("operator_add", arena_length(space), mk_num("1"))),
                arena_add(space, op("operator_add", r(0), mk_num("3"))),
                arena_add(space, mk_num("0")),
                arena_add(space, mk_num("0")),
                out_write(space, r(0)),
            ];
            body.push(mk_block_else(
                "control_if_else",
                vec![op("operator_gt", r(0), mk_num("0"))],
                reuse,
                fresh,
            ));
        }
        // cap, newcap, oldbase, len, newbase, i, prev, cur, next, freecap
        Helper::Reserve => {
            body.push(w(0, handle_cell(space, H_CAP)));
            let copy = if space == Space::Heap {
                // First reuse a free chunk that is large enough. Chunks keep
                // their capacity in cell 2 and the next free chunk in cell 1.
                let search = vec![
                    w(4, mk_num("0")),
                    w(6, mk_num("0")),
                    w(7, chunk_head()),
                    mk_block(
                        "control_repeat_until",
                        vec![op(
                            "operator_or",
                            op("operator_equals", r(7), mk_num("0")),
                            op("operator_gt", r(4), mk_num("0")),
                        )],
                        vec![
                            w(8, arena_item_at(space, r(7))),
                            w(
                                9,
                                arena_item_at(space, op("operator_add", r(7), mk_num("1"))),
                            ),
                            mk_block_else(
                                "control_if_else",
                                vec![op(
                                    "operator_gt",
                                    r(9),
                                    op("operator_subtract", r(1), mk_num("1")),
                                )],
                                vec![
                                    mk_block_else(
                                        "control_if_else",
                                        vec![op("operator_equals", r(6), mk_num("0"))],
                                        vec![write_cell(meta[1], Space::Fixed, r(8))],
                                        vec![arena_write_at(space, r(6), r(8))],
                                    ),
                                    w(4, r(7)),
                                    w(1, r(9)),
                                ],
                                vec![w(6, r(7)), w(7, r(8))],
                            ),
                        ],
                    ),
                    mk_block(
                        "control_if",
                        vec![op("operator_equals", r(4), mk_num("0"))],
                        vec![
                            w(4, op("operator_add", arena_length(space), mk_num("1"))),
                            mk_block(
                                "control_repeat",
                                vec![r(1)],
                                vec![arena_add(space, mk_str(""))],
                            ),
                        ],
                    ),
                ];
                let mut steps = vec![
                    w(1, op("operator_multiply", r(0), mk_num("2"))),
                    mk_block(
                        "control_if",
                        vec![op("operator_lt", r(1), param("want"))],
                        vec![w(1, param("want"))],
                    ),
                    mk_block(
                        "control_if",
                        vec![op("operator_lt", r(1), mk_num("2"))],
                        vec![w(1, mk_num("2"))],
                    ),
                    w(2, base()),
                    w(3, len_cell()),
                ];
                steps.extend(search);
                steps.extend([
                    w(5, mk_num("1")),
                    mk_block(
                        "control_repeat",
                        vec![r(3)],
                        vec![
                            arena_write_at(
                                space,
                                op(
                                    "operator_add",
                                    r(4),
                                    op("operator_subtract", r(5), mk_num("1")),
                                ),
                                arena_item_at(
                                    space,
                                    op(
                                        "operator_add",
                                        r(2),
                                        op("operator_subtract", r(5), mk_num("1")),
                                    ),
                                ),
                            ),
                            w(5, op("operator_add", r(5), mk_num("1"))),
                        ],
                    ),
                    // A new chunk was allocated or a larger free chunk was
                    // taken: hand the old chunk back, keeping its capacity.
                    mk_block(
                        "control_if",
                        vec![op(
                            "operator_and",
                            op("operator_gt", r(0), mk_num("0")),
                            op(
                                "operator_and",
                                op("operator_gt", r(2), mk_num("0")),
                                un("operator_not", op("operator_equals", r(2), r(4))),
                            ),
                        )],
                        vec![
                            arena_write_at(space, r(2), chunk_head()),
                            arena_write_at(space, op("operator_add", r(2), mk_num("1")), r(0)),
                            write_cell(meta[1], Space::Fixed, r(2)),
                        ],
                    ),
                    handle_write(space, H_BASE, r(4)),
                    handle_write(space, H_CAP, r(1)),
                ]);
                steps
            } else {
                let one = op(
                    "operator_add",
                    r(4),
                    op("operator_subtract", r(5), mk_num("1")),
                );
                let other = op(
                    "operator_add",
                    r(2),
                    op("operator_subtract", r(5), mk_num("1")),
                );
                vec![
                    w(1, op("operator_multiply", r(0), mk_num("2"))),
                    mk_block(
                        "control_if",
                        vec![op("operator_lt", r(1), param("want"))],
                        vec![w(1, param("want"))],
                    ),
                    w(2, base()),
                    w(3, len_cell()),
                    w(4, op("operator_add", arena_length(space), mk_num("1"))),
                    mk_block(
                        "control_repeat",
                        vec![r(1)],
                        vec![arena_add(space, mk_str(""))],
                    ),
                    w(5, mk_num("1")),
                    mk_block(
                        "control_repeat",
                        vec![r(3)],
                        vec![
                            mk_stmt(
                                "data_replaceitemoflist",
                                vec![
                                    one,
                                    mk_str(space.list()),
                                    mk_call("data_itemoflist", vec![other, mk_str(space.list())]),
                                ],
                            ),
                            w(5, op("operator_add", r(5), mk_num("1"))),
                        ],
                    ),
                    handle_write(space, H_BASE, r(4)),
                    handle_write(space, H_CAP, r(1)),
                ]
            };
            body.push(mk_block(
                "control_if",
                vec![op("operator_lt", r(0), param("want"))],
                copy,
            ));
        }
        // len
        Helper::Push => {
            body.push(w(0, len_cell()));
            body.push(mk_stmt(
                helper_name(Helper::Reserve, space),
                vec![handle_param(), op("operator_add", r(0), mk_num("1"))],
            ));
            body.push(mk_stmt(
                "data_replaceitemoflist",
                vec![
                    op("operator_add", base(), r(0)),
                    mk_str(space.list()),
                    param("value"),
                ],
            ));
            body.push(handle_write(
                space,
                H_LEN,
                op("operator_add", r(0), mk_num("1")),
            ));
        }
        // len, j, at
        Helper::Insert => {
            body.push(mk_stmt(
                helper_name(Helper::Reserve, space),
                vec![handle_param(), op("operator_add", len_cell(), mk_num("1"))],
            ));
            body.push(w(0, len_cell()));
            body.push(w(2, param("at")));
            body.push(mk_block(
                "control_if",
                vec![op("operator_lt", r(2), mk_num("1"))],
                vec![w(2, mk_num("1"))],
            ));
            body.push(mk_block(
                "control_if",
                vec![op(
                    "operator_gt",
                    r(2),
                    op("operator_add", r(0), mk_num("1")),
                )],
                vec![w(2, op("operator_add", r(0), mk_num("1")))],
            ));
            body.push(w(1, r(0)));
            body.push(mk_block(
                "control_repeat_until",
                vec![op("operator_lt", r(1), r(2))],
                vec![
                    mk_stmt(
                        "data_replaceitemoflist",
                        vec![
                            op("operator_add", base(), r(1)),
                            mk_str(space.list()),
                            mk_call(
                                "data_itemoflist",
                                vec![
                                    op(
                                        "operator_add",
                                        base(),
                                        op("operator_subtract", r(1), mk_num("1")),
                                    ),
                                    mk_str(space.list()),
                                ],
                            ),
                        ],
                    ),
                    w(1, op("operator_subtract", r(1), mk_num("1"))),
                ],
            ));
            body.push(mk_stmt(
                "data_replaceitemoflist",
                vec![
                    op(
                        "operator_add",
                        base(),
                        op("operator_subtract", r(2), mk_num("1")),
                    ),
                    mk_str(space.list()),
                    param("value"),
                ],
            ));
            body.push(handle_write(
                space,
                H_LEN,
                op("operator_add", r(0), mk_num("1")),
            ));
        }
        // len, j
        Helper::Remove => {
            body.push(w(0, len_cell()));
            let inside = vec![
                w(1, param("at")),
                mk_block(
                    "control_repeat_until",
                    vec![op(
                        "operator_gt",
                        r(1),
                        op("operator_subtract", r(0), mk_num("1")),
                    )],
                    vec![
                        mk_stmt(
                            "data_replaceitemoflist",
                            vec![
                                op(
                                    "operator_add",
                                    base(),
                                    op("operator_subtract", r(1), mk_num("1")),
                                ),
                                mk_str(space.list()),
                                mk_call(
                                    "data_itemoflist",
                                    vec![op("operator_add", base(), r(1)), mk_str(space.list())],
                                ),
                            ],
                        ),
                        w(1, op("operator_add", r(1), mk_num("1"))),
                    ],
                ),
                handle_write(space, H_LEN, op("operator_subtract", r(0), mk_num("1"))),
            ];
            body.push(mk_block(
                "control_if",
                vec![op(
                    "operator_and",
                    op("operator_gt", r(0), mk_num("0")),
                    op(
                        "operator_and",
                        op("operator_gt", param("at"), mk_num("0")),
                        un("operator_not", op("operator_gt", param("at"), r(0))),
                    ),
                )],
                inside,
            ));
        }
        // len
        Helper::Ensure => {
            body.push(mk_stmt(
                helper_name(Helper::Reserve, space),
                vec![handle_param(), param("want")],
            ));
            body.push(w(0, len_cell()));
            body.push(mk_block(
                "control_if",
                vec![op("operator_lt", r(0), param("want"))],
                vec![handle_write(space, H_LEN, param("want"))],
            ));
        }
        Helper::Pop => {
            body.push(mk_block(
                "control_if",
                vec![op("operator_gt", len_cell(), mk_num("0"))],
                vec![handle_write(
                    space,
                    H_LEN,
                    op("operator_subtract", len_cell(), mk_num("1")),
                )],
            ));
        }
        // i, len, done
        Helper::Index => {
            body.push(out_write(space, mk_num("0")));
            body.push(w(0, mk_num("1")));
            body.push(w(1, len_cell()));
            body.push(w(2, mk_num("0")));
            body.push(mk_block(
                "control_repeat_until",
                vec![op(
                    "operator_or",
                    op("operator_gt", r(0), r(1)),
                    op("operator_gt", r(2), mk_num("0")),
                )],
                vec![mk_block_else(
                    "control_if_else",
                    vec![op(
                        "operator_equals",
                        handle_item(space, r(0)),
                        param("value"),
                    )],
                    vec![out_write(space, r(0)), w(2, mk_num("1"))],
                    vec![w(0, op("operator_add", r(0), mk_num("1")))],
                )],
            ));
        }
        // i, len, all, separator. Scratch joins only a list whose items are
        // *strings* of one character without a separator; every other list —
        // including one of numbers — is joined with a space. The caller says
        // which case this element type is, so the helper does not have to guess
        // from a value that Scratch would have kept typed.
        Helper::Text => {
            body.push(w(0, mk_num("1")));
            body.push(w(1, len_cell()));
            body.push(w(2, param("letters")));
            body.push(mk_block(
                "control_repeat_until",
                vec![op("operator_gt", r(0), r(1))],
                vec![
                    mk_block(
                        "control_if",
                        vec![un(
                            "operator_not",
                            op(
                                "operator_equals",
                                mk_call("operator_length", vec![handle_item(space, r(0))]),
                                mk_num("1"),
                            ),
                        )],
                        vec![w(2, mk_num("0"))],
                    ),
                    w(0, op("operator_add", r(0), mk_num("1"))),
                ],
            ));
            body.push(w(3, mk_str(" ")));
            body.push(mk_block(
                "control_if",
                vec![op("operator_gt", r(2), mk_num("0"))],
                vec![w(3, mk_str(""))],
            ));
            body.push(out_write(space, mk_str("")));
            body.push(w(0, mk_num("1")));
            body.push(mk_block(
                "control_repeat_until",
                vec![op("operator_gt", r(0), r(1))],
                vec![
                    mk_block(
                        "control_if",
                        vec![op("operator_gt", r(0), mk_num("1"))],
                        vec![out_write(space, op("operator_join", out_read(space), r(3)))],
                    ),
                    out_write(
                        space,
                        op("operator_join", out_read(space), handle_item(space, r(0))),
                    ),
                    w(0, op("operator_add", r(0), mk_num("1"))),
                ],
            ));
        }
        // cap, base
        Helper::Free => {
            body.push(mk_block(
                "control_if",
                vec![op(
                    "operator_and",
                    op("operator_gt", handle_param(), mk_num("0")),
                    un(
                        "operator_not",
                        op("operator_gt", handle_param(), arena_length(space)),
                    ),
                )],
                vec![mk_block(
                    "control_if",
                    vec![un(
                        "operator_not",
                        op("operator_equals", len_cell(), mk_num("-1")),
                    )],
                    vec![
                        w(0, handle_cell(space, H_CAP)),
                        mk_block(
                            "control_if",
                            vec![op("operator_gt", r(0), mk_num("0"))],
                            vec![
                                w(1, base()),
                                mk_block(
                                    "control_if",
                                    vec![op("operator_gt", r(1), mk_num("0"))],
                                    vec![
                                        arena_write_at(space, r(1), chunk_head()),
                                        arena_write_at(
                                            space,
                                            op("operator_add", r(1), mk_num("1")),
                                            r(0),
                                        ),
                                        write_cell(meta[1], Space::Fixed, r(1)),
                                    ],
                                ),
                            ],
                        ),
                        handle_write(space, H_BASE, header_head()),
                        handle_write(space, H_LEN, mk_num("-1")),
                        handle_write(space, H_CAP, mk_num("0")),
                        write_cell(meta[0], Space::Fixed, handle_param()),
                    ],
                )],
            ));
        }
    }
    rasm::Item::Proc(rasm::ProcDecl {
        name: helper_name(kind, space),
        params: helper_params(kind),
        warp: true,
        body,
        proccode: None,
        pos: Pos::default(),
    })
}

/// `delete all of <list>` — a fresh stack for a fresh run.
fn arena_clear(list: &str) -> rasm::Stmt {
    mk_stmt("data_deletealloflist", vec![mk_str(list)])
}

/// `add value to <list>` — the *push* half of the stack.
fn arena_push(list: &str, value: rasm::Expr) -> rasm::Stmt {
    mk_stmt("data_addtolist", vec![value, mk_str(list)])
}

/// `if (length of <list>) < (index) { repeat until it is not { add "" } }`.
///
/// Scratch's `replace item` does nothing at all when the list is shorter than
/// the index, which would make `xs[i] = v` on a short list a silent no-op: the
/// write lands nowhere and the read that follows returns the empty string.
/// Growing the list to the index is what makes a raven list an array that is as
/// long as it is used, and no longer.
fn list_grow(list: &str, index: rasm::Expr) -> rasm::Stmt {
    let short = || {
        mk_call(
            "operator_lt",
            vec![
                mk_call("data_lengthoflist", vec![mk_str(list)]),
                index.clone(),
            ],
        )
    };
    mk_block(
        "control_if",
        vec![short()],
        vec![mk_block(
            "control_repeat_until",
            vec![mk_call("operator_not", vec![short()])],
            vec![arena_push(list, mk_str(""))],
        )],
    )
}

/// A boolean read out of storage, converted back into a **block**.
///
/// Scratch keeps a boolean either as its own `true`/`false` or — in a list, or in
/// a declaration loaded from `project.json` — as the text of one, and a boolean
/// *input* is hexagonal: it is wired to a block, never to a value. `<value =
/// "true">` is that block, and right for both shapes: `Cast.compare` falls back to
/// `String(value)` as soon as one side is not a number, and `String(true)` is
/// `"true"`. So one comparison reads a stored `true`, a stored `"true"` and a
/// stored `false` all correctly.
#[must_use]
fn read_bool(ty: Ty, expr: rasm::Expr) -> rasm::Expr {
    if ty == Ty::Bool {
        mk_call("operator_equals", vec![expr, mk_str("true")])
    } else {
        expr
    }
}

/// A boolean *literal* written in source: `true` or `false`.
///
/// Scratch has no `true`/`false` block, so there is nothing to lower a literal to
/// but a comparison — and that is what it is, a constant one. `1 = 1` is `true`
/// and `1 = 0` is `false`, in one block each.
#[must_use]
fn bool_literal(value: bool) -> rasm::Expr {
    let (left, right) = if value { ("1", "1") } else { ("1", "0") };
    mk_call("operator_equals", vec![mk_num(left), mk_num(right)])
}

/// The literal an expression is written as, when it is written as one.
fn literal_of(expr: &Expr) -> Option<ast::Literal> {
    let kind = match expr {
        Expr::Number { text, .. } => ast::LiteralKind::Number(text.clone()),
        Expr::Str { text, .. } => ast::LiteralKind::Str(text.clone()),
        Expr::Bool { value, .. } => ast::LiteralKind::Bool(*value),
        _ => return None,
    };
    Some(ast::Literal {
        kind,
        span: expr.span(),
    })
}

/// A literal as a raven-asm expression.
fn literal_to_expr(literal: &rasm::Literal) -> rasm::Expr {
    match literal {
        rasm::Literal::Number(text) => mk_num(text.clone()),
        rasm::Literal::Str(text) => mk_str(text.clone()),
        rasm::Literal::Bool(value) => mk_bool(*value),
    }
}

/// Put a top-level list back to its initial handle and, when the program can
/// change its items, back to its initial items.
///
/// The run stays where the compiler laid it out; only the handle's three cells
/// and the item cells of a list the program writes are reset. A read-only
/// literal table therefore costs three writes, not one per item.
fn list_reset_stmts(
    cell: usize,
    dynamic: bool,
    items: &[rasm::Literal],
    written: bool,
) -> Vec<rasm::Stmt> {
    let space = if dynamic { Space::Heap } else { Space::Fixed };
    let list = space.list();
    let base = if items.is_empty() { 0 } else { cell + HANDLE };
    let mut out = vec![
        arena_write(cell + H_BASE, list, mk_num(base.to_string())),
        arena_write(cell + H_LEN, list, mk_num(items.len().to_string())),
        arena_write(cell + H_CAP, list, mk_num(items.len().to_string())),
    ];
    if written {
        for (index, item) in items.iter().enumerate() {
            out.push(arena_write(
                cell + HANDLE + index,
                list,
                literal_to_expr(item),
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The prelude
// ---------------------------------------------------------------------------

/// The prelude module, parsed once from the source that ships with the compiler.
#[derive(Debug)]
struct Prelude {
    macros: HashMap<String, Vec<Rc<MacroDef>>>,
}

impl Prelude {
    fn load() -> Result<Self> {
        let source = Rc::new(Source::new("std/prelude.rav", PRELUDE));
        let file = crate::parser::parse(&source)?;
        let mut macros = HashMap::new();
        for item in &file.items {
            match item {
                Item::Macro(decl) => {
                    macros
                        .entry(decl.name.name.clone())
                        .or_insert_with(Vec::new)
                        .push(Rc::new(MacroDef::from_decl(decl, Origin::Prelude)));
                }
                other => {
                    return Err(Error::msg(format!(
                        "the prelude may only contain macros, found a {}",
                        other.describe()
                    )))
                }
            }
        }
        Ok(Prelude { macros })
    }
}

// ---------------------------------------------------------------------------
// Macro definitions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Origin {
    Prelude,
    File(PathBuf),
}

#[derive(Clone, Debug)]
struct MacroDef {
    name: String,
    params: Vec<ast::MacroParam>,
    result: ast::MacroResult,
    body: MacroBody,
    origin: Origin,
    defined_at: Span,
}

impl MacroDef {
    fn from_decl(decl: &ast::MacroDecl, origin: Origin) -> Self {
        Self {
            name: decl.name.name.clone(),
            params: decl.params.clone(),
            result: decl.result,
            body: decl.body.clone(),
            origin,
            defined_at: decl.name.span,
        }
    }

    /// Where this macro came from, for a diagnostic note.
    fn origin_note(&self) -> String {
        match &self.origin {
            Origin::Prelude => "it is defined in std::prelude".to_string(),
            Origin::File(path) => {
                format!("it is defined in {}:{}", short(path), self.defined_at.pos)
            }
        }
    }

    fn signature(&self) -> String {
        let params: Vec<String> = self
            .params
            .iter()
            .map(|p| {
                if p.default.is_some() {
                    format!("${}: {} = …", p.name.name, p.kind.describe())
                } else {
                    format!("${}: {}", p.name.name, p.kind.describe())
                }
            })
            .collect();
        let result = match self.result {
            ast::MacroResult::Expr(ty) => ty.name().to_string(),
            ast::MacroResult::Stmts => "stmts".to_string(),
        };
        format!("{}({}) -> {result}", self.name, params.join(", "))
    }

    /// How many arguments must be written at a call site.
    fn required_args(&self) -> usize {
        self.params.iter().filter(|p| p.default.is_none()).count()
    }

    /// Whether a call with `count` arguments selects this overload.
    fn accepts(&self, count: usize) -> bool {
        count >= self.required_args() && count <= self.params.len()
    }

    /// Whether two definitions claim at least one of the same arities.
    fn overlaps(&self, other: &MacroDef) -> bool {
        self.required_args() <= other.params.len() && other.required_args() <= self.params.len()
    }
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

/// A run-time function, lowered to a hidden custom block over the VMS.
#[derive(Clone, Debug)]
struct ParamInfo {
    name: String,
    ty: Ty,
    mode: ast::ParamMode,
    /// The Scratch custom-block argument that carries a Copy value. A struct
    /// parameter is passed through its frame cells instead, so it has none.
    scratch: Option<Scalar>,
}

impl ParamInfo {
    fn is_frame(&self) -> bool {
        matches!(self.ty, Ty::Struct(_) | Ty::List(_) | Ty::Map(_, _))
    }
}

#[derive(Clone, Debug)]
struct ParamSlot {
    param: ParamInfo,
    offset: Option<usize>,
    size: usize,
}

#[derive(Clone, Debug)]
struct FuncInfo {
    name: String,
    params: Vec<ParamInfo>,
    /// `None` for a function used for its effects.
    ret: Option<Ty>,
    /// Whether the custom block runs without screen refreshes.
    warp: bool,
    body: Block,
    tail: Option<Expr>,
    defined_at: Span,
    source: Rc<Source>,
}

/// A block-scoped local: its cell in `_vms`, and the type it holds.
///
/// A struct-typed binding's cell is the **base** of its frame; the fields are
/// the cells after it, at offsets the layout decided.
#[derive(Clone, Debug)]
struct Local {
    addr: Addr,
    ty: Ty,
    access: Access,
    /// How many `for`/`while`/`loop` bodies enclosed the declaration. A value
    /// declared inside a loop is released on every iteration; one declared
    /// outside survives a `break` or `return`.
    depth: usize,
}

/// How a binding may be used. A block-local `let` owns its value; a `&T`
/// parameter may only be read, and a `&mut T` parameter may be read and
/// written but not moved out of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Own,
    Shared,
    Mutable,
    Borrowed,
}

/// An owned block-local binding whose value may hold a heap object.
///
/// The binding is released when its lexical block ends, unless ownership was
/// moved away earlier on the same path.
#[derive(Clone, Debug)]
struct DropBinding {
    cell: usize,
    addr: Addr,
    ty: Ty,
}

/// One lexical scope: the names visible in it and the owned values it must
/// release when it ends.
#[derive(Default)]
struct ScopeFrame {
    names: HashMap<String, Local>,
    drops: Vec<DropBinding>,
}

/// A field of a declared struct, with the cell offset the layout gave it.
#[derive(Clone, Debug)]
struct FieldInfo {
    name: String,
    ty: Ty,
    offset: usize,
}

/// A declared `struct`, and the frame it lays out.
#[derive(Clone, Debug)]
struct StructInfo {
    name: String,
    fields: Vec<FieldInfo>,
    /// How many cells one instance occupies.
    size: usize,
}

impl StructInfo {
    fn field(&self, name: &str) -> Option<&FieldInfo> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// Which list a cell lives in.
///
/// The split is by **lifetime**, and it is what makes the memory dynamic:
///
/// * [`Arena::Vms`] is the project's one arena, `_vms`, on the stage. It holds
///   what has to outlive a script — a top-level `let`, and a
///   function's frame, which a recursive call
///   shares with itself. It is declared with one item per
///   cell and never grows, because its size is decided by the program, not by
///   the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arena {
    Vms,
}

impl Arena {
    /// The list this arena lives in.
    fn list(self) -> String {
        VMS.to_string()
    }
}

/// Where a place lives: a constant cell of an arena.
#[derive(Clone, Debug)]
enum Addr {
    /// A constant cell of an arena list.
    Cell { cell: usize, arena: Arena },
}

impl Addr {
    fn cell(cell: usize, arena: Arena) -> Self {
        Addr::Cell { cell, arena }
    }

    fn read(&self) -> rasm::Expr {
        match self {
            Addr::Cell { cell, arena } => arena_read(*cell, &arena.list()),
        }
    }

    fn write(&self, value: rasm::Expr) -> rasm::Stmt {
        match self {
            Addr::Cell { cell, arena } => arena_write(*cell, &arena.list(), value),
        }
    }

    /// The same arena, `offset` cells further on.
    fn offset(&self, offset: usize) -> Self {
        match self {
            Addr::Cell { cell, arena } => Addr::Cell {
                cell: cell + offset,
                arena: *arena,
            },
        }
    }

    fn index(&self) -> usize {
        match self {
            Addr::Cell { cell, .. } => *cell,
        }
    }
}

/// Whether every path through a block returns a value.
///
/// `return` in either arm of an `if` is the only branching form the check
/// treats as certainly returning; loops are conservatively not counted.
fn block_returns(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Stmt::Return(_) => true,
        Stmt::If(branch) => {
            block_returns(&branch.then_branch)
                && branch
                    .else_branch
                    .as_ref()
                    .is_some_and(|otherwise| block_returns(otherwise))
        }
        _ => false,
    })
}

fn param_list(params: &[ParamInfo]) -> Vec<rasm::Param> {
    params
        .iter()
        .filter_map(|param| {
            param.scratch.map(|kind| rasm::Param {
                name: param.name.clone(),
                kind: match kind {
                    Scalar::Str => raven_asm::ast::ParamKind::String,
                    Scalar::Num => raven_asm::ast::ParamKind::Number,
                    Scalar::Bool => raven_asm::ast::ParamKind::Boolean,
                },
            })
        })
        .collect()
}

/// The function whose body is currently being lowered.
#[derive(Clone, Debug)]
struct FnContext {
    /// The function's name.
    name: String,
    /// Where it was declared, for a diagnostic that has to point somewhere the
    /// user wrote rather than inside the prelude.
    span: Span,
    /// The declared return type, if any.
    ret: Option<Ty>,
    /// The cell that holds the return value.
    cell: usize,
}

// ---------------------------------------------------------------------------
// One target
// ---------------------------------------------------------------------------

struct Unit<'a> {
    program: &'a Program,
    plan: &'a TargetPlan,
    globals: &'a Globals,
    /// The project's one arena, shared with every other target: a cell handed
    /// out here means the same thing in a sprite.
    memory: &'a mut Memory,

    macros: HashMap<String, Vec<Rc<MacroDef>>>,
    consts: HashMap<String, ast::Literal>,
    /// The `struct`s this target can see, by interned id.
    structs: HashMap<crate::ty::StructId, Rc<StructInfo>>,
    /// The target's own non-public variables, plus macro temporaries.
    locals: Vec<VarInfo>,
    funcs: HashMap<String, Rc<FuncInfo>>,
    costumes: Vec<String>,
    sounds: Vec<String>,

    warnings: Vec<Diag>,
    hygiene: usize,
    in_macro: bool,
    pending: Vec<String>,
    emitted: HashSet<String>,

    /// The block scopes currently open, innermost last.
    scopes: Vec<ScopeFrame>,
    /// Block-local struct cells whose value has been moved away. Only a
    /// block-local binding owns its frame; a top-level binding is shared state
    /// and can always be copied from.
    moved: HashSet<usize>,
    /// The target's own top-level `let` declarations, which are in scope everywhere in
    /// the target rather than in one block.
    base_scope: HashMap<String, Local>,
    /// Which complex values have to be able to grow.
    mutations: HashSet<String>,
    /// Which lists the program writes to, for the top-level bootstrap.
    written: HashSet<String>,
    /// The top-level `let` cells this target initializes after the green flag.
    bootstrap: Vec<rasm::Stmt>,
    /// The memory-manager helpers this target needs.
    helpers: HashSet<(Helper, Space)>,
    /// The `_vms` cell a value-producing helper writes its answer into.
    out_fixed: Option<usize>,
    /// The `_heap` cell a value-producing helper writes its answer into.
    out_heap: Option<usize>,
    /// Statements a returning call hoisted above the statement being lowered.
    pre: Vec<rasm::Stmt>,
    /// The return cell of each value-returning function in this target.
    ret_cells: HashMap<String, usize>,
    /// The base cell of each function's struct parameters, allocated on first use.
    param_frames: HashMap<String, usize>,
    /// How many expansions are open right now.
    macro_depth: usize,
    /// The macros whose definitions reach themselves, and a chain that says how.
    macro_cycles: HashMap<String, Vec<String>>,
    /// The function body currently being lowered, if any.
    fn_context: Option<FnContext>,
    /// The functions that reach themselves, and a call chain that says how.
    recursion: HashMap<String, Vec<String>>,
    /// Container names a currently open `for` loop is walking. Mutating one of
    /// them inside the body would invalidate the walk, so lowering rejects it.
    iterating: Vec<String>,
    /// How many loop bodies are currently open while lowering.
    loop_depth: usize,
    /// A `return` expression may move an outer binding because the function
    /// exits before another loop iteration can observe the move.
    allow_outer_move: bool,
    /// Which names each function or macro can write, directly or through a
    /// called function. A call inside a `for` body is refused when its effect
    /// reaches the container the loop is walking.
    fn_effects: HashMap<String, HashSet<String>>,
}

impl<'a> Unit<'a> {
    fn new(
        program: &'a Program,
        plan: &'a TargetPlan,
        globals: &'a Globals,
        memory: &'a mut Memory,
        prelude: &'a Prelude,
        mutations: HashSet<String>,
        written: HashSet<String>,
    ) -> Result<Self> {
        let mut unit = Unit {
            program,
            plan,
            globals,
            memory,
            macros: prelude.macros.clone(),
            consts: HashMap::new(),
            structs: HashMap::new(),
            locals: Vec::new(),
            funcs: HashMap::new(),
            costumes: Vec::new(),
            sounds: Vec::new(),
            warnings: Vec::new(),
            hygiene: 0,
            in_macro: false,
            pending: Vec::new(),
            emitted: HashSet::new(),
            scopes: Vec::new(),
            moved: HashSet::new(),
            base_scope: HashMap::new(),
            mutations,
            written,
            bootstrap: Vec::new(),
            helpers: HashSet::new(),
            out_fixed: None,
            out_heap: None,
            pre: Vec::new(),
            ret_cells: HashMap::new(),
            param_frames: HashMap::new(),
            macro_depth: 0,
            macro_cycles: HashMap::new(),
            fn_context: None,
            recursion: HashMap::new(),
            iterating: Vec::new(),
            loop_depth: 0,
            allow_outer_move: false,
            fn_effects: HashMap::new(),
        };
        unit.collect()?;
        unit.fn_effects = compute_fn_effects(plan, &unit.macros);
        unit.compute_recursion();
        unit.reject_recursive_returning_fns()?;
        unit.compute_macro_cycles();
        Ok(unit)
    }

    /// Register every name the target can see.
    fn collect(&mut self) -> Result<()> {
        let source = self.plan.main.source.clone();
        let items = items_of(&self.plan.main);
        let path = self.plan.main.path.clone();
        for item in &items {
            self.register(&path, &source, item, false)?;
        }
        for module in &self.plan.modules {
            let source = module.source.clone();
            let path = module.path.clone();
            for item in items_of(module) {
                if item.is_public() {
                    self.register(&path, &source, &item, true)?;
                }
            }
        }
        Ok(())
    }

    fn register(
        &mut self,
        path: &Path,
        source: &Rc<Source>,
        item: &Item,
        is_module: bool,
    ) -> Result<()> {
        match item {
            Item::Var(var) => {
                if let Some(error) = reserved(&var.name.name, var.name.span, source) {
                    return Err(error);
                }
                if var.public {
                    // Project-wide; `Globals` owns it and every target sees it.
                    return Ok(());
                }
                if self.globals.var(&var.name.name).is_some() {
                    return Err(Error::new(
                        source
                            .error(
                                var.name.span.pos,
                                format!(
                                    "`{}` would shadow a project-wide variable of the same name",
                                    var.name.name
                                ),
                            )
                            .note("top-level names share one namespace; a block-local `let` may shadow an outer binding, but two top-level declarations may not share a name"),
                    ));
                }
                if self.locals.iter().any(|v| v.name == var.name.name) {
                    return Err(Error::new(source.error(
                        var.name.span.pos,
                        format!("`{}` is declared twice", var.name.name),
                    )));
                }
                let is_stage = !is_module && self.plan.kind == ast::TargetKind::Stage;
                let storage = storage_of(var, source, is_stage, is_module)?;
                if let Some(ty) = var.ty {
                    if nested_container_ty(ty) {
                        let (handle, resets) = nested_container_decl(var, ty, source, self.memory)?;
                        let info = VarInfo {
                            name: var.name.name.clone(),
                            ty,
                            init: rasm::Literal::Str(String::new()),
                            items: Vec::new(),
                            is_list: true,
                            storage,
                            dynamic: true,
                            cell: handle,
                        };
                        self.bootstrap.extend(resets);
                        self.locals.push(info);
                        return Ok(());
                    }
                }
                let mut info = var_info(var, storage, source)?;
                if let Ty::Struct(id) = info.ty {
                    // A struct is a frame: `size` cells, the first of which is
                    // the binding's own cell.
                    let layout = self.struct_of(id, source, var.name.span)?;
                    let base = self.memory.alloc_fixed_cells(layout.size);
                    info.cell = base;
                    let resets =
                        self.init_struct(base, &layout, &var.init, source, var.name.span)?;
                    self.bootstrap.extend(resets);
                    self.base_scope.insert(
                        var.name.name.clone(),
                        Local {
                            addr: Addr::cell(base, Arena::Vms),
                            ty: info.ty,
                            access: Access::Own,
                            depth: 0,
                        },
                    );
                    for offset in 0..layout.size {
                        let cell = base + offset;
                        let value = self
                            .memory
                            .fixed_init
                            .get(cell - 1)
                            .and_then(Clone::clone)
                            .unwrap_or_else(|| rasm::Literal::Str(String::new()));
                        self.bootstrap
                            .push(cell_write(cell, literal_to_expr(&value)));
                    }
                } else if info.is_list {
                    if self.mutations.contains(&info.name) {
                        info.dynamic = true;
                        info.cell = self.memory.alloc_heap_complex(&info.items);
                    } else {
                        info.cell = self.memory.alloc_complex(&info.items);
                    }
                    let resets = list_reset_stmts(
                        info.cell,
                        info.dynamic,
                        &info.items,
                        self.written.contains(&info.name),
                    );
                    self.bootstrap.extend(resets);
                } else {
                    // A target-level scalar is a cell of the one arena. It is in
                    // scope for every script and every function body of the
                    // target, so it goes in the base scope.
                    let cell = self.memory.alloc_fixed();
                    self.memory.set_fixed_init(cell, info.init.clone());
                    info.cell = cell;
                    self.base_scope.insert(
                        var.name.name.clone(),
                        Local {
                            addr: Addr::cell(cell, Arena::Vms),
                            ty: info.ty,
                            access: Access::Own,
                            depth: 0,
                        },
                    );
                    self.bootstrap
                        .push(cell_write(cell, literal_to_expr(&info.init)));
                }
                self.locals.push(info);
            }
            Item::Const(decl) => {
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                if self.consts.contains_key(&decl.name.name) {
                    return Err(duplicate(source, &decl.name, "constant"));
                }
                self.consts
                    .insert(decl.name.name.clone(), decl.value.clone());
            }
            Item::Fn(decl) => {
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                if self.funcs.contains_key(&decl.name.name) {
                    return Err(duplicate(source, &decl.name, "function"));
                }
                if self
                    .macros
                    .get(&decl.name.name)
                    .is_some_and(|defs| defs.iter().any(|d| !matches!(d.origin, Origin::Prelude)))
                {
                    return Err(duplicate(source, &decl.name, "function"));
                }
                let mut params = Vec::with_capacity(decl.params.len());
                for param in &decl.params {
                    match param.ty {
                        Ty::Struct(_) | Ty::List(_) | Ty::Map(_, _) => {
                            // A frame is copied into the function's parameter
                            // cells by the caller; a list or map is one handle
                            // cell; neither is a Scratch input.
                        }
                        other => {
                            if param.mode != ast::ParamMode::Value {
                                return Err(Error::new(
                                    source
                                        .error(
                                            param.name.span.pos,
                                            format!(
                                                "`{}` is `{}`, which is Copy, so it is passed by value",
                                                param.name.name,
                                                other.name()
                                            ),
                                        )
                                        .span(param.name.span.len.max(1))
                                        .note("remove `&` or `&mut`: scalars and dropdown values are copied into the custom block"),
                                ));
                            }
                        }
                    }
                    let scratch = match param.ty {
                        Ty::Num => Some(Scalar::Num),
                        Ty::Str => Some(Scalar::Str),
                        Ty::Bool => Some(Scalar::Bool),
                        Ty::Menu(_) => Some(Scalar::Str),
                        Ty::Struct(_) | Ty::List(_) | Ty::Map(_, _) => None,
                    };
                    params.push(ParamInfo {
                        name: param.name.name.clone(),
                        ty: param.ty,
                        mode: param.mode,
                        scratch,
                    });
                }
                if let Some(tail) = &decl.tail {
                    if decl.ret.is_none() {
                        return Err(Error::new(
                            source
                                .error(
                                    tail.span().pos,
                                    format!(
                                        "`{}` ends with a value, but declares no return type",
                                        decl.name.name
                                    ),
                                )
                                .span(tail.span().len.max(1))
                                .note("write `-> num`, `-> str`, `-> bool` or a struct type after the parameter list")
                                .note("or make the tail a `return …;` statement and leave the function with no return type"),
                        ));
                    }
                }
                if decl.ret.is_some() && decl.tail.is_none() && !block_returns(&decl.body) {
                    return Err(Error::new(
                        source
                            .error(
                                decl.name.span.pos,
                                format!(
                                    "`{}` declares a return type, but its body can finish without returning a value",
                                    decl.name.name
                                ),
                            )
                            .span(decl.name.span.len.max(1))
                            .note("end the body with an expression, or make every path end in `return`"),
                    ));
                }
                self.funcs.insert(
                    decl.name.name.clone(),
                    Rc::new(FuncInfo {
                        name: decl.name.name.clone(),
                        params,
                        ret: decl.ret,
                        warp: decl.warp,
                        body: decl.body.clone(),
                        tail: decl.tail.clone(),
                        defined_at: decl.name.span,
                        source: source.clone(),
                    }),
                );
            }
            Item::Macro(decl) => {
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                let def = Rc::new(MacroDef::from_decl(decl, Origin::File(path.to_path_buf())));
                let overloads = self.macros.entry(decl.name.name.clone()).or_default();
                // A user definition shadows every prelude overload of that name.
                overloads.retain(|existing| !matches!(existing.origin, Origin::Prelude));
                if let Some(clash) = overloads.iter().find(|existing| existing.overlaps(&def)) {
                    let mut error = duplicate(source, &decl.name, "macro");
                    // `duplicate` has no room for the two signatures; add them
                    // as notes so the user can see which arities collide.
                    error = error
                        .note(format!("the new overload is {}", def.signature()))
                        .note(format!("the existing one is {}", clash.signature()));
                    return Err(error);
                }
                overloads.push(def);
            }
            Item::Struct(decl) => {
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                let info = self.layout_struct(decl, source)?;
                self.structs.insert(info.0, Rc::new(info.1));
            }
            Item::Watch(decl) => {
                return Err(Error::new(
                    source
                        .error(decl.span.pos, "`watch` is not part of raven 1.0")
                        .span(decl.span.len.max(1))
                        .note(
                            "raven programs own no Scratch variables; all state lives in the VMS",
                        ),
                ));
            }
            Item::Broadcast(_)
            | Item::Costume(_)
            | Item::Sound(_)
            | Item::Target(_)
            | Item::Script(_) => {}
        }
        Ok(())
    }

    /// Record which functions are recursive, and a chain through the cycle.
    ///
    /// A `_vms` cell belongs to a declaration site, not to a call, so a `let`
    /// inside a recursive `fn` would be one shared cell rather than storage per
    /// call. The graph is syntactic: a function calls another when a call statement
    /// or a call expression names it.
    fn compute_recursion(&mut self) {
        let callable: HashSet<String> = self.funcs.keys().cloned().collect();
        let mut edges: HashMap<String, Vec<String>> = HashMap::new();
        for (name, info) in &self.funcs {
            let mut calls = Vec::new();
            collect_calls_block(&info.body, &mut calls);
            if let Some(tail) = &info.tail {
                collect_calls_expr(tail, &mut calls);
            }
            calls.retain(|called| callable.contains(called));
            calls.sort();
            calls.dedup();
            edges.insert(name.clone(), calls);
        }
        let mut recursion = HashMap::new();
        for name in &callable {
            if let Some(chain) = cycle_through(&edges, name) {
                recursion.insert(name.clone(), chain);
            }
        }
        self.recursion = recursion;
    }

    /// A returning `fn` keeps its result in one fixed VMS cell. Recursion would
    /// let an inner call overwrite the value the outer call still has to return.
    ///
    /// A void `fn` that keeps everything in its parameters is a Scratch custom
    /// block call and may recurse; a `let` inside it is refused where it is
    /// lowered, because its VMS cell would be shared by every call.
    fn reject_recursive_returning_fns(&self) -> Result<()> {
        for (name, info) in &self.funcs {
            let frame_param = info.params.iter().find(|param| param.is_frame());
            if info.ret.is_none() && frame_param.is_none() {
                continue;
            }
            if let Some(chain) = self.recursion.get(name) {
                let what = if info.ret.is_some() {
                    "returns a value".to_string()
                } else {
                    format!(
                        "takes `{}` as a frame parameter",
                        frame_param.expect("a frame parameter was found").name
                    )
                };
                return Err(Error::new(
                    info.source
                        .error(
                            info.defined_at.pos,
                            format!("`{name}` is recursive and {what}"),
                        )
                        .span(info.defined_at.len.max(1))
                        .note(format!("the call cycle is {}", chain.join(" -> ")))
                        .note("a returning or struct-taking `fn` keeps its frame in `_vms` cells, shared by every call")
                        .note("pass the result through a parameter or top-level `let`, or write the repetition as a loop"),
                ));
            }
        }
        Ok(())
    }

    /// Record which macros reach themselves through their own definitions.
    ///
    /// The graph is syntactic, and only the definition counts: a call written in
    /// a macro body is a step of that expansion, while the same name arriving
    /// through a substituted argument belongs to the caller. That is exactly the
    /// difference between `macro a() { a(); }` — which never terminates — and a
    /// `for` inside a `for`, which does.
    fn compute_macro_cycles(&mut self) {
        let mut edges: HashMap<String, Vec<String>> = HashMap::new();
        for (name, overloads) in &self.macros {
            let mut calls = Vec::new();
            for def in overloads {
                match &def.body {
                    MacroBody::Stmts(stmts) => collect_calls_block(stmts, &mut calls),
                    MacroBody::Expr(expr) => collect_calls_expr(expr, &mut calls),
                }
            }
            calls.retain(|called| self.macros.contains_key(called));
            calls.sort();
            calls.dedup();
            edges.insert(name.clone(), calls);
        }
        let mut cycles = HashMap::new();
        for name in edges.keys() {
            if let Some(chain) = cycle_through(&edges, name) {
                cycles.insert(name.clone(), chain);
            }
        }
        self.macro_cycles = cycles;
    }

    // -- driver -------------------------------------------------------------

    fn run(&mut self) -> Result<rasm::File> {
        let source = self.plan.main.source.clone();
        let body = items_of(&self.plan.main);
        let mut out: Vec<rasm::Item> = Vec::new();

        // Costumes and sounds first: a script may mention either by name, and the
        // menu checker resolves a name written as a literal against what the
        // target declares, so the declarations have to be known before the body.
        for item in &body {
            match item {
                Item::Costume(decl) => {
                    self.push_costume(decl, &source, &mut out)?;
                }
                Item::Sound(decl) => {
                    self.push_sound(decl, &source, &mut out)?;
                }
                _ => {}
            }
        }

        // A module's costumes and sounds belong to the targets that use it:
        // the library declares the asset, the project wears it. Modules arrive
        // in `use` order with dependencies first, so the order is fixed.
        for module in &self.plan.modules {
            for item in items_of(module) {
                match item {
                    Item::Costume(decl) => {
                        self.push_costume(&decl, &module.source, &mut out)?;
                    }
                    Item::Sound(decl) => {
                        self.push_sound(&decl, &module.source, &mut out)?;
                    }
                    _ => {}
                }
            }
        }

        let mut scripts: Vec<rasm::Stmt> = Vec::new();
        for item in &body {
            if let Item::Script(script) = item {
                let stmt = self.script(script, &source)?;
                scripts.push(stmt);
            }
        }

        self.drain_functions(&mut out)?;

        // Every helper before the arena is declared, because a helper's own
        // temporaries are cells of that arena.
        let helpers = self.helper_items();

        for stmt in scripts {
            out.push(rasm::Item::Stmt(stmt));
        }

        // Declarations first: the one arena is project-wide and the stage
        // declares it, in `emit_globals`.
        let mut locals: Vec<rasm::Item> = Vec::new();
        locals.append(&mut out);
        locals.extend(helpers);
        out = locals;

        Ok(rasm::File {
            uses: Vec::new(),
            target: Some(rasm::TargetDecl {
                kind: if self.plan.kind == ast::TargetKind::Stage {
                    raven_asm::ast::TargetKind::Stage
                } else {
                    raven_asm::ast::TargetKind::Sprite
                },
                name: self.plan.name.clone(),
                pos: Pos::default(),
                items: out,
            }),
            items: Vec::new(),
        })
    }
}

/// Add the project-wide declarations, which only the stage file carries.
///
/// The one arena and its heap are declared here, once every target has been
/// compiled, with **one item per cell** carrying its starting value: Scratch
/// cannot grow a list by replacing into it, so a constant cell index only works
/// because the list is sized at load time.
fn emit_globals(globals: &Globals, memory: &Memory, file: &mut rasm::File) {
    let Some(target) = &mut file.target else {
        return;
    };
    let mut items: Vec<rasm::Item> = Vec::new();
    if memory.fixed > 0 {
        items.push(arena_item(VMS, memory.fixed, &memory.fixed_init));
    }
    if memory.heap > 0 {
        items.push(arena_item(HEAP, memory.heap, &memory.heap_init));
    }
    items.extend(globals.broadcasts.iter().map(|name| {
        rasm::Item::Broadcast(rasm::BroadcastDecl {
            name: name.clone(),
            pos: Pos::default(),
        })
    }));
    if let Some(boot) = &globals.boot_broadcast {
        items.push(rasm::Item::Broadcast(rasm::BroadcastDecl {
            name: boot.clone(),
            pos: Pos::default(),
        }));
    }
    items.append(&mut target.items);
    target.items = items;
}

/// One global arena list of `cells` items, each carrying its starting value.
fn arena_item(name: &str, cells: usize, cell_init: &[Option<rasm::Literal>]) -> rasm::Item {
    let init = (1..=cells)
        .map(|cell| {
            cell_init
                .get(cell - 1)
                .and_then(Clone::clone)
                .unwrap_or_else(|| rasm::Literal::Str(String::new()))
        })
        .collect();
    rasm::Item::List(rasm::ListDecl {
        global: true,
        visible: false,
        monitor: rasm::MonitorSpec::default(),
        name: name.to_string(),
        init,
        pos: Pos::default(),
    })
}

impl<'a> Unit<'a> {
    /// Where this target's complex values ended up, for `--debug`.
    ///
    /// A built project carries no names for them — that is the point — so a tool
    /// that has to read one (`examples/raven/chess/tools/check.mjs`, say) needs
    /// the cell and the list to read it from.
    fn layouts(&self) -> Vec<Layout> {
        let mut out = Vec::new();
        let mut record = |var: &VarInfo| {
            if !var.is_list {
                out.push(Layout {
                    target: self.plan.name.clone(),
                    name: var.name.clone(),
                    // A Scratch-storage scalar is a nameless thing no longer:
                    // its own name is the Scratch variable, and `handle` is 0
                    // because it is not a cell of any list.
                    list: if var.storage.is_scratch() {
                        var.name.clone()
                    } else {
                        VMS.to_string()
                    },
                    handle: if var.storage.is_scratch() || var.ty.is_place() {
                        0
                    } else {
                        var.cell
                    },
                    dynamic: false,
                    scalar: true,
                });
                return;
            }
            if var.storage.is_scratch() {
                out.push(Layout {
                    target: self.plan.name.clone(),
                    name: var.name.clone(),
                    list: var.name.clone(),
                    handle: 0,
                    dynamic: false,
                    scalar: false,
                });
                return;
            }
            let space = if var.dynamic {
                Space::Heap
            } else {
                Space::Fixed
            };
            out.push(Layout {
                target: self.plan.name.clone(),
                name: var.name.clone(),
                list: space.list().to_string(),
                handle: var.cell,
                dynamic: var.dynamic,
                scalar: false,
            });
        };
        for var in &self.locals {
            record(var);
        }
        for var in &self.globals.vars {
            record(var);
        }
        out
    }

    /// Emit every function reachable from the target's scripts, once.
    fn drain_functions(&mut self, out: &mut Vec<rasm::Item>) -> Result<()> {
        while let Some(name) = self.pending.pop() {
            if !self.emitted.insert(name.clone()) {
                continue;
            }
            let Some(info) = self.funcs.get(&name).cloned() else {
                continue;
            };
            let params = param_list(&info.params);
            let slots = self.param_slots(&info)?;
            let frame_base = self.param_frame_base(&name, &slots);
            let body = info.body.clone();
            let saved = self.fn_context.take();
            let (ret, cell) = match info.ret {
                Some(Ty::Struct(id)) => {
                    let layout = self.struct_of(id, &info.source, info.defined_at)?;
                    (
                        Some(Ty::Struct(id)),
                        self.ret_base_for(&info.name, layout.size),
                    )
                }
                Some(other) => (Some(other), self.ret_cell_for(&info.name)),
                None => (None, 0),
            };
            self.fn_context = Some(FnContext {
                name: info.name.clone(),
                span: info.defined_at,
                ret,
                cell,
            });
            // The tail expression belongs to the body's block scope, so lower
            // it before the bindings introduced by the body go away.
            self.scopes.push(ScopeFrame::default());
            let built: Result<Vec<rasm::Stmt>> = (|| {
                for slot in &slots {
                    let Some(offset) = slot.offset else {
                        continue;
                    };
                    let access = match slot.param.mode {
                        ast::ParamMode::Value => Access::Own,
                        ast::ParamMode::Shared => Access::Shared,
                        ast::ParamMode::Mutable => Access::Mutable,
                    };
                    self.bind_with_access(
                        &slot.param.name,
                        Addr::cell(frame_base + offset, Arena::Vms),
                        slot.param.ty,
                        access,
                    );
                }
                let mut statements = self.stmts(&body, &info.source, &info.params)?;
                if let Some(tail) = &info.tail {
                    match ret {
                        Some(Ty::Struct(id)) => {
                            let mut writes = self.struct_into(
                                tail,
                                Ty::Struct(id),
                                cell,
                                &info.source,
                                &info.params,
                            )?;
                            let hoisted = std::mem::take(&mut self.pre);
                            statements.extend(hoisted);
                            statements.append(&mut writes);
                            statements.extend(self.drop_all_scopes());
                            statements.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                        }
                        Some(want) if want.is_list() || matches!(want, Ty::Map(..)) => {
                            let saved = self.allow_outer_move;
                            self.allow_outer_move = true;
                            let lowered =
                                self.lower_container_value(tail, want, &info.source, &info.params);
                            self.allow_outer_move = saved;
                            let value = lowered?;
                            expect(&value, want, "the returned value", &info.source)?;
                            let hoisted = std::mem::take(&mut self.pre);
                            statements.extend(hoisted);
                            statements.push(cell_write(cell, value.expr));
                            statements.extend(self.drop_all_scopes());
                            statements.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                        }
                        Some(want) => {
                            let value = self.expr(tail, &info.source, &info.params)?;
                            expect(&value, want, "the returned value", &info.source)?;
                            let hoisted = std::mem::take(&mut self.pre);
                            statements.extend(hoisted);
                            statements.push(cell_write(cell, value.expr));
                            statements.extend(self.drop_all_scopes());
                            statements.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                        }
                        None => {
                            return Err(Error::new(
                                info.source
                                    .error(tail.span().pos, "a tail expression needs a return type")
                                    .span(tail.span().len.max(1)),
                            ));
                        }
                    }
                } else if !matches!(body.last(), Some(Stmt::Return(_))) {
                    statements.extend(self.drop_all_scopes());
                }
                Ok(statements)
            })();
            self.scopes.pop();
            self.fn_context = saved;
            let statements = built?;
            out.push(rasm::Item::Proc(rasm::ProcDecl {
                name: info.name.clone(),
                params,
                warp: info.warp,
                body: statements,
                proccode: None,
                pos: Pos::default(),
            }));
        }
        Ok(())
    }

    /// The helpers the target needs, with their temporaries allocated.
    ///
    /// A helper's working cells are new cells of the one arena or heap; each
    /// target's copy gets its own, because every cell index in the project is
    /// unique.
    fn helper_items(&mut self) -> Vec<rasm::Item> {
        let mut needed: Vec<(Helper, Space)> = self.helpers.iter().copied().collect();
        needed.sort_by_key(|(kind, space)| (format!("{kind:?}"), format!("{space:?}")));
        let mut items = Vec::new();
        let meta = if needed.is_empty() {
            [0, 0]
        } else {
            self.memory.allocator_meta()
        };
        for (kind, space) in needed {
            let count = kind.temps();
            let base = match space {
                Space::Fixed => self.alloc_cells(count),
                Space::Heap => self.alloc_heap_cells(count),
            };
            let temps: Vec<usize> = (0..count).map(|index| base + index).collect();
            items.push(helper_proc(kind, space, &temps, meta));
        }
        items
    }

    /// Record the value a cell starts with.
    fn set_cell_init(&mut self, cell: usize, value: rasm::Literal) {
        self.memory.set_fixed_init(cell, value);
    }

    /// Hand out the next cell of the one arena. Cells are 1-based, as Scratch
    /// lists are.
    fn alloc_cell(&mut self) -> usize {
        self.memory.alloc_fixed()
    }

    /// Hand out `n` arena cells and return the first one, 1-based.
    fn alloc_cells(&mut self, n: usize) -> usize {
        self.memory.alloc_fixed_cells(n)
    }

    /// Lay a list or map out in the fixed arena and return its handle.
    fn alloc_complex(&mut self, items: &[rasm::Literal]) -> usize {
        self.memory.alloc_complex(items)
    }

    /// Lay a list or map out in the heap and return its handle.
    fn alloc_heap_complex(&mut self, items: &[rasm::Literal]) -> usize {
        self.memory.alloc_heap_complex(items)
    }

    /// Hand out `n` cells of the heap.
    fn alloc_heap_cells(&mut self, n: usize) -> usize {
        self.memory.alloc_heap(n)
    }

    /// Note that a helper is needed, and in which space.
    fn need_helper(&mut self, kind: Helper, space: Space) {
        // A helper that grows a run calls `reserve`; both have to be emitted.
        if matches!(kind, Helper::Push | Helper::Insert | Helper::Ensure) {
            self.helpers.insert((Helper::Reserve, space));
        }
        self.helpers.insert((kind, space));
    }

    /// Run a helper, as a statement.
    fn helper_stmt(
        &mut self,
        kind: Helper,
        handle: usize,
        space: Space,
        args: Vec<rasm::Expr>,
    ) -> rasm::Stmt {
        self.need_helper(kind, space);
        let mut all = vec![mk_num(handle.to_string())];
        all.extend(args);
        mk_stmt(helper_name(kind, space), all)
    }

    fn helper_stmt_handle(
        &mut self,
        kind: Helper,
        handle: rasm::Expr,
        space: Space,
        args: Vec<rasm::Expr>,
    ) -> rasm::Stmt {
        self.need_helper(kind, space);
        let mut all = vec![handle];
        all.extend(args);
        mk_stmt(helper_name(kind, space), all)
    }

    // -- the running script's stack ---------------------------------------

    /// A cell for the body being lowered. Every body cell is a VMS cell.
    fn alloc_body_cell(&mut self) -> usize {
        self.alloc_cell()
    }

    fn alloc_body_cells(&mut self, n: usize) -> usize {
        self.alloc_cells(n)
    }

    /// The arena a body's block-scoped cells live in.
    fn body_arena(&self) -> Arena {
        Arena::Vms
    }

    /// A fresh temporary cell, already holding `value`.
    ///
    /// It is one block, and the caller gets the address to read and rewrite.
    fn temp_cell(&mut self, value: rasm::Expr) -> (Addr, rasm::Stmt) {
        let addr = Addr::cell(self.alloc_body_cell(), self.body_arena());
        let init = addr.write(value);
        (addr, init)
    }

    /// The statement that gives a freshly allocated body cell its value.
    fn init_cell(&self, addr: &Addr, value: rasm::Expr) -> rasm::Stmt {
        addr.write(value)
    }

    // -- structs ----------------------------------------------------------

    /// Lay a `struct` out: one cell per scalar field, in declaration order.
    ///
    /// A field of struct type is a nested frame, so `size` is the sum of the
    /// fields' sizes and a field's offset is a constant the compiler decides.
    fn layout_struct(
        &self,
        decl: &ast::StructDecl,
        source: &Source,
    ) -> Result<(crate::ty::StructId, StructInfo)> {
        let id = crate::ty::intern_struct(&decl.name.name);
        let mut offset = 0;
        let mut fields: Vec<FieldInfo> = Vec::new();
        for field in &decl.fields {
            if fields.iter().any(|f| f.name == field.name.name) {
                return Err(duplicate(source, &field.name, "field"));
            }
            let size = self.frame_size(field.ty, source, field.name.span)?;
            if size > MAX_STRUCT_SIZE.saturating_sub(offset) {
                return Err(Error::new(
                    source
                        .error(
                            field.name.span.pos,
                            format!("`{}` makes this struct too large", decl.name.name),
                        )
                        .span(field.name.span.len.max(1))
                        .note(format!(
                            "a struct may occupy at most {MAX_STRUCT_SIZE} cells"
                        )),
                ));
            }
            fields.push(FieldInfo {
                name: field.name.name.clone(),
                ty: field.ty,
                offset,
            });
            offset += size;
        }
        Ok((
            id,
            StructInfo {
                name: decl.name.name.clone(),
                fields,
                size: offset,
            },
        ))
    }

    /// The layout of a declared struct.
    fn struct_of(
        &self,
        id: crate::ty::StructId,
        source: &Source,
        span: Span,
    ) -> Result<Rc<StructInfo>> {
        self.structs.get(&id).cloned().ok_or_else(|| {
            Error::new(
                source
                    .error(
                        span.pos,
                        format!("`{}` is not a declared struct", crate::ty::struct_name(id)),
                    )
                    .span(span.len.max(1))
                    .note("declare it with `struct Name { field: num, … }`"),
            )
        })
    }

    /// How many cells a value of `ty` occupies inside a frame.
    fn frame_size(&self, ty: Ty, source: &Source, span: Span) -> Result<usize> {
        match ty {
            Ty::Num | Ty::Str | Ty::Bool => Ok(1),
            Ty::Struct(id) => Ok(self.struct_of(id, source, span)?.size),
            Ty::List(_) | Ty::Map(..) => Ok(1),
            Ty::Menu(_) => Err(Error::new(
                source
                    .error(
                        span.pos,
                        format!("`{}` cannot be a struct field", ty.name()),
                    )
                    .span(span.len.max(1))
                    .note("a dropdown value belongs to a block call, not to a stored frame"),
            )),
        }
    }

    /// Write a struct declaration's starting values into its frame.
    ///
    /// A struct declaration starts life from literals, so its values can live
    /// in the arena list itself and cost no script.
    fn init_struct(
        &mut self,
        base: usize,
        layout: &StructInfo,
        init: &ast::Initializer,
        source: &Source,
        span: Span,
    ) -> Result<Vec<rasm::Stmt>> {
        let ast::Initializer::Fields(_, fields) = init else {
            return Err(Error::new(
                source
                    .error(
                        span.pos,
                        format!(
                            "`{}` is a struct, so it is built as `{} {{ field: value, … }}`",
                            layout.name, layout.name
                        ),
                    )
                    .span(span.len.max(1)),
            ));
        };
        let mut resets = Vec::new();
        for field in &layout.fields {
            let Some((_, value)) = fields.iter().find(|(name, _)| name.name == field.name) else {
                return Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("`{}` is missing its `{}` field", layout.name, field.name),
                        )
                        .span(span.len.max(1))
                        .note("every field of a struct starts with a value"),
                ));
            };
            self.init_field(base + field.offset, field, value, source, span, &mut resets)?;
        }
        for (name, _) in fields {
            if layout.field(&name.name).is_none() {
                return Err(Error::new(
                    source
                        .error(
                            name.span.pos,
                            format!("`{}` has no field `{}`", layout.name, name.name),
                        )
                        .span(name.span.len.max(1)),
                ));
            }
        }
        Ok(resets)
    }

    fn init_field(
        &mut self,
        cell: usize,
        field: &FieldInfo,
        value: &Expr,
        source: &Source,
        span: Span,
        resets: &mut Vec<rasm::Stmt>,
    ) -> Result<()> {
        if is_container_ty(field.ty) {
            let (handle, mut nested) = static_nested_expr(value, field.ty, source, self.memory)?;
            resets.append(&mut nested);
            self.set_cell_init(cell, rasm::Literal::Number(handle.to_string()));
            return Ok(());
        }
        let Ty::Struct(id) = field.ty else {
            let Some(literal) = literal_of(value) else {
                return Err(Error::new(
                    source
                        .error(value.span().pos, "a declaration starts from a literal")
                        .span(value.span().len.max(1))
                        .note("a computed starting value belongs in a script"),
                ));
            };
            if literal.ty() != field.ty {
                return Err(Error::new(
                    source
                        .error(
                            value.span().pos,
                            format!(
                                "`{}` is `{}`, but its value is `{}`",
                                field.name,
                                field.ty.name(),
                                literal.ty().name()
                            ),
                        )
                        .span(value.span().len.max(1)),
                ));
            }
            self.set_cell_init(cell, to_literal(&literal));
            return Ok(());
        };
        let layout = self.struct_of(id, source, span)?;
        let Expr::Struct { fields, .. } = value else {
            return Err(Error::new(
                source
                    .error(
                        value.span().pos,
                        format!("`{}` needs a struct literal", field.name),
                    )
                    .span(value.span().len.max(1)),
            ));
        };
        for sub in &layout.fields {
            let Some((_, sub_value)) = fields.iter().find(|(name, _)| name.name == sub.name) else {
                return Err(Error::new(
                    source
                        .error(
                            value.span().pos,
                            format!("`{}` is missing its `{}` field", layout.name, sub.name),
                        )
                        .span(value.span().len.max(1)),
                ));
            };
            self.init_field(cell + sub.offset, sub, sub_value, source, span, resets)?;
        }
        Ok(())
    }

    /// Write a struct *expression* into a fresh frame, as statements.
    ///
    /// This is what a `let p: Point = Point { … };` costs: one
    /// `data_replaceitemoflist` per field, and nothing else.
    fn build_struct(
        &mut self,
        layout: &StructInfo,
        fields: &[(Ident, Expr)],
        source: &Rc<Source>,
        params: &[ParamInfo],
        span: Span,
    ) -> Result<(usize, Vec<rasm::Stmt>)> {
        let arena = self.body_arena();
        let base = self.alloc_body_cells(layout.size);
        let mut out = Vec::new();
        let _ = arena;
        for field in &layout.fields {
            let Some((_, value)) = fields.iter().find(|(name, _)| name.name == field.name) else {
                return Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("`{}` is missing its `{}` field", layout.name, field.name),
                        )
                        .span(span.len.max(1)),
                ));
            };
            if matches!(field.ty, Ty::Struct(_)) {
                let writes =
                    self.struct_into(value, field.ty, base + field.offset, source, params)?;
                out.extend(writes);
                continue;
            }
            let mark = self.pre.len();
            let value = if field.ty.is_list() || matches!(field.ty, Ty::Map(..)) {
                self.lower_container_value(value, field.ty, source, params)?
            } else {
                let value = self.expr(value, source, params)?;
                expect(
                    &value,
                    field.ty,
                    &format!("the `{}` field", field.name),
                    source,
                )?;
                value
            };
            out.extend(self.pre.drain(mark..));
            out.push(Addr::cell(base + field.offset, arena).write(value.expr));
        }
        for (name, _) in fields {
            if layout.field(&name.name).is_none() {
                return Err(Error::new(
                    source
                        .error(
                            name.span.pos,
                            format!("`{}` has no field `{}`", layout.name, name.name),
                        )
                        .span(name.span.len.max(1)),
                ));
            }
        }
        let saved = std::mem::take(&mut self.pre);
        self.pre = saved;
        Ok((base, out))
    }
    /// The struct type an expression produces by calling an `fn`, if any.
    fn struct_return_of(&self, expr: &Expr) -> Option<Ty> {
        let Expr::Call(call) = expr else {
            return None;
        };
        if !call.callee.is_single() {
            return None;
        }
        self.funcs
            .get(&call.callee.last().name)
            .and_then(|info| info.ret)
    }

    /// Write a struct value into an existing frame at `base`.
    fn struct_into(
        &mut self,
        value: &Expr,
        want: Ty,
        base: usize,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let Ty::Struct(id) = want else {
            unreachable!("struct_into is only called for a struct type");
        };
        let layout = self.struct_of(id, source, value.span())?;
        match value {
            Expr::Struct {
                name,
                fields,
                span,
            } => {
                if name.name != layout.name {
                    return Err(Error::new(
                        source
                            .error(
                                name.span.pos,
                                format!(
                                    "expected a `{}`, found a `{}`",
                                    layout.name, name.name
                                ),
                            )
                            .span(name.span.len.max(1)),
                    ));
                }
                let (temp, mut writes) =
                    self.build_struct(&layout, fields, source, params, *span)?;
                writes.extend(self.copy_cells(temp, base, layout.size));
                Ok(writes)
            }
            Expr::Method {
                receiver,
                name,
                args,
                span: _,
            } if name.name == "clone" && args.is_empty() => {
                let (addr, ty) = self.place(receiver, source)?;
                if ty != want {
                    return Err(Error::new(
                        source
                            .error(
                                value.span().pos,
                                format!("expected a `{}`, found `{}`", layout.name, ty.name()),
                            )
                            .span(value.span().len.max(1)),
                    ));
                }
                self.clone_struct_into(addr.index(), &layout, base, source, value.span())
            }
            Expr::Name(_) | Expr::Field { .. } => {
                let owns = self.owns_heap(want);
                if owns {
                    let rooted = expr_root_name(value).unwrap_or("value").to_string();
                    if !matches!(value, Expr::Name(_)) {
                        return Err(Error::new(
                            source
                                .error(
                                    value.span().pos,
                                    format!("cannot move a struct with heap fields out of `{rooted}`"),
                                )
                                .span(value.span().len.max(1))
                                .note("copy the whole place with `.clone()` instead"),
                        ));
                    }
                    let local = self.place_root_local(value);
                    let Some(local) = local.filter(|local| local.access == Access::Own) else {
                        return Err(Error::new(
                            source
                                .error(
                                    value.span().pos,
                                    format!("cannot move out of `{rooted}`"),
                                )
                                .span(value.span().len.max(1))
                                .note("top-level state and borrowed references are shared; call `.clone()` to make an owned copy"),
                        ));
                    };
                    if !self.allow_outer_move && local.depth < self.loop_depth {
                        return Err(Error::new(
                            source
                                .error(
                                    value.span().pos,
                                    format!("`{rooted}` cannot be moved inside a loop because a later iteration could run again"),
                                )
                                .span(value.span().len.max(1))
                                .note("copy it with `.clone()` inside the loop, or move it after the loop"),
                        ));
                    }
                } else if let Some(local) = self.place_root_local(value) {
                    if local.access != Access::Own {
                        let name = expr_root_name(value).unwrap_or("value").to_string();
                        return Err(Error::new(
                            source
                                .error(
                                    value.span().pos,
                                    format!(
                                        "cannot move out of `{name}`, which is borrowed"
                                    ),
                                )
                                .span(value.span().len.max(1))
                                .note("a `&T` or `&mut T` parameter is borrowed, not owned")
                                .note(format!("call `{name}.clone()` to make an owned copy")),
                        ));
                    }
                }
                let moved = self.block_local_cell(value);
                let (addr, ty) = self.place(value, source)?;
                if ty != want {
                    return Err(Error::new(
                        source
                            .error(
                                value.span().pos,
                                format!(
                                    "expected a `{}`, found `{}`",
                                    layout.name,
                                    ty.name()
                                ),
                            )
                            .span(value.span().len.max(1)),
                    ));
                }
                let mut writes = self.copy_cells(addr.index(), base, layout.size);
                if let Some(cell) = moved {
                    // The frame that receives the struct now owns its heap
                    // fields; clear the source so a drop of this binding is a
                    // no-op instead of freeing a container through both cells.
                    for offset in 0..layout.size {
                        writes.push(cell_write(addr.index() + offset, mk_num("0")));
                    }
                    self.moved.insert(cell);
                }
                Ok(writes)
            }
            Expr::Call(call) if call.callee.is_single() => {
                let name = call.callee.last().name.clone();
                let Some(info) = self.funcs.get(&name).cloned() else {
                    return Err(Error::new(
                        source
                            .error(
                                value.span().pos,
                                format!("expected a `{}` value", layout.name),
                            )
                            .span(value.span().len.max(1))
                            .note("a struct is a place: write a struct literal, name a place of that type, or call an `fn` that returns it"),
                    ));
                };
                if info.ret != Some(want) {
                    return Err(Error::new(
                        source
                            .error(
                                value.span().pos,
                                format!(
                                    "expected a `{}`, but `{name}` returns `{}`",
                                    layout.name,
                                    info.ret.map(Ty::name).unwrap_or_else(|| "nothing".to_string())
                                ),
                            )
                            .span(value.span().len.max(1)),
                    ));
                }
                let mut stmts = self.fn_call_value(
                    &name,
                    &info,
                    &call.args,
                    call.span,
                    source,
                    params,
                )?;
                let from = self.ret_base_for(&name, layout.size);
                stmts.extend(self.copy_cells(from, base, layout.size));
                for offset in 0..layout.size {
                    stmts.push(cell_write(from + offset, mk_num("0")));
                }
                Ok(stmts)
            }
            _ => Err(Error::new(
                source
                    .error(
                        value.span().pos,
                        format!("expected a `{}` value", layout.name),
                    )
                    .span(value.span().len.max(1))
                    .note("a struct is a place: write a struct literal, name a place of that type, call an `fn` that returns it, or copy a place with `.clone()`"),
            )),
        }
    }

    /// Deep-copy a struct frame, cloning every container field.
    fn clone_struct_into(
        &mut self,
        from: usize,
        layout: &StructInfo,
        to: usize,
        source: &Rc<Source>,
        span: Span,
    ) -> Result<Vec<rasm::Stmt>> {
        let mut out = Vec::new();
        for field in &layout.fields {
            let src_cell = from + field.offset;
            let dst_cell = to + field.offset;
            match field.ty {
                Ty::Struct(id) => {
                    let sub = self.struct_of(id, source, span)?;
                    out.extend(self.clone_struct_into(src_cell, &sub, dst_cell, source, span)?);
                }
                ty if ty.is_list() || matches!(ty, Ty::Map(..)) => {
                    let src = Container::Dynamic {
                        handle: cell_read(src_cell),
                        space: Space::Heap,
                    };
                    let cloned = self.clone_container(&src, ty, span, source)?;
                    out.push(cell_write(dst_cell, cloned.expr));
                }
                _ => out.extend(self.copy_cells(src_cell, dst_cell, 1)),
            }
        }
        Ok(out)
    }

    /// The cell of a direct block-local name, if that is what `expr` is.
    ///
    /// A field path is never moved out of: copying one field leaves the
    /// aggregate usable. Only a whole block-local binding moves.
    fn block_local_cell(&self, expr: &Expr) -> Option<usize> {
        let Expr::Name(path) = expr else {
            return None;
        };
        if !path.is_single() {
            return None;
        }
        let name = &path.last().name;
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.names.get(name))
            .filter(|local| local.access == Access::Own)
            .map(|local| {
                let Addr::Cell { cell, .. } = local.addr;
                cell
            })
    }

    /// The local binding a place expression is rooted at, if it is one of this
    /// function's variables rather than a project-wide declaration.
    fn place_root_local(&self, expr: &Expr) -> Option<Local> {
        match expr {
            Expr::Name(path) if path.is_single() => self.lookup_scope(&path.last().name),
            Expr::Field { base, .. } => self.place_root_local(base),
            _ => None,
        }
    }

    /// Refuse a write through a shared reference parameter.
    fn reject_shared_write(&self, name: &str, span: Span, source: &Rc<Source>) -> Result<()> {
        if let Some(local) = self.lookup_scope(name) {
            if local.access == Access::Shared {
                return Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("`{name}` is behind a shared `&` reference, so it cannot be changed"),
                        )
                        .span(span.len.max(1))
                        .note("declare the parameter `&mut` to allow writes through it"),
                ));
            }
            if local.access == Access::Borrowed {
                return Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("`{name}` is borrowed from the container being walked, so it cannot be changed"),
                        )
                        .span(span.len.max(1))
                        .note("change the collection itself, or copy the element into an owned `let`"),
                ));
            }
        }
        Ok(())
    }

    /// The cell that holds a function's return value, allocated on first use.
    fn ret_cell_for(&mut self, name: &str) -> usize {
        if let Some(cell) = self.ret_cells.get(name) {
            return *cell;
        }
        let cell = self.alloc_cell();
        self.ret_cells.insert(name.to_string(), cell);
        cell
    }

    /// The base of a struct-returning `fn`'s return frame.
    fn ret_base_for(&mut self, name: &str, size: usize) -> usize {
        if let Some(base) = self.ret_cells.get(name) {
            return *base;
        }
        let base = self.alloc_cells(size);
        self.ret_cells.insert(name.to_string(), base);
        base
    }

    /// The parameter layout of a function: Scratch-carried Copy arguments and
    /// frame cells for struct parameters, in declaration order.
    fn param_slots(&self, info: &FuncInfo) -> Result<Vec<ParamSlot>> {
        let mut offset = 0;
        let mut slots = Vec::with_capacity(info.params.len());
        for param in &info.params {
            if param.is_frame() {
                let size = match param.ty {
                    Ty::Struct(id) => {
                        let layout = self.struct_of(id, &info.source, info.defined_at)?;
                        layout.size
                    }
                    Ty::List(_) | Ty::Map(_, _) => 1,
                    _ => unreachable!("is_frame means a struct, list or map type"),
                };
                slots.push(ParamSlot {
                    param: param.clone(),
                    offset: Some(offset),
                    size,
                });
                offset += size;
            } else {
                slots.push(ParamSlot {
                    param: param.clone(),
                    offset: None,
                    size: 0,
                });
            }
        }
        Ok(slots)
    }

    /// The base of a function's struct-parameter frame, allocated on first use.
    fn param_frame_base(&mut self, name: &str, slots: &[ParamSlot]) -> usize {
        let total: usize = slots.iter().map(|slot| slot.size).sum();
        if total == 0 {
            return 0;
        }
        if let Some(base) = self.param_frames.get(name) {
            return *base;
        }
        let base = self.alloc_cells(total);
        self.param_frames.insert(name.to_string(), base);
        base
    }

    /// Copy `count` consecutive VMS cells, field by field.
    fn copy_cells(&self, from: usize, to: usize, count: usize) -> Vec<rasm::Stmt> {
        let arena = self.body_arena();
        (0..count)
            .map(|idle| Addr::cell(to + idle, arena).write(Addr::cell(from + idle, arena).read()))
            .collect()
    }

    fn lookup_scope(&self, name: &str) -> Option<Local> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.names.get(name).cloned())
            .or_else(|| self.base_scope.get(name).cloned())
    }

    fn bind(&mut self, name: &str, addr: Addr, ty: Ty) {
        self.bind_with_access(name, addr, ty, Access::Own);
    }

    fn bind_with_access(&mut self, name: &str, addr: Addr, ty: Ty, access: Access) {
        let owns = access == Access::Own && self.owns_heap(ty);
        if let Some(scope) = self.scopes.last_mut() {
            let cell = match &addr {
                Addr::Cell { cell, .. } => *cell,
            };
            if owns {
                scope.drops.push(DropBinding {
                    cell,
                    addr: addr.clone(),
                    ty,
                });
            }
            scope.names.insert(
                name.to_string(),
                Local {
                    addr,
                    ty,
                    access,
                    depth: self.loop_depth,
                },
            );
        }
    }

    /// Whether an owned value of `ty` holds a heap object that must be freed.
    fn owns_heap(&self, ty: Ty) -> bool {
        self.owns_heap_inner(ty, &mut HashSet::new())
    }

    fn owns_heap_inner(&self, ty: Ty, seen: &mut HashSet<crate::ty::StructId>) -> bool {
        match ty {
            Ty::List(_) | Ty::Map(..) => true,
            Ty::Struct(id) => {
                if !seen.insert(id) {
                    return false;
                }
                self.structs.get(&id).is_some_and(|info| {
                    info.fields
                        .iter()
                        .any(|field| self.owns_heap_inner(field.ty, seen))
                })
            }
            _ => false,
        }
    }

    /// Free every owned binding still live in the open scopes, innermost
    /// first. Return marks the binding consumed and stops before the caller
    /// emits anything after the `control_stop`.
    fn drop_all_scopes(&mut self) -> Vec<rasm::Stmt> {
        let frames: Vec<ScopeFrame> = self
            .scopes
            .iter()
            .rev()
            .map(|scope| ScopeFrame {
                names: HashMap::new(),
                drops: scope.drops.clone(),
            })
            .collect();
        let mut out = Vec::new();
        for frame in frames {
            out.extend(self.drop_scope(frame));
        }
        out
    }

    /// Release the owned values of one scope in reverse binding order.
    ///
    /// A binding already marked moved had its cells cleared where it was moved
    /// out, so it has nothing left to release.
    fn drop_scope(&mut self, frame: ScopeFrame) -> Vec<rasm::Stmt> {
        let mut out = Vec::new();
        for binding in frame.drops.into_iter().rev() {
            if self.moved.contains(&binding.cell) {
                continue;
            }
            self.moved.insert(binding.cell);
            out.extend(self.drop_addr(&binding.addr, binding.ty));
            // A runtime drop is idempotent on a cleared cell: the guard in
            // `drop_container_handle` skips zero. Clearing here also keeps a
            // stale handle out of cells that outlive this scope.
            for offset in 0..self.ty_cells(binding.ty) {
                out.push(cell_write(binding.addr.index() + offset, mk_num("0")));
            }
        }
        out
    }

    fn ty_cells(&self, ty: Ty) -> usize {
        match ty {
            Ty::Struct(id) => self.structs.get(&id).map(|info| info.size).unwrap_or(0),
            _ => 1,
        }
    }

    fn drop_addr(&mut self, addr: &Addr, ty: Ty) -> Vec<rasm::Stmt> {
        match ty {
            Ty::List(_) | Ty::Map(..) => self.drop_container_handle(addr.read(), ty),
            Ty::Struct(id) => {
                let Some(info) = self.structs.get(&id).cloned() else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for field in info.fields.iter().rev() {
                    if self.owns_heap(field.ty) {
                        out.extend(self.drop_addr(&addr.offset(field.offset), field.ty));
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Free one heap container and, first, every heap child it owns.
    fn drop_container_handle(&mut self, handle: rasm::Expr, ty: Ty) -> Vec<rasm::Stmt> {
        let container = Container::Dynamic {
            handle: handle.clone(),
            space: Space::Heap,
        };
        let mut out = self.drop_children(&container, ty);
        out.push(self.helper_stmt_handle(Helper::Free, handle.clone(), Space::Heap, Vec::new()));
        // A moved or already-dropped cell holds 0. Reading a handle's header
        // through index 0 would reach an unrelated arena slot, so release only
        // a real handle.
        let guarded = vec![mk_block(
            "control_if",
            vec![op("operator_gt", handle, mk_num("0"))],
            out,
        )];
        guarded
    }

    /// Release one value stored in a container, when that value owns a heap
    /// container of its own. Scalars and inline structs have no handle to free.
    fn drop_element_handle(&mut self, handle: rasm::Expr, ty: Ty) -> Vec<rasm::Stmt> {
        if ty.is_list() || matches!(ty, Ty::Map(..)) {
            self.drop_container_handle(handle, ty)
        } else {
            Vec::new()
        }
    }

    /// Drop the heap children of a container, keeping the container itself.
    fn drop_children(&mut self, container: &Container, ty: Ty) -> Vec<rasm::Stmt> {
        let mut out = Vec::new();
        match ty {
            Ty::List(element)
                if (element.is_list() || matches!(element, Ty::Map(..)))
                    && self.owns_heap(*element) =>
            {
                let (index, init) = self.temp_cell(mk_num("1"));
                out.push(init);
                let child = self.drop_element_handle(container.read(index.read()), *element);
                let mut body = child;
                body.push(index.write(mk_call("operator_add", vec![index.read(), mk_num("1")])));
                out.push(mk_block(
                    "control_repeat_until",
                    vec![op("operator_gt", index.read(), container.length())],
                    body,
                ));
            }
            Ty::Map(key, value) if self.owns_heap(*key) || self.owns_heap(*value) => {
                let (index, init) = self.temp_cell(mk_num("1"));
                out.push(init);
                let mut body = Vec::new();
                if (key.is_list() || matches!(key, Ty::Map(..))) && self.owns_heap(*key) {
                    body.extend(self.drop_element_handle(container.read(index.read()), *key));
                }
                if (value.is_list() || matches!(value, Ty::Map(..))) && self.owns_heap(*value) {
                    let value_at = mk_call("operator_add", vec![index.read(), mk_num("1")]);
                    body.extend(self.drop_element_handle(container.read(value_at), *value));
                }
                body.push(index.write(mk_call("operator_add", vec![index.read(), mk_num("2")])));
                out.push(mk_block(
                    "control_repeat_until",
                    vec![op("operator_gt", index.read(), container.length())],
                    body,
                ));
            }
            _ => {}
        }
        out
    }

    /// A statement list that is a block: its `let`s die with the block.
    ///
    /// The cells are arena cells, which outlive the block on purpose — a
    /// function's frame is one that every call shares, and a script's `let`
    /// reuses the same cell on its next run.
    fn block_stmts(
        &mut self,
        stmts: &[Stmt],
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        self.scopes.push(ScopeFrame::default());
        let result = self.stmts(stmts, source, params);
        let frame = self.scopes.pop().expect("a block scope was just pushed");
        let mut out = result?;
        if !matches!(stmts.last(), Some(Stmt::Return(_))) {
            out.extend(self.drop_scope(frame));
        }
        Ok(out)
    }

    /// A `$name` that survived expansion has no value to stand for.
    fn reject_unsubstituted(&self, name: &str, span: Span, source: &Source) -> Result<()> {
        if name.starts_with('$') {
            return Err(Error::new(
                source
                    .error(
                        span.pos,
                        format!("`{name}` is a macro parameter with no value"),
                    )
                    .span(span.len.max(1))
                    .note(
                        "a `$name` is only meaningful where the macro that declares it supplies it",
                    ),
            ));
        }
        Ok(())
    }

    /// A name the target declares is a value, not a call — even when the
    /// standard library has a block of the same name.
    fn reject_value_call(&self, name: &str, span: Span, source: &Source) -> Result<()> {
        let is_value = self.lookup_scope(name).is_some()
            || self.consts.contains_key(name)
            || self.locals.iter().any(|v| v.name == name)
            || self.globals.var(name).is_some();
        if is_value {
            return Err(Error::new(
                source
                    .error(span.pos, format!("`{name}` is a value, not a call"))
                    .span(span.len.max(1))
                    .note("the target's own `let` and `const` come before a bare standard-library name; rename one of the two"),
            ));
        }
        Ok(())
    }

    /// A `let` inside a recursive `fn` has one cell, not one per call.
    ///
    /// A `_vms` cell belongs to a declaration site, so every level of the
    /// recursion would share it. Refuse rather than emit a project that reads
    /// the wrong value.
    fn reject_recursive_let(&self, span: Span, source: &Source) -> Result<()> {
        let Some(context) = &self.fn_context else {
            return Ok(());
        };
        let Some(chain) = self.recursion.get(&context.name) else {
            return Ok(());
        };
        // A `let` the macro expander wrote is not in the caller's file, so point
        // at the `fn` the user did write.
        let at = if self.in_macro { context.span } else { span };
        Err(Error::new(
            source
                .error(
                    at.pos,
                    format!(
                        "`{}` is recursive, so a `let` in its body has no storage of its own",
                        context.name
                    ),
                )
                .span(at.len.max(1))
                .note(format!("the cycle is {}", chain.join(" → ")))
                .note("a `_vms` cell is one cell shared by every call, not a stack frame")
                .note("pass the value as a parameter, keep it in a top-level `let`, or write the recursion without block-local storage"),
        ))
    }

    /// Asset paths are written relative to the emitted raven-asm project, which
    /// lives in `<output>/asm`, so `--emit-asm` produces a buildable tree.
    fn push_costume(
        &mut self,
        decl: &ast::CostumeDecl,
        source: &Source,
        out: &mut Vec<rasm::Item>,
    ) -> Result<()> {
        if self.costumes.iter().any(|name| name == &decl.name) {
            return Err(Error::new(source.error(
                decl.span.pos,
                format!("`{}` is declared as a costume more than once", decl.name),
            ))
            .note("asset names are target-wide: a typed dropdown resolves a costume by its name")
            .note("rename one of the costumes"));
        }
        let center = match &decl.center {
            Some((x, y)) => {
                let x = x.parse::<f64>().map_err(|_| {
                    Error::new(source.error(
                        decl.span.pos,
                        "the costume's rotation centre x is not a number",
                    ))
                })?;
                let y = y.parse::<f64>().map_err(|_| {
                    Error::new(source.error(
                        decl.span.pos,
                        "the costume's rotation centre y is not a number",
                    ))
                })?;
                Some((x, y))
            }
            None => None,
        };
        self.costumes.push(decl.name.clone());
        out.push(rasm::Item::Costume(rasm::CostumeDecl {
            name: decl.name.clone(),
            path: self.asset_path(&decl.path),
            center,
            bitmap_resolution: decl.bitmap_resolution,
            pos: decl.span.pos,
            path_pos: decl.path_span.pos,
        }));
        Ok(())
    }

    fn push_sound(
        &mut self,
        decl: &ast::SoundDecl,
        source: &Source,
        out: &mut Vec<rasm::Item>,
    ) -> Result<()> {
        if self.sounds.iter().any(|name| name == &decl.name) {
            return Err(Error::new(source.error(
                decl.span.pos,
                format!("`{}` is declared as a sound more than once", decl.name),
            ))
            .note("asset names are target-wide: a typed dropdown resolves a sound by its name")
            .note("rename one of the sounds"));
        }
        self.sounds.push(decl.name.clone());
        out.push(rasm::Item::Sound(rasm::SoundDecl {
            name: decl.name.clone(),
            path: self.asset_path(&decl.path),
            format: decl.format.clone(),
            rate: decl.rate,
            sample_count: decl.sample_count,
            pos: decl.span.pos,
            path_pos: decl.path_span.pos,
        }));
        Ok(())
    }

    fn asset_path(&self, path: &str) -> String {
        if Path::new(path).is_absolute() {
            return path.to_string();
        }
        let root = &self.program.root;
        let raw = self
            .program
            .manifest
            .project
            .output
            .as_deref()
            .unwrap_or(crate::identity::DEFAULT_OUTPUT_DIR);
        let joined = root.join(raw);
        let output = if raw.ends_with(".sb3") {
            joined
                .parent()
                .map_or_else(|| root.clone(), Path::to_path_buf)
        } else {
            joined
        };
        relative(&output.join("asm"), &root.join(path))
    }

    // -- scripts ----------------------------------------------------------

    fn script(&mut self, script: &ast::ScriptDecl, source: &Rc<Source>) -> Result<rasm::Stmt> {
        let mut opcode = match stdlib::BINDINGS
            .iter()
            .find(|row| matches!(row.binding, Binding::Hat(name) if name == script.hat.name.name))
        {
            Some(row) => row.opcode,
            None => {
                let hats: Vec<String> = stdlib::BINDINGS
                    .iter()
                    .filter_map(|row| match row.binding {
                        Binding::Hat(name) => Some(format!("`{name}`")),
                        _ => None,
                    })
                    .collect();
                return Err(Error::new(
                    source
                        .error(
                            script.hat.name.span.pos,
                            format!("there is no `{}` hat", script.hat.name.name),
                        )
                        .note(format!("the hats are {}", hats.join(", "))),
                ));
            }
        };
        let spec = catalog::block(opcode).expect("bound hats are catalog blocks");
        let mut args = self.arguments(spec, &script.hat.args, source, &[])?;
        if opcode == "event_whenflagclicked" {
            if let Some(boot) = &self.globals.boot_broadcast {
                opcode = "event_whenbroadcastreceived";
                args = vec![mk_str(boot.clone())];
            }
        }
        let mut hoisted = std::mem::take(&mut self.pre);
        let body = self.block_stmts(&script.body, source, &[])?;
        hoisted.extend(body);
        Ok(mk_block(opcode, args, hoisted))
    }

    // -- statements -------------------------------------------------------

    fn stmts(
        &mut self,
        stmts: &[Stmt],
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let mut out = Vec::new();
        for (index, stmt) in stmts.iter().enumerate() {
            // `return` is a `control_stop` on the custom block, and a
            // `control_stop` has no bottom notch: the block after it cannot be
            // attached to anything. raven-asm refuses that, so raven says so
            // first, where the user can see which statement it means.
            if matches!(stmt, Stmt::Return(_)) {
                if let Some(next) = stmts.get(index + 1) {
                    return Err(Error::new(
                        source
                            .error(
                                next.span().pos,
                                "this statement is unreachable: `return` already stopped the `fn`",
                            )
                            .span(next.span().len.max(1))
                            .note("`return` is a `control_stop` block, and nothing attaches below one")
                            .note("move this statement above the `return`, or delete it"),
                    ));
                }
            }
            out.extend(self.stmt(stmt, source, params)?);
        }
        Ok(out)
    }

    /// Lower one statement, with any returning call it hoisted above it.
    ///
    /// An `fn` call in expression position lowers to statements, so while an
    /// expression is lowered those statements collect in [`Unit::pre`]; this
    /// wrapper splices them in front of the statement that needed them, which is
    /// what keeps evaluation order left to right.
    fn stmt(
        &mut self,
        stmt: &Stmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let saved = std::mem::take(&mut self.pre);
        let inner = self.stmt_inner(stmt, source, params)?;
        let hoisted = std::mem::take(&mut self.pre);
        let mut out = saved;
        out.extend(hoisted);
        out.extend(inner);
        Ok(out)
    }

    fn stmt_inner(
        &mut self,
        stmt: &Stmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        match stmt {
            Stmt::Let(decl) => {
                self.reject_unsubstituted(&decl.name.name, decl.name.span, source)?;
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                self.reject_recursive_let(decl.name.span, source)?;
                // `let p: Point = Point { … };` makes a frame rather than
                // writing one cell: a struct is a place, not a value.
                if let Expr::Struct { name, fields, span } = &decl.value {
                    let id = crate::ty::intern_struct(&name.name);
                    let layout = self.struct_of(id, source, name.span)?;
                    if let Some(want) = decl.ty {
                        if want != Ty::Struct(id) {
                            return Err(Error::new(
                                source
                                    .error(
                                        decl.name.span.pos,
                                        format!(
                                            "`{}` is declared `{}`, but the value is a `{}`",
                                            decl.name.name,
                                            want.name(),
                                            layout.name
                                        ),
                                    )
                                    .span(decl.name.span.len.max(1)),
                            ));
                        }
                    }
                    let (base, writes) =
                        self.build_struct(&layout, fields, source, params, *span)?;
                    self.bind(
                        &decl.name.name,
                        Addr::cell(base, self.body_arena()),
                        Ty::Struct(id),
                    );
                    self.moved.remove(&base);
                    return Ok(writes);
                }
                let inferred = match decl.ty {
                    Some(ty) => Some(ty),
                    None => {
                        if let Some(ty) = self.struct_return_of(&decl.value) {
                            Some(ty)
                        } else {
                            match &decl.value {
                                Expr::Name(path) if path.is_single() => {
                                    let name = &path.last().name;
                                    if let Some(param) = params.iter().find(|p| &p.name == name) {
                                        Some(param.ty)
                                    } else {
                                        match self.place(&decl.value, source) {
                                            Ok((_, ty)) if matches!(ty, Ty::Struct(_)) => Some(ty),
                                            _ => None,
                                        }
                                    }
                                }
                                Expr::Field { .. } => match self.place(&decl.value, source) {
                                    Ok((_, ty)) if matches!(ty, Ty::Struct(_)) => Some(ty),
                                    _ => None,
                                },
                                Expr::Method {
                                    receiver,
                                    name,
                                    args,
                                    ..
                                } if name.name == "clone" && args.is_empty() => {
                                    match self.place(receiver, source) {
                                        Ok((_, ty)) if matches!(ty, Ty::Struct(_)) => Some(ty),
                                        _ => None,
                                    }
                                }
                                _ => None,
                            }
                        }
                    }
                };
                if let Some(Ty::Struct(id)) = inferred {
                    let layout = self.struct_of(id, source, decl.name.span)?;
                    if let Some(want) = decl.ty {
                        if want != Ty::Struct(id) {
                            return Err(Error::new(
                                source
                                    .error(
                                        decl.name.span.pos,
                                        format!(
                                            "`{}` is declared `{}`, but the value is a `{}`",
                                            decl.name.name,
                                            want.name(),
                                            layout.name
                                        ),
                                    )
                                    .span(decl.name.span.len.max(1)),
                            ));
                        }
                    }
                    let base = self.alloc_body_cells(layout.size);
                    let writes =
                        self.struct_into(&decl.value, Ty::Struct(id), base, source, params)?;
                    self.bind(
                        &decl.name.name,
                        Addr::cell(base, Arena::Vms),
                        Ty::Struct(id),
                    );
                    self.moved.remove(&base);
                    return Ok(writes);
                }
                let container_ty = match decl.ty {
                    Some(ty) if ty.is_list() || matches!(ty, Ty::Map(..)) => Some(ty),
                    None => self.infer_container_ty(&decl.value),
                    _ => None,
                };
                if let Some(want) = container_ty {
                    let value = self.lower_container_value(&decl.value, want, source, params)?;
                    let addr = Addr::cell(self.alloc_body_cell(), self.body_arena());
                    self.bind(&decl.name.name, addr.clone(), want);
                    return Ok(vec![self.init_cell(&addr, value.expr)]);
                }
                let value = self.expr(&decl.value, source, params)?;
                let ty = match decl.ty {
                    Some(want) => {
                        expect(&value, want, &format!("`{}`", decl.name.name), source)?;
                        want
                    }
                    None => value.ty,
                };
                if !ty.is_value() {
                    return Err(Error::new(
                        source
                            .error(
                                decl.name.span.pos,
                                format!(
                                    "`{}` is a `{}`, which is not a value",
                                    decl.name.name,
                                    ty.name()
                                ),
                            )
                            .span(decl.name.span.len.max(1))
                    .note("a container or struct is a place; declare it with `let`, or build it here"),
                    ));
                }
                let addr = Addr::cell(self.alloc_body_cell(), self.body_arena());
                self.bind(&decl.name.name, addr.clone(), ty);
                Ok(vec![self.init_cell(&addr, value.expr)])
            }
            Stmt::Assign(assign) => {
                let target_ty = self.lvalue_ty(&assign.target);
                if let Some(want) = target_ty {
                    if want.is_list() || matches!(want, Ty::Map(..)) {
                        return self.assign_container(
                            &assign.target,
                            want,
                            &assign.value,
                            source,
                            params,
                        );
                    }
                }
                let value = self.expr(&assign.value, source, params)?;
                self.assign_place(&assign.target, value, source, params)
            }
            Stmt::CompoundAssign(assign) => {
                let value = self.expr(&assign.value, source, params)?;
                expect(
                    &value,
                    Ty::Num,
                    &format!("the right of `{}`", compound_spelling(assign.op)),
                    source,
                )?;
                let opcode = assign
                    .op
                    .opcode()
                    .expect("a compound assignment is one of `+ - * / %`");
                self.compound_place(&assign.target, opcode, value.expr, source, params)
            }
            Stmt::Method(stmt) => self.method_stmt(stmt, source, params),
            Stmt::Return(ret) => {
                let Some(context) = self.fn_context.clone() else {
                    return Err(Error::new(
                        source
                            .error(ret.span.pos, "`return` is only allowed inside an `fn` body")
                            .span(ret.span.len.max(1))
                            .note("a script runs to its end; there is nothing to return from"),
                    ));
                };
                let Some(expr) = &ret.value else {
                    if context.ret.is_some() {
                        return Err(Error::new(
                            source
                                .error(
                                    ret.span.pos,
                                    "this `fn` returns a value, so `return` needs one",
                                )
                                .span(ret.span.len.max(1))
                                .note("write `return value;`, or end the body with the value"),
                        ));
                    }
                    let mut out = self.drop_all_scopes();
                    out.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                    return Ok(out);
                };
                let Some(want) = context.ret else {
                    return Err(Error::new(
                        source
                            .error(ret.span.pos, "this `fn` does not return a value")
                            .span(ret.span.len.max(1))
                            .note("declare it `-> ty`, or write a bare `return;`"),
                    ));
                };
                let saved = self.allow_outer_move;
                self.allow_outer_move = true;
                let lowered = (|| -> Result<Vec<rasm::Stmt>> {
                    if let Ty::Struct(id) = want {
                        let mut writes =
                            self.struct_into(expr, Ty::Struct(id), context.cell, source, params)?;
                        writes.extend(self.drop_all_scopes());
                        writes.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                        return Ok(writes);
                    }
                    if want.is_list() || matches!(want, Ty::Map(..)) {
                        let value = self.lower_container_value(expr, want, source, params)?;
                        expect(&value, want, "the returned value", source)?;
                        let hoisted = std::mem::take(&mut self.pre);
                        let mut out = hoisted;
                        out.push(cell_write(context.cell, value.expr));
                        out.extend(self.drop_all_scopes());
                        out.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                        return Ok(out);
                    }
                    let value = self.expr(expr, source, params)?;
                    expect(&value, want, "the returned value", source)?;
                    let mut out = vec![cell_write(context.cell, value.expr)];
                    out.extend(self.drop_all_scopes());
                    out.push(mk_stmt("control_stop", vec![mk_str("this script")]));
                    Ok(out)
                })();
                self.allow_outer_move = saved;
                lowered
            }
            Stmt::Call(call) => self.call_statement(call, source, params),
            Stmt::If(if_stmt) => {
                let cond = self.expr(&if_stmt.cond, source, params)?;
                expect(&cond, Ty::Bool, "an `if` condition", source)?;
                let mut head = std::mem::take(&mut self.pre);
                let before = self.moved.clone();
                let then_branch = self.block_stmts(&if_stmt.then_branch, source, params)?;
                let then_after = self.moved.clone();
                let then_diverges = block_diverges(&if_stmt.then_branch);
                match &if_stmt.else_branch {
                    Some(else_branch) => {
                        self.moved = before.clone();
                        let else_body = self.block_stmts(else_branch, source, params)?;
                        let else_after = self.moved.clone();
                        let else_diverges = block_diverges(else_branch);
                        // A branch that returns cannot reach the code after the
                        // `if`. Among the branches that can, a value moved on
                        // any one of them is moved before the join.
                        self.moved = match (then_diverges, else_diverges) {
                            (false, false) => then_after.union(&else_after).copied().collect(),
                            (false, true) => then_after,
                            (true, false) => else_after,
                            (true, true) => then_after.union(&else_after).copied().collect(),
                        };
                        head.push(mk_block_else(
                            "control_if_else",
                            vec![cond.expr],
                            then_branch,
                            else_body,
                        ));
                    }
                    None => {
                        self.moved = if then_diverges {
                            before
                        } else {
                            then_after.union(&before).copied().collect()
                        };
                        head.push(mk_block("control_if", vec![cond.expr], then_branch));
                    }
                }
                Ok(head)
            }
            Stmt::Loop(loop_stmt) => {
                // A condition that needed statements of its own — a
                // value-returning `fn` call, a map `get` — is evaluated by
                // running them. They must run again for every test, or the loop
                // would test the first answer forever, so the hoisted statements
                // are repeated at the end of the body.
                let mut retest: Vec<rasm::Stmt> = Vec::new();
                let (opcode, args, mut head) = match &loop_stmt.kind {
                    ast::LoopKind::Repeat(times) => {
                        let times = self.expr(times, source, params)?;
                        expect(&times, Ty::Num, "a `repeat` count", source)?;
                        (
                            "control_repeat",
                            vec![times.expr],
                            std::mem::take(&mut self.pre),
                        )
                    }
                    ast::LoopKind::RepeatUntil(cond) => {
                        let cond = self.expr(cond, source, params)?;
                        expect(&cond, Ty::Bool, "a `repeat_until` condition", source)?;
                        let head = std::mem::take(&mut self.pre);
                        if !head.is_empty() {
                            retest = head.clone();
                        }
                        ("control_repeat_until", vec![cond.expr], head)
                    }
                    ast::LoopKind::Forever => {
                        ("control_forever", Vec::new(), std::mem::take(&mut self.pre))
                    }
                };
                let before = self.moved.clone();
                self.loop_depth += 1;
                let lowered = self.block_stmts(&loop_stmt.body, source, params);
                self.loop_depth -= 1;
                let mut body = lowered?;
                self.moved = before;
                body.extend(retest);
                head.push(mk_block(opcode, args, body));
                Ok(head)
            }
            Stmt::For(loop_stmt) => self.for_statement(loop_stmt, source, params),
            Stmt::Match(match_stmt) => self.match_statement(match_stmt, source, params),
            Stmt::Macro(call) => {
                let (expansion, _) = self.expand(call, source, params)?;
                match expansion {
                    Expansion::Stmts(stmts) => self.lower_macro_stmts(&stmts, source, params),
                    Expansion::Expr(_) => Err(Error::new(
                        source
                            .error(
                                call.span.pos,
                                format!("`{}` produces a value, not a statement", call.name.name),
                            )
                            .note("use it where a value is expected"),
                    )),
                }
            }
            Stmt::Param(ident) => Err(Error::new(source.error(
                ident.span.pos,
                format!("`${}` is only meaningful inside a macro", ident.name),
            ))),
            Stmt::Var(decl) => {
                self.reject_unsubstituted(&decl.name.name, decl.name.span, source)?;
                if let Some(error) = reserved(&decl.name.name, decl.name.span, source) {
                    return Err(error);
                }
                if !self.in_macro {
                    return Err(Error::new(
                        source
                            .error(
                                decl.name.span.pos,
                                format!("`{}` is declared inside a body", decl.name.name),
                            )
                            .note("Scratch variables belong to a target: declare a top-level `let` beside the other declarations")
                            .note("a declaration inside a body is a block-scoped `let`")
                            .note(format!("a block-scoped value is a `let {} = …;`", decl.name.name)),
                    ));
                }
                // Declaring a variable that already exists is not an error here:
                // it is how a macro asserts that its counter is available.
                if self.locals.iter().any(|v| v.name == decl.name.name)
                    || self.globals.var(&decl.name.name).is_some()
                {
                    return Ok(Vec::new());
                }
                let mut info = var_info(decl, Storage::Vms, source)?;
                if info.is_list {
                    if self.mutations.contains(&info.name) {
                        info.dynamic = true;
                        info.cell = self.alloc_heap_complex(&info.items);
                    } else {
                        info.cell = self.alloc_complex(&info.items);
                    }
                    self.locals.push(info);
                    return Ok(Vec::new());
                }
                // A macro's scalar temporary is one cell, exactly like a `let`,
                // and the declaration writes its starting value into it.
                let ast::Initializer::Value(expr) = &decl.init else {
                    return Err(Error::new(source.error(
                        decl.name.span.pos,
                        format!("`{}` needs one starting value", decl.name.name),
                    )));
                };
                let Some(literal) = literal_of(expr) else {
                    return Err(Error::new(source.error(
                        decl.name.span.pos,
                        format!("`{}` needs one starting value", decl.name.name),
                    )));
                };
                let ty = info.ty;
                if literal.ty() != ty {
                    return Err(Error::new(
                        source
                            .error(
                                decl.name.span.pos,
                                format!(
                                    "`{}` is declared `{}`, but its value is `{}`",
                                    decl.name.name,
                                    ty.name(),
                                    literal.ty().name()
                                ),
                            )
                            .span(decl.name.span.len),
                    ));
                }
                let addr = Addr::cell(self.alloc_body_cell(), self.body_arena());
                self.bind(&decl.name.name, addr.clone(), ty);
                Ok(vec![self.init_cell(&addr, literal_expr(&literal))])
            }
        }
    }

    /// Lower a `match`.
    ///
    /// Cost: one `control_if_else` per pattern arm, the first of which carries
    /// the fallback body as its `else`. When there is more than one arm and the
    /// subject is not duplicable — a variable or a list read, not a literal or
    /// arithmetic over literals — the subject is first copied into one fresh
    /// `_vms` cell, so it is read once and every arm compares against the copy.
    /// That is one extra `data_replaceitemoflist` block. A pure subject, or a
    /// single-arm `match`, needs neither the cell nor the block.
    fn match_statement(
        &mut self,
        match_stmt: &ast::MatchStmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        // A wildcard is the fallback, so nothing may follow it.
        if let Some(position) = match_stmt.arms.iter().position(|arm| arm.pattern.is_none()) {
            if position + 1 != match_stmt.arms.len() {
                let arm = &match_stmt.arms[position];
                return Err(Error::new(
                    source
                        .error(arm.span.pos, "the `_` arm must be last")
                        .span(arm.span.len.max(1))
                        .note("`_` matches anything, so an arm after it can never run"),
                ));
            }
        }
        // Raising a returning call in the subject happens before this point.
        let subject = self.expr(&match_stmt.subject, source, params)?;
        let mut head = std::mem::take(&mut self.pre);
        let needs_cell =
            match_stmt.arms.len() > 1 && !self.purity_of(&match_stmt.subject).may_be_duplicated();
        let compare = if needs_cell {
            let (addr, init) = self.temp_cell(subject.expr);
            head.push(init);
            addr.read()
        } else {
            subject.expr
        };
        // The last wildcard arm, if any, becomes the final `else`.
        let mut arms: Vec<&ast::MatchArm> = match_stmt.arms.iter().collect();
        let fallback = if arms.last().is_some_and(|arm| arm.pattern.is_none()) {
            Some(arms.pop().expect("checked"))
        } else {
            None
        };
        let mut arm_states: Vec<HashSet<usize>> = Vec::new();
        let mut tail: Vec<rasm::Stmt> = match &fallback {
            Some(arm) => {
                let before = self.moved.clone();
                let body = self.block_stmts(&arm.body, source, params)?;
                let after = self.moved.clone();
                self.moved = before;
                if !block_diverges(&arm.body) {
                    arm_states.push(after);
                }
                body
            }
            None => {
                arm_states.push(self.moved.clone());
                Vec::new()
            }
        };
        for arm in arms.into_iter().rev() {
            let Some(pattern) = arm.pattern.as_ref() else {
                continue;
            };
            let value = self.pattern_value(pattern, source)?;
            let pattern_ty = value.ty();
            if pattern_ty != subject.ty
                && !(matches!(pattern_ty, Ty::Num | Ty::Str)
                    && matches!(subject.ty, Ty::Num | Ty::Str))
            {
                return Err(Error::new(
                    source
                        .error(
                            pattern.span().pos,
                            format!(
                                "this arm matches {}, but the subject is `{}`",
                                value.describe(),
                                subject.ty.name()
                            ),
                        )
                        .span(pattern.span().len),
                ));
            }
            let before = self.moved.clone();
            let body = self.block_stmts(&arm.body, source, params)?;
            let after = self.moved.clone();
            self.moved = before;
            if !block_diverges(&arm.body) {
                arm_states.push(after);
            }
            let test = mk_call(
                "operator_equals",
                vec![compare.clone(), literal_expr(&value)],
            );
            tail = vec![mk_block_else("control_if_else", vec![test], body, tail)];
        }
        self.moved = arm_states
            .into_iter()
            .reduce(|state, arm| state.union(&arm).copied().collect())
            .unwrap_or_else(|| self.moved.clone());
        head.extend(tail);
        Ok(head)
    }

    /// The literal a `match` pattern stands for, resolving a `const` name.
    fn pattern_value(&self, pattern: &ast::Pattern, source: &Source) -> Result<ast::Literal> {
        match pattern {
            ast::Pattern::Literal(literal) => Ok(literal.clone()),
            ast::Pattern::Name(path) => {
                let name = path.last().name.clone();
                if path.is_single() {
                    if let Some(literal) = self.consts.get(&name) {
                        return Ok(literal.clone());
                    }
                }
                Err(Error::new(
                    source
                        .error(
                            path.span.pos,
                            format!("there is no constant `{}`", path.display()),
                        )
                        .span(path.span.len.max(1))
                        .note("a `match` pattern is a literal or a `const`"),
                ))
            }
        }
    }

    fn call_statement(
        &mut self,
        call: &ast::CallStmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let single = call.callee.is_single();

        // A macro or `fn` in statement position. A macro that takes a `block`
        // parameter is written with the block after the call, exactly as the
        // body-taking blocks are.
        if single
            && self.macros.contains_key(&call.callee.last().name)
            && !self.funcs.contains_key(&call.callee.last().name)
        {
            let name = &call.callee.last().name;
            return Err(Error::new(
                source
                    .error(
                        call.callee.span.pos,
                        format!("macros are called with `!`: write `{name}!(…)`"),
                    )
                    .span(call.callee.span.len)
                    .note("the bare `name(…)` call syntax is reserved for functions and standard blocks"),
            ));
        }

        // A call to one of the target's functions.
        if single {
            let name = call.callee.last().name.clone();
            self.reject_unsubstituted(&name, call.callee.span, source)?;
            if let Some(info) = self.funcs.get(&name).cloned() {
                if call.body.is_some() {
                    return Err(Error::new(source.error(
                        call.body_span.pos,
                        format!("`{name}` is a function and takes no `{{ … }}` body"),
                    )));
                }
                self.reject_iterated_call(&name, call.span, source)?;
                let mut setup =
                    self.fn_call_value(&name, &info, &call.args, call.span, source, params)?;
                // A call in statement position discards its result. Owning
                // results own heap storage, so release that storage here as a
                // `let` binding would at the end of its scope. Scalars and
                // inline structs have nothing to release.
                match info.ret {
                    Some(ret) if ret.is_list() || matches!(ret, Ty::Map(..)) => {
                        let cell = self.ret_cell_for(&name);
                        setup.extend(self.drop_container_handle(cell_read(cell), ret));
                    }
                    Some(ret @ Ty::Struct(_)) if self.owns_heap(ret) => {
                        let size = self.frame_size(ret, source, call.span)?;
                        let base = self.ret_base_for(&name, size);
                        setup.extend(self.drop_addr(&Addr::cell(base, Arena::Vms), ret));
                    }
                    _ => {}
                }
                return Ok(setup);
            }
            self.reject_value_call(&name, call.callee.span, source)?;
        }

        // A standard-library or body-taking block, qualified or by its unique
        // bare name.
        let Some((module, name)) = self.resolve_std(&call.callee, source)? else {
            return Err(Error::new(
                source
                    .error(
                        call.callee.span.pos,
                        format!("cannot find `{}`", call.callee.display()),
                    )
                    .span(call.callee.span.len)
                    .note(
                        "a statement is a function call, a standard-library call, or an assignment",
                    ),
            ));
        };
        let Some(opcode) = stdlib::opcode_for(&module, &name) else {
            return Err(Error::new(
                source
                    .error(
                        call.callee.span.pos,
                        format!("there is no `{module}::{name}`"),
                    )
                    .span(call.callee.span.len),
            ));
        };
        let spec = catalog::block(opcode).expect("bound opcodes are catalog blocks");
        let binding = stdlib::binding(opcode).expect("bound opcodes have a binding");
        if let Some(why) = binding.forbidden() {
            return Err(forbidden_block(source, &call.callee, &module, &name, why));
        }
        if spec.stability == catalog::Stability::Extended {
            return Err(extended_block(source, &call.callee, &module, &name));
        }
        let args = self.arguments(spec, &call.args, source, params)?;
        if binding.takes_body() {
            let Some(body) = &call.body else {
                return Err(Error::new(
                    source
                        .error(
                            call.span.pos,
                            format!("`{module}::{name}` takes a `{{ … }}` body"),
                        )
                        .note(format!("write `{module}::{name}(…) {{ … }}`")),
                ));
            };
            let mut head = std::mem::take(&mut self.pre);
            let body = self.block_stmts(body, source, params)?;
            head.push(mk_block(opcode, args, body));
            return Ok(head);
        }
        if let Some(body) = &call.body {
            let _ = body;
            return Err(Error::new(source.error(
                call.body_span.pos,
                format!("`{module}::{name}` takes no body"),
            )));
        }
        if binding.result().is_some() {
            return Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!("`{module}::{name}` produces a value"),
                    )
                    .note("use it where a value is expected, not as a statement"),
            ));
        }
        Ok(vec![mk_stmt(opcode, args)])
    }

    // An `fn` call statement; the caller ignores any result.
    fn fn_call_value(
        &mut self,
        name: &str,
        info: &FuncInfo,
        call_args: &[Expr],
        span: Span,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let slots = self.param_slots(info)?;
        if call_args.len() != slots.len() {
            let expected: Vec<(String, Ty)> = slots
                .iter()
                .map(|slot| (slot.param.name.clone(), slot.param.ty))
                .collect();
            return Err(arity_error(name, &expected, call_args, span, source));
        }
        self.check_call_borrows(&slots, call_args, source)?;
        let frame_base = self.param_frame_base(name, &slots);
        let has_frames = slots.iter().any(|slot| slot.offset.is_some());
        let last_frame = slots.iter().rposition(|slot| slot.offset.is_some());
        let mut setup: Vec<rasm::Stmt> = Vec::new();
        let mut operands: Vec<rasm::Expr> = Vec::new();
        let mut copy_back: Vec<(usize, usize, usize)> = Vec::new();
        let mut copy_back_containers: Vec<(rasm::Expr, Container, Ty)> = Vec::new();
        let mut borrowed_temps: Vec<rasm::Expr> = Vec::new();
        for (index, (slot, arg)) in slots.iter().zip(call_args).enumerate() {
            if let Some(offset) = slot.offset {
                let target = frame_base + offset;
                let mark = self.pre.len();
                let writes = if slot.param.mode == ast::ParamMode::Value {
                    if matches!(slot.param.ty, Ty::Struct(_)) {
                        self.struct_into(arg, slot.param.ty, target, source, params)?
                    } else {
                        let (handle, _) =
                            self.container_arg(arg, slot.param.ty, source, params, true)?;
                        vec![cell_write(target, handle)]
                    }
                } else {
                    if matches!(slot.param.ty, Ty::Struct(_)) {
                        self.borrow_into(arg, slot.param.ty, target, source)?
                    } else {
                        let (handle, fixed) =
                            self.container_arg(arg, slot.param.ty, source, params, false)?;
                        if let Some(container) = fixed {
                            if slot.param.mode != ast::ParamMode::Shared {
                                copy_back_containers.push((
                                    handle.clone(),
                                    container,
                                    slot.param.ty,
                                ));
                            }
                            borrowed_temps.push(handle.clone());
                        }
                        vec![cell_write(target, handle)]
                    }
                };
                let late = self.pre.split_off(mark);
                setup.extend(late);
                setup.extend(writes);
                if slot.param.mode == ast::ParamMode::Mutable {
                    if let Ok((addr, _)) = self.place(arg, source) {
                        copy_back.push((target, addr.index(), slot.size));
                    }
                }
            } else {
                let mark = self.pre.len();
                let value = self.expr(arg, source, params)?;
                expect(
                    &value,
                    slot.param.ty,
                    &format!("`{}`", slot.param.name),
                    source,
                )?;
                let late = self.pre.split_off(mark);
                setup.extend(late);
                if has_frames && last_frame.is_some_and(|last| index < last) {
                    let (temp, init) = self.temp_cell(value.expr);
                    setup.push(init);
                    operands.push(temp.read());
                } else {
                    operands.push(value.expr);
                }
            }
        }
        if !self.emitted.contains(name) && !self.pending.iter().any(|pending| pending == name) {
            self.pending.push(name.to_string());
        }
        setup.push(mk_stmt(name, operands));
        for (from, to, count) in copy_back {
            setup.extend(self.copy_cells(from, to, count));
        }
        for (handle, original, ty) in copy_back_containers {
            self.container_copy_back(&handle, &original, ty, &mut setup);
        }
        for handle in borrowed_temps {
            setup.push(self.helper_stmt_handle(Helper::Free, handle, Space::Heap, Vec::new()));
        }
        Ok(setup)
    }

    /// An argument handle for a list or map parameter, materializing a static
    /// arena container into a heap copy because helpers address heap cells.
    /// Returns the arena container when a mutable copy-back is needed.
    fn container_arg(
        &mut self,
        arg: &Expr,
        want: Ty,
        source: &Rc<Source>,
        params: &[ParamInfo],
        consume: bool,
    ) -> Result<(rasm::Expr, Option<Container>)> {
        let (container, ty) = if consume {
            let lowered = self.lower_container_value(arg, want, source, params)?;
            (
                Container::Dynamic {
                    handle: lowered.expr,
                    space: Space::Heap,
                },
                want,
            )
        } else {
            self.container_value(arg, source, params)?
        };
        if ty != want {
            return Err(Error::new(
                source
                    .error(
                        arg.span().pos,
                        format!("expected `{}`, found `{}`", want.name(), ty.name()),
                    )
                    .span(arg.span().len.max(1)),
            ));
        }
        match container {
            Container::Dynamic { handle, .. } => Ok((handle, None)),
            Container::Vms {
                handle,
                space: Space::Heap,
            } => Ok((mk_num(handle.to_string()), None)),
            Container::Vms {
                handle,
                space: Space::Fixed,
            } => {
                let nested_children = match want {
                    Ty::List(element) => self.owns_heap(*element),
                    Ty::Map(key, value) => self.owns_heap(*key) || self.owns_heap(*value),
                    _ => false,
                };
                if nested_children {
                    return Err(Error::new(
                        source
                            .error(
                                arg.span().pos,
                                "a top-level container with nested containers cannot be borrowed",
                            )
                            .span(arg.span().len.max(1))
                            .note("its elements are shared roots, so a borrowed copy would alias their owners")
                            .note("make an owned block-local clone with `.clone()` and pass that"),
                    ));
                }
                let original = Container::Vms {
                    handle,
                    space: Space::Fixed,
                };
                let fresh = self.fresh_container();
                let copy = Container::Dynamic {
                    handle: fresh.clone(),
                    space: Space::Heap,
                };
                let (length, length_init) = self.temp_cell(original.length());
                let (cursor, cursor_init) = self.temp_cell(mk_num("1"));
                let body = vec![
                    self.container_push(&copy, original.read(cursor.read())),
                    cursor.write(mk_call("operator_add", vec![cursor.read(), mk_num("1")])),
                ];
                let done = mk_call("operator_gt", vec![cursor.read(), length.read()]);
                self.pre.push(length_init);
                self.pre.push(cursor_init);
                self.pre
                    .push(mk_block("control_repeat_until", vec![done], body));
                Ok((fresh, Some(original)))
            }
            Container::Scratch(name) => Err(Error::new(source.error(
                arg.span().pos,
                format!("`{name}` is a Scratch list and cannot be passed as a container"),
            ))),
        }
    }

    /// Copy a mutable heap container back into a static arena container.
    fn container_copy_back(
        &mut self,
        handle: &rasm::Expr,
        original: &Container,
        ty: Ty,
        out: &mut Vec<rasm::Stmt>,
    ) {
        let source = Container::Dynamic {
            handle: handle.clone(),
            space: Space::Heap,
        };
        out.extend(self.drop_children(original, ty));
        out.push(self.container_clear(original));
        let (length, length_init) = self.temp_cell(source.length());
        let (cursor, cursor_init) = self.temp_cell(mk_num("1"));
        let body = vec![
            self.container_push(original, source.read(cursor.read())),
            cursor.write(mk_call("operator_add", vec![cursor.read(), mk_num("1")])),
        ];
        let done = mk_call("operator_gt", vec![cursor.read(), length.read()]);
        out.push(length_init);
        out.push(cursor_init);
        out.push(mk_block("control_repeat_until", vec![done], body));
    }

    /// Copy a borrowed argument into the callee frame without moving it.
    ///
    /// `&T` and `&mut T` parameters receive a copy of the caller's cells; the
    /// borrow checker has already checked the place and the conflict rules.
    fn borrow_into(
        &mut self,
        value: &Expr,
        want: Ty,
        base: usize,
        source: &Rc<Source>,
    ) -> Result<Vec<rasm::Stmt>> {
        let Ty::Struct(id) = want else {
            unreachable!("borrow_into is only called for a struct type");
        };
        let layout = self.struct_of(id, source, value.span())?;
        let (addr, ty) = self.place(value, source)?;
        if ty != want {
            return Err(Error::new(
                source
                    .error(
                        value.span().pos,
                        format!("expected a `{}`, found `{}`", layout.name, ty.name()),
                    )
                    .span(value.span().len.max(1)),
            ));
        }
        Ok(self.copy_cells(addr.index(), base, layout.size))
    }

    /// Check the borrows a call makes over its struct arguments.
    ///
    /// The check is deliberately conservative and whole-root: two arguments
    /// that reach the same variable conflict even if they name different
    /// fields. Borrows live only for the call, so a conflict is completely
    /// decided here.
    fn check_call_borrows(
        &self,
        slots: &[ParamSlot],
        call_args: &[Expr],
        source: &Rc<Source>,
    ) -> Result<()> {
        #[derive(Default)]
        struct State {
            shared: usize,
            mutable: bool,
            moved: bool,
        }
        let mut states: HashMap<usize, State> = HashMap::new();
        for (slot, arg) in slots.iter().zip(call_args) {
            if !slot.param.is_frame() {
                continue;
            }
            let mode = slot.param.mode;
            let root_name = expr_root_name(arg).map(str::to_string);
            if mode != ast::ParamMode::Value {
                let Some(root_name) = root_name.clone() else {
                    return Err(Error::new(
                        source
                            .error(
                                arg.span().pos,
                                format!(
                                    "this argument is passed by `{}` reference, so it must name a place",
                                    match mode {
                                        ast::ParamMode::Shared => "&",
                                        ast::ParamMode::Mutable => "&mut",
                                        ast::ParamMode::Value => "value",
                                    }
                                ),
                            )
                            .span(arg.span().len.max(1))
                            .note("pass a variable or one of its fields"),
                    ));
                };
                if self.place_root_local(arg).is_none()
                    && self.globals.var(&root_name).is_none()
                    && !self.locals.iter().any(|var| var.name == root_name)
                {
                    return Err(Error::new(
                        source
                            .error(
                                arg.span().pos,
                                format!("`{root_name}` is not a place that can be borrowed"),
                            )
                            .span(arg.span().len.max(1)),
                    ));
                }
            }
            let Some(root_name) = root_name else {
                continue;
            };
            let Some(local) = self.place_root_local(arg) else {
                continue;
            };
            let Addr::Cell {
                cell: root_cell, ..
            } = local.addr;
            let direct = matches!(arg, Expr::Name(path) if path.is_single());
            let state = states.entry(root_cell).or_default();
            match mode {
                ast::ParamMode::Value => {
                    if direct && local.access != Access::Own {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!("cannot move out of `{root_name}`, which is borrowed"),
                                )
                                .span(arg.span().len.max(1))
                                .note("call `.clone()` to make an owned copy"),
                        ));
                    }
                    if direct
                        && self
                            .scopes
                            .iter()
                            .rev()
                            .any(|scope| scope.names.contains_key(&root_name))
                    {
                        if state.moved {
                            return Err(Error::new(
                                source
                                    .error(
                                        arg.span().pos,
                                        format!(
                                            "`{root_name}` is moved more than once in this call"
                                        ),
                                    )
                                    .span(arg.span().len.max(1)),
                            ));
                        }
                        if state.mutable || state.shared > 0 {
                            return Err(Error::new(
                                source
                                    .error(
                                        arg.span().pos,
                                        format!("cannot move `{root_name}` because it is borrowed"),
                                    )
                                    .span(arg.span().len.max(1)),
                            ));
                        }
                        state.moved = true;
                    }
                }
                ast::ParamMode::Shared => {
                    if state.moved {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!("cannot borrow `{root_name}` because it was moved"),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    if state.mutable {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!(
                                        "cannot borrow `{root_name}` as immutable because it is also borrowed as mutable"
                                    ),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    state.shared += 1;
                }
                ast::ParamMode::Mutable => {
                    if local.access == Access::Shared {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!(
                                        "cannot borrow `{root_name}` as mutable because it is behind a shared `&` reference"
                                    ),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    if state.moved {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!("cannot borrow `{root_name}` as mutable because it was moved"),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    if state.mutable {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!("cannot borrow `{root_name}` as mutable more than once at a time"),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    if state.shared > 0 {
                        return Err(Error::new(
                            source
                                .error(
                                    arg.span().pos,
                                    format!(
                                        "cannot borrow `{root_name}` as mutable because it is also borrowed as immutable"
                                    ),
                                )
                                .span(arg.span().len.max(1)),
                        ));
                    }
                    state.mutable = true;
                }
            }
        }
        Ok(())
    }

    // -- expressions ------------------------------------------------------

    fn expr(&mut self, expr: &Expr, source: &Rc<Source>, params: &[ParamInfo]) -> Result<Typed> {
        match expr {
            Expr::Number { text, span } => Ok(Typed {
                expr: mk_num(text.clone()),
                ty: Ty::Num,
                span: *span,
            }),
            Expr::Str { text, span } => Ok(Typed {
                expr: mk_str(text.clone()),
                ty: Ty::Str,
                span: *span,
            }),
            Expr::Bool { value, span } => Ok(Typed {
                expr: bool_literal(*value),
                ty: Ty::Bool,
                span: *span,
            }),
            Expr::Name(path) => self.name(path, source, params),
            Expr::Call(call) => self.call_expr(call, source, params),
            Expr::Index { list, index, span } => {
                let (container, base) = self.container_value(list, source, params)?;
                let Ty::List(element) = base else {
                    return Err(Error::new(
                        source
                            .error(span.pos, format!("`{}` is a map", describe_expr(list)))
                            .span(span.len.max(1))
                            .note("a map is read with `name.get(key)`"),
                    ));
                };
                let index = self.expr(index, source, params)?;
                expect(&index, Ty::Num, "a list index", source)?;
                let index = self.scratch_index(index.expr);
                if !element.is_value() {
                    return Err(no_value_for(source, *span, &describe_expr(list), *element));
                }
                Ok(Typed {
                    expr: read_bool(*element, container.read(index)),
                    ty: *element,
                    span: *span,
                })
            }
            Expr::Field { name, span, .. } => {
                let (addr, ty) = self.place(expr, source)?;
                if !ty.is_scalar() {
                    return Err(no_value_for(source, *span, &name.name, ty));
                }
                Ok(Typed {
                    expr: read_bool(ty, addr.read()),
                    ty,
                    span: *span,
                })
            }
            Expr::Method {
                receiver,
                name,
                args,
                span: _,
            } => self.method_expr(expr, receiver, name, args, source, params),
            Expr::Struct { name, span, .. } => Err(Error::new(
                source
                    .error(
                        span.pos,
                        format!(
                            "`{}` is a struct, which is a place and not a value",
                            name.name
                        ),
                    )
                    .span(span.len.max(1))
                    .note("build it in a `let` declaration: `let p: Point = Point { … };`"),
            )),
            Expr::List { .. } | Expr::Map { .. } => {
                let Some(ty) = self.infer_container_ty(expr) else {
                    return Err(Error::new(
                        source
                            .error(expr.span().pos, "a list literal needs a known element type")
                            .span(expr.span().len.max(1))
                            .note("write a type, such as `let xs: list<num> = [];`"),
                    ));
                };
                self.lower_container_value(expr, ty, source, params)
            }
            Expr::Unary { op, operand, span } => {
                let operand = self.expr(operand, source, params)?;
                match op {
                    ast::UnOp::Not => {
                        expect(&operand, Ty::Bool, "`!`", source)?;
                        Ok(Typed {
                            expr: mk_call("operator_not", vec![operand.expr]),
                            ty: Ty::Bool,
                            span: *span,
                        })
                    }
                    ast::UnOp::Neg => {
                        expect(&operand, Ty::Num, "unary `-`", source)?;
                        Ok(Typed {
                            expr: mk_call("operator_subtract", vec![mk_num("0"), operand.expr]),
                            ty: Ty::Num,
                            span: *span,
                        })
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, span } => {
                self.binary(*op, lhs, rhs, *span, source, params)
            }
            Expr::Interpolated { parts, span } => self.interpolated(parts, *span, source, params),
            Expr::Macro(call) => {
                let (expansion, def) = self.expand(call, source, params)?;
                match expansion {
                    Expansion::Expr(expr) => {
                        let typed = self.lower_macro_expr(&expr, source, params)?;
                        self.check_result(&def, &typed, call.span, source)?;
                        Ok(typed)
                    }
                    Expansion::Stmts(_) => Err(Error::new(
                        source
                            .error(
                                call.span.pos,
                                format!("`{}` produces statements, not a value", call.name.name),
                            )
                            .note("use it as a statement"),
                    )),
                }
            }
            Expr::Param(ident) => Err(Error::new(source.error(
                ident.span.pos,
                format!("`${}` is only meaningful inside a macro", ident.name),
            ))),
        }
    }

    fn name(
        &mut self,
        path: &ast::Path,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let span = path.span;
        if path.segments.len() == 2 {
            let prefix = &path.segments[0].name;
            if let Some(canonical) = menu::canonical_type_name(prefix) {
                let variant = &path.last().name;
                let value = self.typed_variant(canonical, variant, path.last().span, source)?;
                return Ok(Typed {
                    expr: mk_str(value),
                    ty: Ty::Menu(canonical),
                    span,
                });
            }
        }
        if !path.is_single() {
            return Err(Error::new(
                source
                    .error(span.pos, format!("`{}` is not a value", path.display()))
                    .span(span.len)
                    .note("only menu values have a `Type::Variant` spelling"),
            ));
        }
        let name = path.last().name.clone();
        self.reject_unsubstituted(&name, span, source)?;
        if let Some(binding) = self.lookup_scope(&name) {
            if binding.ty.is_list() {
                return Err(Error::new(
                    source
                        .error(span.pos, format!("`{name}` is a list"))
                        .span(span.len)
                        .note("a list is not a value; read an item with `name[i]`, or use a method such as `name.len()`"),
                ));
            }
            if binding.ty.is_place() {
                return Err(no_value_for(source, span, &name, binding.ty));
            }
            return Ok(Typed {
                expr: read_bool(binding.ty, binding.addr.read()),
                ty: binding.ty,
                span,
            });
        }
        if let Some(literal) = self.consts.get(&name).cloned() {
            return Ok(Typed {
                expr: literal_expr(&literal),
                ty: literal.ty(),
                span,
            });
        }
        if let Some(param) = params.iter().find(|p| p.name == name) {
            if let Some(kind) = param.scratch {
                return Ok(Typed {
                    expr: mk_call(kind.argument_reporter(), vec![mk_str(name.clone())]),
                    ty: param.ty,
                    span,
                });
            }
        }
        let local = self
            .locals
            .iter()
            .find(|v| v.name == name)
            .map(|v| (v.ty, v.is_list));
        let global = self.globals.var(&name).map(|v| (v.ty, v.is_list));
        let Some((ty, is_list)) = local.or(global) else {
            return Err(self.unknown_name(&name, span, source));
        };
        if is_list {
            return Err(Error::new(
                source
                    .error(span.pos, format!("`{name}` is a list"))
                    .span(span.len)
                    .note("a list is not a value; read an item with `name[i]`, or use a method such as `name.len()`"),
            ));
        }
        // A project-wide scalar: a cell of the one arena, or the Scratch variable
        // a decorator asked for.
        if let Some((addr, ty)) = self.globals.scalar_addr(&name) {
            return Ok(Typed {
                expr: read_bool(ty, addr.read()),
                ty,
                span,
            });
        }
        // A target-level `var` is in the base scope, so a scalar that is not
        // project-wide is always found by `lookup_scope` above.
        match self.locals.iter().find(|v| v.name == name) {
            Some(var) => Ok(Typed {
                expr: read_bool(ty, var.addr().read()),
                ty,
                span,
            }),
            None => Err(self.unknown_name(&name, span, source)),
        }
    }

    fn unknown_name(&self, name: &str, span: Span, source: &Source) -> Error {
        let mut error = Error::new(
            source
                .error(span.pos, format!("cannot find `{name}`"))
                .span(span.len),
        );
        let candidates: Vec<&str> = self
            .locals
            .iter()
            .map(|v| v.name.as_str())
            .chain(self.globals.vars.iter().map(|v| v.name.as_str()))
            .chain(self.consts.keys().map(String::as_str))
            .collect();
        if let Some(best) = closest(name, &candidates) {
            error = error.note(format!("did you mean `{best}`?"));
        }
        error.note("a name must be declared before it is used")
    }

    /// `num(x)` and `str(x)`: a conversion between `num` and `str` that emits no
    /// block, because the target is untyped either way. Anything else — a
    /// `bool`, a list — has no single meaning and is refused.
    fn convert(
        &mut self,
        to: &str,
        call: &ast::CallExpr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let want = if to == "num" { Ty::Num } else { Ty::Str };
        let [arg] = call.args.as_slice() else {
            return Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!(
                            "`{to}(…)` takes one argument, but {} were given",
                            call.args.len()
                        ),
                    )
                    .note("it retypes one value; it does not parse or format"),
            ));
        };
        let value = self.expr(arg, source, params)?;
        match value.ty {
            Ty::Num | Ty::Str => Ok(Typed {
                expr: value.expr,
                ty: want,
                span: call.span,
            }),
            found => Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!("`{to}(…)` cannot convert `{}`", found.name()),
                    )
                    .span(call.span.len.max(1))
                    .note("the two free conversions are `num(x)` and `str(x)`, between `num` and `str`")
                    .note("there is no `bool(x)`: write the comparison you meant"),
            )),
        }
    }

    fn call_expr(
        &mut self,
        call: &ast::CallExpr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        if call.callee.segments.len() == 2 && call.callee.last().name == "from" {
            let prefix = &call.callee.segments[0].name;
            if let Some(canonical) = menu::canonical_type_name(prefix) {
                return self.menu_from(canonical, call, source, params);
            }
        }
        if call.callee.is_single() {
            let name = call.callee.last().name.clone();
            // `num(x)` and `str(x)`, the two free conversions. They are spelled
            // with a type keyword, so this cannot collide with a user item.
            if name == "num" || name == "str" {
                return self.convert(&name, call, source, params);
            }
            self.reject_unsubstituted(&name, call.callee.span, source)?;
            if self.macros.contains_key(&name) && !self.funcs.contains_key(&name) {
                return Err(Error::new(
                    source
                        .error(
                            call.callee.span.pos,
                            format!("macros are called with `!`: write `{name}!(…)`"),
                        )
                        .span(call.callee.span.len)
                        .note("the bare `name(…)` call syntax is reserved for functions and standard blocks"),
                ));
            }
            if let Some(info) = self.funcs.get(&name).cloned() {
                let Some(ret) = info.ret else {
                    return Err(Error::new(
                        source
                            .error(
                                call.span.pos,
                                format!("`{name}` is an `fn` that returns no value"),
                            )
                            .span(call.callee.span.len)
                            .note("call it as a statement when you need its effect"),
                    ));
                };
                if matches!(ret, Ty::Struct(_)) {
                    return Err(Error::new(
                        source
                            .error(
                                call.span.pos,
                                format!("`{name}` returns a `{}` place, not a value", ret.name()),
                            )
                            .span(call.callee.span.len)
                            .note(format!("bind it with `let p: {} = {name}(…);`", ret.name()))
                            .note("or return it from another `fn`"),
                    ));
                }
                self.reject_iterated_call(&name, call.span, source)?;
                // The call runs first; its return value is copied into a fresh
                // cell so a second call to the same function cannot overwrite it.
                let stmts =
                    self.fn_call_value(&name, &info, &call.args, call.span, source, params)?;
                let ret_cell = self.ret_cell_for(&name);
                let (temp, init) = self.temp_cell(cell_read(ret_cell));
                let mut stmts = stmts;
                stmts.push(init);
                self.pre.extend(stmts);
                return Ok(Typed {
                    expr: read_bool(ret, temp.read()),
                    ty: ret,
                    span: call.span,
                });
            }
            self.reject_value_call(&name, call.callee.span, source)?;
        }

        let Some((module, name)) = self.resolve_std(&call.callee, source)? else {
            return Err(self.unknown_name(&call.callee.last().name, call.callee.span, source));
        };
        let Some(opcode) = stdlib::opcode_for(&module, &name) else {
            return Err(Error::new(
                source
                    .error(
                        call.callee.span.pos,
                        format!("there is no `{module}::{name}`"),
                    )
                    .span(call.callee.span.len),
            ));
        };
        let spec = catalog::block(opcode).expect("bound opcodes are catalog blocks");
        let binding = stdlib::binding(opcode).expect("bound opcodes have a binding");
        if let Some(why) = binding.forbidden() {
            return Err(forbidden_block(source, &call.callee, &module, &name, why));
        }
        if spec.stability == catalog::Stability::Extended {
            return Err(extended_block(source, &call.callee, &module, &name));
        }
        if binding.takes_body() {
            return Err(Error::new(source.error(
                call.span.pos,
                format!("`{module}::{name}` takes a `{{ … }}` body and no value"),
            )));
        }
        if binding.result().is_none() {
            return Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!("`{module}::{name}` produces no value"),
                    )
                    .note("use it as a statement"),
            ));
        }
        let args = self.arguments(spec, &call.args, source, params)?;
        let ty = match binding.result().expect("value blocks produce a value") {
            Value::Num => Ty::Num,
            Value::Str => Ty::Str,
            Value::Bool => Ty::Bool,
            Value::OfVariable => {
                let first = call.args.first().ok_or_else(|| {
                    Error::new(source.error(call.span.pos, "this block needs a variable"))
                })?;
                let name = self.path_name(first, "a variable", source)?;
                self.variable_ty(&name, source, first.span())?
            }
            Value::ListElement => {
                let list = call.args.get(1).ok_or_else(|| {
                    Error::new(source.error(call.span.pos, "this block needs a list"))
                })?;
                let name = self.path_name(list, "a list", source)?;
                self.list_element(&name, source, list.span())?
            }
        };
        Ok(Typed {
            expr: mk_call(opcode, args),
            ty,
            span: call.span,
        })
    }

    /// Check an expansion in expression position against the macro's declared
    /// result type.
    fn check_result(
        &self,
        def: &MacroDef,
        typed: &Typed,
        span: Span,
        source: &Source,
    ) -> Result<()> {
        let ast::MacroResult::Expr(want) = def.result else {
            return Ok(());
        };
        if typed.ty == want {
            return Ok(());
        }
        Err(Error::new(
            source
                .error(
                    span.pos,
                    format!(
                        "`{}` is declared `-> {}`, but it produces `{}`",
                        def.name,
                        want.name(),
                        typed.ty.name()
                    ),
                )
                .span(span.len.max(1))
                .note(format!("it is declared as {}", def.signature()))
                .note(def.origin_note()),
        ))
    }

    /// Operators need the scope to type their operands, exactly as a call does,
    /// which is why this takes the same context as the rest of the traversal.
    #[allow(clippy::too_many_arguments)]
    fn binary(
        &mut self,
        op: ast::BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let lhs = self.expr(lhs, source, params)?;
        let rhs = self.expr(rhs, source, params)?;
        let join = |opcode: &str, ty: Ty| Typed {
            expr: mk_call(opcode, vec![lhs.expr.clone(), rhs.expr.clone()]),
            ty,
            span,
        };
        let both_num = |source: &Source| {
            expect(
                &lhs,
                Ty::Num,
                &format!("the left of `{}`", op.text()),
                source,
            )?;
            expect(
                &rhs,
                Ty::Num,
                &format!("the right of `{}`", op.text()),
                source,
            )
        };
        match op {
            ast::BinOp::Add => {
                both_num(source)?;
                Ok(join("operator_add", Ty::Num))
            }
            ast::BinOp::Sub => {
                both_num(source)?;
                Ok(join("operator_subtract", Ty::Num))
            }
            ast::BinOp::Mul => {
                both_num(source)?;
                Ok(join("operator_multiply", Ty::Num))
            }
            ast::BinOp::Div => {
                both_num(source)?;
                Ok(join("operator_divide", Ty::Num))
            }
            ast::BinOp::Rem => {
                both_num(source)?;
                Ok(join("operator_mod", Ty::Num))
            }
            ast::BinOp::Lt => {
                both_num(source)?;
                Ok(join("operator_lt", Ty::Bool))
            }
            ast::BinOp::Gt => {
                both_num(source)?;
                Ok(join("operator_gt", Ty::Bool))
            }
            ast::BinOp::Le => {
                both_num(source)?;
                Ok(Typed {
                    expr: mk_call(
                        "operator_not",
                        vec![mk_call("operator_gt", vec![lhs.expr, rhs.expr])],
                    ),
                    ty: Ty::Bool,
                    span,
                })
            }
            ast::BinOp::Ge => {
                both_num(source)?;
                Ok(Typed {
                    expr: mk_call(
                        "operator_not",
                        vec![mk_call("operator_lt", vec![lhs.expr, rhs.expr])],
                    ),
                    ty: Ty::Bool,
                    span,
                })
            }
            ast::BinOp::Eq | ast::BinOp::Ne => {
                let comparable = matches!(lhs.ty, Ty::Num | Ty::Str)
                    && matches!(rhs.ty, Ty::Num | Ty::Str)
                    || lhs.ty == rhs.ty;
                if !comparable {
                    return Err(Error::new(
                        source
                            .error(
                                span.pos,
                                format!(
                                    "`{}` cannot compare `{}` with `{}`",
                                    op.text(),
                                    lhs.ty.name(),
                                    rhs.ty.name()
                                ),
                            )
                            .span(span.len),
                    ));
                }
                let equals = mk_call("operator_equals", vec![lhs.expr, rhs.expr]);
                Ok(Typed {
                    expr: if op == ast::BinOp::Eq {
                        equals
                    } else {
                        mk_call("operator_not", vec![equals])
                    },
                    ty: Ty::Bool,
                    span,
                })
            }
            ast::BinOp::And | ast::BinOp::Or => {
                expect(
                    &lhs,
                    Ty::Bool,
                    &format!("the left of `{}`", op.text()),
                    source,
                )?;
                expect(
                    &rhs,
                    Ty::Bool,
                    &format!("the right of `{}`", op.text()),
                    source,
                )?;
                Ok(join(
                    if op == ast::BinOp::And {
                        "operator_and"
                    } else {
                        "operator_or"
                    },
                    Ty::Bool,
                ))
            }
        }
    }

    fn interpolated(
        &mut self,
        parts: &[ast::InterpPart],
        span: Span,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let mut pieces: Vec<rasm::Expr> = Vec::new();
        for part in parts {
            match part {
                ast::InterpPart::Text(text) => {
                    if !text.is_empty() {
                        pieces.push(mk_str(text.clone()));
                    }
                }
                ast::InterpPart::Hole(expr) => {
                    // Interpolation is a text context, so any scalar fits.
                    let value = self.expr(expr, source, params)?;
                    pieces.push(value.expr);
                }
            }
        }
        let mut iter = pieces.into_iter();
        let Some(mut result) = iter.next() else {
            return Ok(Typed {
                expr: mk_str(""),
                ty: Ty::Str,
                span,
            });
        };
        for piece in iter {
            result = mk_call("operator_join", vec![result, piece]);
        }
        Ok(Typed {
            expr: result,
            ty: Ty::Str,
            span,
        })
    }

    // -- arguments by shape -----------------------------------------------

    /// Lower a block's arguments against the catalog's own description of them.
    fn arguments(
        &mut self,
        spec: &BlockSpec,
        args: &[Expr],
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Expr>> {
        if args.len() != spec.args.len() {
            return Err(Error::new(
                source
                    .error(
                        args.first().map_or(spec_block_span(spec), Expr::span).pos,
                        format!(
                            "`{}` takes {} argument{}, but {} were given",
                            spec.opcode,
                            spec.args.len(),
                            if spec.args.len() == 1 { "" } else { "s" },
                            args.len()
                        ),
                    )
                    .note(signature_of(spec)),
            ));
        }
        let mut out = Vec::new();
        for (arg, expr) in spec.args.iter().zip(args.iter()) {
            let lowered = match (arg.wire, arg.shape) {
                (Wire::Field, Shape::Variable) => {
                    let name = self.path_name(expr, "a variable", source)?;
                    let ty = self.variable_ty(&name, source, expr.span())?;
                    // A block that does arithmetic on the variable it names has
                    // to be told the variable holds a number.
                    if let Some(want) = variable_constraint(spec.opcode) {
                        if ty != want {
                            return Err(Error::new(
                                source
                                    .error(
                                        expr.span().pos,
                                        format!(
                                            "`{}` is `{}`, but `{}` needs `{}`",
                                            name,
                                            ty.name(),
                                            spec.opcode,
                                            want.name()
                                        ),
                                    )
                                    .span(expr.span().len)
                                    .note(format!(
                                        "Scratch stores a number here; a `{}` variable cannot be changed by a number",
                                        ty.name()
                                    )),
                            ));
                        }
                    }
                    mk_str(name)
                }
                (Wire::Field, Shape::List) => {
                    let name = self.path_name(expr, "a list", source)?;
                    self.list_element(&name, source, expr.span())?;
                    mk_str(name)
                }
                (Wire::Field, Shape::Broadcast) | (Wire::Input, Shape::Broadcast) => {
                    let Expr::Str { text, span } = expr else {
                        return Err(Error::new(
                            source
                                .error(expr.span().pos, "expected the name of a broadcast")
                                .span(expr.span().len)
                                .note("declare it with `broadcast \"name\";`"),
                        ));
                    };
                    if !self.globals.broadcasts.contains(text) {
                        let mut error =
                            Error::new(source.error(
                                span.pos,
                                format!("there is no broadcast called \"{text}\""),
                            ));
                        if !self.globals.broadcasts.is_empty() {
                            error = error.note(format!(
                                "the broadcasts are {}",
                                self.globals
                                    .broadcasts
                                    .iter()
                                    .map(|b| format!("\"{b}\""))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        return Err(error);
                    }
                    mk_str(text.clone())
                }
                (_, Shape::Menu(id)) => self.menu_argument(id, arg.wire, expr, source, params)?,
                (_, Shape::ParamName) => {
                    return Err(Error::new(
                        source.error(expr.span().pos, "this block reads a function parameter"),
                    ))
                }
                (Wire::Field, _) => {
                    return Err(Error::new(source.error(
                        expr.span().pos,
                        format!("`{}` takes a fixed value here", spec.opcode),
                    )))
                }
                (Wire::Input, Shape::Bool) => {
                    let value = self.expr(expr, source, params)?;
                    expect(&value, Ty::Bool, "a boolean input", source)?;
                    value.expr
                }
                (Wire::Input, Shape::Text) => {
                    let value = self.expr(expr, source, params)?;
                    if !matches!(value.ty, Ty::Num | Ty::Str) {
                        return Err(Error::new(source.error(
                            value.span.pos,
                            format!(
                                "a text input takes `num` or `str`, found `{}`",
                                value.ty.name()
                            ),
                        )));
                    }
                    value.expr
                }
                (
                    Wire::Input,
                    Shape::Number | Shape::Whole | Shape::Integer | Shape::Angle | Shape::Positive,
                ) => {
                    let value = self.expr(expr, source, params)?;
                    expect(&value, Ty::Num, "a numeric input", source)?;
                    value.expr
                }
                (Wire::Input, Shape::Color) => {
                    let value = self.expr(expr, source, params)?;
                    match &value.expr {
                        rasm::Expr::Str(text, _) if text.starts_with('#') => value.expr,
                        // A string that is not a colour is a mistake worth its own
                        // message: Scratch would read `"red"` as black.
                        rasm::Expr::Str(_, _) => {
                            return Err(Error::new(source.error(
                                value.span.pos,
                                "a colour is written as a `\"#rrggbb\"` string, or as a number \
                                 counted as `0xrrggbb`",
                            )))
                        }
                        // Anything else has to be that number.
                        _ => {
                            expect(&value, Ty::Num, "a colour", source)?;
                            value.expr
                        }
                    }
                }
                (Wire::Input, Shape::Variable) | (Wire::Input, Shape::List) => {
                    let name = self.path_name(expr, "a name", source)?;
                    mk_str(name)
                }
            };
            out.push(lowered);
        }
        Ok(out)
    }

    fn menu_argument(
        &mut self,
        menu_id: &str,
        wire: Wire,
        expr: &Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<rasm::Expr> {
        let canonical = menu::canonical_menu_type(menu_id);
        let domain = menu::domain(menu_id);

        if !domain.is_enumerable() && !domain.declares_names() {
            // An open menu takes text or a number; it has no fixed vocabulary.
            let value = self.expr(expr, source, params)?;
            if matches!(value.ty, Ty::Num | Ty::Str) {
                return Ok(value.expr);
            }
            return Err(Error::new(
                source
                    .error(
                        value.span.pos,
                        format!("this input takes text, found `{}`", value.ty.name()),
                    )
                    .span(value.span.len.max(1))
                    .note("an open menu accepts a string or a number"),
            ));
        }

        let value = self.expr(expr, source, params)?;
        if value.ty != Ty::Menu(canonical) {
            let mut error = Error::new(
                source
                    .error(
                        value.span.pos,
                        format!(
                            "this input takes a `{canonical}` value, found `{}`",
                            value.ty.name()
                        ),
                    )
                    .span(value.span.len.max(1)),
            );
            if value.ty == Ty::Str && domain.declares_names() {
                error = error
                    .note(format!(
                        "write `{canonical}::from(\"…\")` for a name this project declares"
                    ))
                    .note("a literal is checked at compile time; a computed name uses `from(expression)`");
            } else if value.ty == Ty::Str {
                error = error
                    .note(format!("write a variant: {}", self.variant_list(menu_id)))
                    .note("a raw string is not a dropdown value");
            } else if let Ty::Menu(other) = value.ty {
                error = error.note(format!(
                    "`{other}` is a different menu type; a value of one dropdown cannot fill another"
                ));
            } else {
                error = error.note(format!("the values are {}", self.variant_list(menu_id)));
            }
            return Err(error);
        }

        match &value.expr {
            rasm::Expr::Str(text, _) => {
                let text = text.clone();
                self.check_menu_constant(menu_id, &text, expr, source)?;
                Ok(mk_str(text))
            }
            _ => {
                if wire == Wire::Input && menu::accepts_reporters(menu_id) {
                    Ok(self.menu_reporter(menu_id, value.expr))
                } else {
                    Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!(
                                    "this dropdown is fixed in the block, so it cannot take a run-time `{canonical}` value"
                                ),
                            )
                            .span(expr.span().len.max(1))
                            .note(format!(
                                "write a constant such as {}",
                                self.variant_list(menu_id)
                            ))
                            .note("only dropdown inputs that Scratch accepts reporters for can take a variable or expression"),
                    ))
                }
            }
        }
    }

    /// `Costume::from(x)`, `Sprite::from("Player")`, … — a typed menu value.
    fn menu_from(
        &mut self,
        canonical: &'static str,
        call: &ast::CallExpr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let Some(menu_id) = menu::representative_menu(canonical) else {
            return Err(Error::new(source.error(
                call.callee.span.pos,
                format!("`{canonical}` is not a dropdown type"),
            )));
        };
        let domain = menu::domain(menu_id);
        if !domain.declares_names()
            && !(matches!(domain, menu::Domain::Fixed(_)) && menu::accepts_reporters(menu_id))
        {
            return Err(Error::new(
                source
                    .error(
                        call.callee.span.pos,
                        format!(
                            "`{canonical}` is a fixed dropdown that takes no reporters, so it has no `from` constructor"
                        ),
                    )
                    .span(call.callee.span.len)
                    .note(format!(
                        "write one of its variants: {}",
                        self.variant_list(menu_id)
                    )),
            ));
        }
        let [arg] = call.args.as_slice() else {
            return Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!(
                            "`{canonical}::from(…)` takes one argument, but {} were given",
                            call.args.len()
                        ),
                    )
                    .note("it converts a declared name into a typed dropdown value"),
            ));
        };
        let value = self.expr(arg, source, params)?;
        if value.ty != Ty::Str {
            return Err(Error::new(
                source
                    .error(
                        value.span.pos,
                        format!(
                            "`{canonical}::from(…)` takes a `str` name, found `{}`",
                            value.ty.name()
                        ),
                    )
                    .span(value.span.len.max(1))
                    .note("dropdown values are names written as text; numbers and other menu types are not names"),
            ));
        }
        if let Expr::Str { text, .. } = arg {
            if matches!(domain, menu::Domain::Sprites(_)) {
                self.declared_name(menu_id, text, arg, source)?;
            } else {
                self.check_menu_constant(menu_id, text, arg, source)?;
            }
        }
        Ok(Typed {
            expr: value.expr,
            ty: Ty::Menu(canonical),
            span: call.span,
        })
    }

    /// A standalone typed variant such as `Key::Space` or `Sprite::MousePointer`.
    ///
    /// The value is checked against the menu type's own vocabulary here; which
    /// values a *particular* input allows (a `Sprite::Stage` is not a target for
    /// `goto`, for instance) is checked at the call site.
    fn typed_variant(
        &self,
        canonical: &str,
        variant: &str,
        span: Span,
        source: &Source,
    ) -> Result<String> {
        if canonical == "Sprite" {
            if let Some(value) = menu::special_value(variant) {
                return Ok(value.to_string());
            }
            return Err(Error::new(
                source
                    .error(span.pos, format!("`{variant}` is not a value of this menu"))
                    .span(span.len)
                    .note(format!(
                        "the Sprite values are {}",
                        self.variant_list("motion_goto")
                    ))
                    .note("for a sprite declared in this project write `Sprite::from(\"name\")`"),
            ));
        }
        let Some(menu_id) = menu::representative_menu(canonical) else {
            return Err(Error::new(
                source.error(span.pos, format!("`{canonical}` is not a dropdown type")),
            ));
        };
        match menu::domain(menu_id) {
            menu::Domain::Fixed(values) => {
                if let Some(value) = values.iter().find(|value| menu::variant(value) == variant) {
                    return Ok((*value).to_string());
                }
                Err(Error::new(
                    source
                        .error(span.pos, format!("`{variant}` is not a value of this menu"))
                        .span(span.len)
                        .note(format!("the values are {}", self.variant_list(menu_id))),
                ))
            }
            menu::Domain::Costumes | menu::Domain::Backdrops | menu::Domain::Sounds => {
                Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("`{canonical}` has no variant `{variant}`"),
                        )
                        .span(span.len)
                        .note(format!(
                            "write `{canonical}::from(\"name\")` for a declared name"
                        )),
                ))
            }
            menu::Domain::Sprites(_) | menu::Domain::Open => Err(Error::new(
                source
                    .error(span.pos, format!("`{variant}` is not a value of this menu"))
                    .span(span.len)
                    .note(format!("the values are {}", self.variant_list(menu_id))),
            )),
        }
    }

    /// Whether a constant typed dropdown value is in this particular menu's
    /// vocabulary: a fixed value, an allowed special target, or a declared name.
    fn check_menu_constant(
        &self,
        menu_id: &str,
        text: &str,
        expr: &Expr,
        source: &Rc<Source>,
    ) -> Result<()> {
        match menu::domain(menu_id) {
            menu::Domain::Fixed(values) => {
                if values.contains(&text) {
                    Ok(())
                } else {
                    Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!("`{text}` is not a value of this menu"),
                            )
                            .span(expr.span().len)
                            .note(format!("the values are {}", self.variant_list(menu_id))),
                    ))
                }
            }
            menu::Domain::Sprites(extras) => {
                if extras.contains(&text)
                    || self.globals.sprite_names.iter().any(|name| name == text)
                {
                    return Ok(());
                }
                if let Some(variant) = menu::special_variant(text) {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!("`Sprite::{variant}` is not accepted by this menu"),
                            )
                            .span(expr.span().len)
                            .note(format!("the values are {}", self.variant_list(menu_id))),
                    ));
                }
                self.declared_name(menu_id, text, expr, source)
            }
            menu::Domain::Costumes | menu::Domain::Backdrops | menu::Domain::Sounds => {
                self.declared_name(menu_id, text, expr, source)
            }
            menu::Domain::Open => Ok(()),
        }
    }

    /// The expression a reporter-accepting menu needs.
    ///
    /// A value the program computed is already a reporter and is left alone. A
    /// constant is not, so it becomes `join(value, "")` — the same string in one
    /// block, and the only spelling of a literal that Scratch will take where it
    /// expects a block. A literal that already names a fixed value stays the
    /// clean dropdown, so `sensing_keypressed("space")` reads as it always did.
    fn menu_reporter(&self, menu_id: &str, value: rasm::Expr) -> rasm::Expr {
        if matches!(value, rasm::Expr::Call(_)) {
            return value;
        }
        if let rasm::Expr::Str(text, _) = &value {
            if let menu::Domain::Fixed(values) = menu::domain(menu_id) {
                if values
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(text))
                {
                    return value;
                }
            }
        }
        mk_call("operator_join", vec![value, mk_str("")])
    }

    /// Check a name written as a literal against what the target declares.
    fn declared_name(
        &self,
        menu_id: &str,
        name: &str,
        expr: &Expr,
        source: &Rc<Source>,
    ) -> Result<()> {
        if self.declared_names(menu_id).iter().any(|n| n == name) {
            return Ok(());
        }
        let what = match menu::domain(menu_id) {
            menu::Domain::Sprites(_) => "sprite",
            menu::Domain::Costumes => "costume",
            menu::Domain::Backdrops => "backdrop",
            menu::Domain::Sounds => "sound",
            menu::Domain::Fixed(_) | menu::Domain::Open => "value",
        };
        let mut error = Error::new(
            source
                .error(
                    expr.span().pos,
                    format!("there is no {what} called `{name}`"),
                )
                .span(expr.span().len),
        );
        let names = self.declared_names(menu_id);
        if let Some(near) = closest(name, &names.iter().map(String::as_str).collect::<Vec<_>>()) {
            error = error.note(format!("did you mean `{near}`?"));
        }
        if matches!(menu::domain(menu_id), menu::Domain::Sprites(_)) {
            if let Some(variant) = menu::special_variant(name) {
                error = error.note(format!("write `Sprite::{variant}` for that special target"));
            }
        }
        Err(error)
    }

    /// Every name this target declares for a menu that names project things.
    fn declared_names(&self, menu_id: &str) -> Vec<String> {
        match menu::domain(menu_id) {
            menu::Domain::Costumes => self.costumes.clone(),
            menu::Domain::Backdrops => self.globals.stage_costumes.clone(),
            menu::Domain::Sounds => self.sounds.clone(),
            menu::Domain::Sprites(_) => self.globals.sprite_names.clone(),
            menu::Domain::Fixed(_) | menu::Domain::Open => Vec::new(),
        }
    }

    fn variant_list(&self, menu_id: &str) -> String {
        let canonical = menu::canonical_menu_type(menu_id);
        let names: Vec<String> = match menu::domain(menu_id) {
            menu::Domain::Fixed(values) => values
                .iter()
                .map(|value| format!("`{canonical}::{}`", menu::variant(value)))
                .collect(),
            menu::Domain::Sprites(extras) => {
                let mut names: Vec<String> = self
                    .globals
                    .sprite_names
                    .iter()
                    .map(|sprite| format!("`{canonical}::{}`", menu::variant(sprite)))
                    .collect();
                names.extend(
                    extras
                        .iter()
                        .filter_map(|value| menu::special_variant(value))
                        .map(|variant| format!("`{canonical}::{variant}`")),
                );
                names
            }
            menu::Domain::Costumes | menu::Domain::Backdrops | menu::Domain::Sounds => {
                vec![format!("`{canonical}::from(\"name\")`")]
            }
            menu::Domain::Open => Vec::new(),
        };
        if names.is_empty() {
            "any literal".to_string()
        } else {
            names.join(", ")
        }
    }

    // -- helpers ----------------------------------------------------------

    /// `motion::move_steps` → `("motion", "move_steps")`. raven 1.0 requires
    /// the explicit module prefix; there is no bare or `std::` spelling.
    fn split_std(&self, path: &ast::Path) -> Option<(String, String)> {
        let segments: Vec<&str> = path.segments.iter().map(|s| s.name.as_str()).collect();
        let (module, name) = match segments.as_slice() {
            [module, name] => (*module, *name),
            _ => return None,
        };
        if !stdlib::modules().contains(&module) {
            return None;
        }
        Some((module.to_string(), name.to_string()))
    }

    /// Resolve a call's callee: an explicit `module::name`.
    fn resolve_std(&self, path: &ast::Path, source: &Source) -> Result<Option<(String, String)>> {
        if let Some(pair) = self.split_std(path) {
            return Ok(Some(pair));
        }
        if !path.is_single() {
            return Ok(None);
        }
        let name = &path.last().name;
        let mut modules: Vec<&'static str> = stdlib::BINDINGS
            .iter()
            .filter_map(|row| match row.binding {
                Binding::Function {
                    module,
                    name: row_name,
                    ..
                } if row_name == name => Some(module),
                _ => None,
            })
            .collect();
        modules.sort();
        modules.dedup();
        if modules.is_empty() {
            return Ok(None);
        }
        let spellings: Vec<String> = modules
            .iter()
            .map(|module| format!("`{module}::{name}`"))
            .collect();
        Err(Error::new(
            source
                .error(
                    path.span.pos,
                    format!(
                        "`{name}` is a standard-library block, so it needs its module: {}",
                        spellings.join(" or ")
                    ),
                )
                .span(path.span.len.max(1))
                .note("raven 1.0 keeps one spelling for every standard-library call"),
        ))
    }

    fn path_name(&self, expr: &Expr, what: &str, source: &Source) -> Result<String> {
        match expr {
            Expr::Name(path) if path.is_single() => Ok(path.last().name.clone()),
            _ => Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        format!("expected {what}, found {}", describe_expr(expr)),
                    )
                    .span(expr.span().len),
            )),
        }
    }

    /// The cell a target-local scalar lives in.
    fn cell_of(&self, name: &str, source: &Source, span: Span) -> Result<usize> {
        self.locals
            .iter()
            .find(|v| v.name == name && !v.is_list)
            .map(|v| v.cell)
            .ok_or_else(|| {
                Error::new(
                    source
                        .error(span.pos, format!("there is no variable called `{name}`"))
                        .span(span.len)
                        .note("declare it with `let name: num = 0;`"),
                )
            })
    }

    /// The declared type of a target-level name, list or scalar.
    fn declared_ty(&self, name: &str) -> Option<Ty> {
        self.lookup_scope(name)
            .map(|binding| binding.ty)
            .or_else(|| self.locals.iter().find(|v| v.name == name).map(|v| v.ty))
            .or_else(|| self.globals.var(name).map(|v| v.ty))
    }

    /// The address and type a *place* expression names.
    ///
    /// A place is a name, or a field of a place. It is not a value: reading one
    /// is a cell read, writing one is a cell write, and the cell index is a
    /// constant the compiler decided when the struct was laid out.
    fn place(&self, expr: &Expr, source: &Source) -> Result<(Addr, Ty)> {
        match expr {
            Expr::Name(path) if path.is_single() => {
                let name = &path.last().name;
                if let Some(binding) = self.lookup_scope(name) {
                    let Addr::Cell { cell, .. } = binding.addr;
                    if self.moved.contains(&cell) {
                        return Err(Error::new(
                            source
                                .error(
                                    path.span.pos,
                                    format!("`{name}` is used after it was moved"),
                                )
                                .span(path.span.len.max(1))
                                .note(
                                    "a block-local struct has one owner: `let b: T = a;` moves `a`",
                                )
                                .note("build a new value with `let` before using the name again"),
                        ));
                    }
                    return Ok((binding.addr, binding.ty));
                }
                if let Some((addr, ty)) = self.globals.scalar_addr(name) {
                    return Ok((addr, ty));
                }
                Err(self.unknown_name(name, path.span, source))
            }
            Expr::Field { base, name, span } => {
                let (addr, ty) = self.place(base, source)?;
                let Ty::Struct(id) = ty else {
                    return Err(Error::new(
                        source
                            .error(
                                span.pos,
                                format!(
                                    "`{}` is `{}`, which has no fields",
                                    describe_expr(base),
                                    ty.name()
                                ),
                            )
                            .span(span.len.max(1)),
                    ));
                };
                let layout = self.struct_of(id, source, *span)?;
                let Some(field) = layout.field(&name.name) else {
                    let mut error = Error::new(
                        source
                            .error(
                                name.span.pos,
                                format!("`{}` has no field `{}`", layout.name, name.name),
                            )
                            .span(name.span.len.max(1)),
                    );
                    let fields: Vec<&str> = layout.fields.iter().map(|f| f.name.as_str()).collect();
                    if let Some(best) = closest(&name.name, &fields) {
                        error = error.note(format!("did you mean `{best}`?"));
                    }
                    return Err(error);
                };
                let field_addr = addr.offset(field.offset);
                Ok((field_addr, field.ty))
            }
            _ => Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        format!("`{}` is not a place", describe_expr(expr)),
                    )
                    .span(expr.span().len.max(1))
                    .note("only a name, or a field of one, can be written"),
            )),
        }
    }

    /// The place an assignment target names, when it is a field path.
    fn lvalue_place(&self, target: &ast::LValue, source: &Source) -> Result<(Addr, Ty)> {
        let mut expr = Expr::Name(ast::Path::single(target.name.clone()));
        for accessor in &target.path {
            match accessor {
                ast::Accessor::Field(name) => {
                    expr = Expr::Field {
                        base: Box::new(expr),
                        name: name.clone(),
                        span: target.span,
                    };
                }
                ast::Accessor::Index(index) => {
                    expr = Expr::Index {
                        list: Box::new(expr),
                        index: index.clone(),
                        span: target.span,
                    };
                }
            }
        }
        self.place(&expr, source)
    }

    /// The item an assignment to `name[index]` names: the index, bound once
    /// when it is not pure, and the statement that makes sure that item exists.
    fn list_item_write(
        &mut self,
        container: &Container,
        index: &ast::Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<(rasm::Expr, Vec<rasm::Stmt>)> {
        let lowered = self.expr(index, source, params)?;
        expect(&lowered, Ty::Num, "a list index", source)?;
        let position = self.scratch_index(lowered.expr);
        let (slot, bind) = if matches!(self.purity_of(index), Purity::Pure) {
            (position, None)
        } else {
            let (addr, init) = self.temp_cell(position);
            (addr.read(), Some(init))
        };
        let mut out = Vec::new();
        out.extend(bind);
        match container {
            // A Scratch list is grown to the index, then written.
            Container::Scratch(name) => out.push(list_grow(name, slot.clone())),
            // A run of an arena has a length of its own, so it is grown to the
            // index and the length is the new one.
            Container::Vms { handle, space } => {
                out.push(self.helper_stmt(Helper::Ensure, *handle, *space, vec![slot.clone()]));
            }
            Container::Dynamic { handle, space } => {
                out.push(self.helper_stmt_handle(
                    Helper::Ensure,
                    handle.clone(),
                    *space,
                    vec![slot.clone()],
                ));
            }
        }
        Ok((slot, out))
    }

    /// Where a `list` or a `map` keeps its storage.
    fn container_of(&self, name: &str, source: &Source, span: Span) -> Result<Container> {
        if let Some(binding) = self.lookup_scope(name) {
            if !binding.ty.is_list() {
                return Err(list_where_scalar(source, span, name));
            }
            return Ok(Container::Dynamic {
                handle: binding.addr.read(),
                space: Space::Heap,
            });
        }
        let var = self
            .locals
            .iter()
            .find(|v| v.name == name)
            .or_else(|| self.globals.var(name));
        let Some(var) = var else {
            return Err(Error::new(
                source
                    .error(span.pos, format!("there is no list called `{name}`"))
                    .span(span.len)
                    .note("declare it with `let name: list<num> = [];`"),
            ));
        };
        if !var.is_list {
            return Err(list_where_scalar(source, span, name));
        }
        if var.storage.is_scratch() {
            return Ok(Container::Scratch(name.to_string()));
        }
        let space = if var.dynamic {
            Space::Heap
        } else {
            Space::Fixed
        };
        Ok(Container::Vms {
            handle: var.cell,
            space,
        })
    }

    /// `index of value in container` — 1-based, or `0` when it is not there.
    fn container_index(&mut self, container: &Container, value: rasm::Expr) -> rasm::Expr {
        match container {
            Container::Scratch(name) => {
                mk_call("data_itemnumoflist", vec![value, mk_str(name.clone())])
            }
            Container::Vms { handle, space } => {
                self.helper_value(Helper::Index, *handle, *space, vec![value])
            }
            Container::Dynamic { handle, space } => {
                self.helper_value_handle(Helper::Index, handle.clone(), *space, vec![value])
            }
        }
    }

    /// A user-written list index in Scratch's 1-based addressing.
    fn scratch_index(&self, index: rasm::Expr) -> rasm::Expr {
        if self.program.index_base == 1 {
            return index;
        }
        if let rasm::Expr::Number(text, _) = &index {
            if let Ok(value) = text.parse::<i64>() {
                if let Some(next) = value.checked_add(1) {
                    return mk_num(next.to_string());
                }
            }
        }
        mk_call("operator_add", vec![index, mk_num("1")])
    }

    /// A list position in the project's user-visible index base; absence, which
    /// Scratch reports as 0, stays -1 in a 0-based project.
    fn user_index(&self, found: rasm::Expr) -> rasm::Expr {
        if self.program.index_base == 1 {
            found
        } else {
            mk_call("operator_subtract", vec![found, mk_num("1")])
        }
    }

    /// The whole container as one string.
    fn container_text(&mut self, container: &Container, element: Ty) -> rasm::Expr {
        match container {
            Container::Scratch(name) => mk_call("data_listcontents", vec![mk_str(name.clone())]),
            Container::Vms { handle, space } => {
                // Scratch joins a list of one-character strings with nothing
                // and anything else with a space; the element type says which
                // rule can apply before a value is even read.
                let letters = if element == Ty::Str { "1" } else { "0" };
                self.helper_value(Helper::Text, *handle, *space, vec![mk_num(letters)])
            }
            Container::Dynamic { handle, space } => {
                let letters = if element == Ty::Str { "1" } else { "0" };
                self.helper_value_handle(
                    Helper::Text,
                    handle.clone(),
                    *space,
                    vec![mk_num(letters)],
                )
            }
        }
    }

    /// Append one item.
    fn container_push(&mut self, container: &Container, value: rasm::Expr) -> rasm::Stmt {
        match container {
            Container::Scratch(name) => {
                mk_stmt("data_addtolist", vec![value, mk_str(name.clone())])
            }
            Container::Vms { handle, space } => {
                self.helper_stmt(Helper::Push, *handle, *space, vec![value])
            }
            Container::Dynamic { handle, space } => {
                self.helper_stmt_handle(Helper::Push, handle.clone(), *space, vec![value])
            }
        }
    }

    /// Insert one item at a 1-based index.
    fn container_insert(
        &mut self,
        container: &Container,
        at: rasm::Expr,
        value: rasm::Expr,
    ) -> rasm::Stmt {
        match container {
            Container::Scratch(name) => {
                mk_stmt("data_insertatlist", vec![value, at, mk_str(name.clone())])
            }
            Container::Vms { handle, space } => {
                self.helper_stmt(Helper::Insert, *handle, *space, vec![at, value])
            }
            Container::Dynamic { handle, space } => {
                self.helper_stmt_handle(Helper::Insert, handle.clone(), *space, vec![at, value])
            }
        }
    }

    /// Remove the item at a 1-based index.
    fn container_remove(&mut self, container: &Container, at: rasm::Expr) -> rasm::Stmt {
        match container {
            Container::Scratch(name) => {
                mk_stmt("data_deleteoflist", vec![at, mk_str(name.clone())])
            }
            Container::Vms { handle, space } => {
                self.helper_stmt(Helper::Remove, *handle, *space, vec![at])
            }
            Container::Dynamic { handle, space } => {
                self.helper_stmt_handle(Helper::Remove, handle.clone(), *space, vec![at])
            }
        }
    }

    /// Drop the last item.
    fn container_pop(&mut self, container: &Container) -> rasm::Stmt {
        match container {
            Container::Scratch(name) => mk_stmt(
                "data_deleteoflist",
                vec![
                    mk_call("data_lengthoflist", vec![mk_str(name.clone())]),
                    mk_str(name.clone()),
                ],
            ),
            Container::Vms { handle, space } => {
                self.helper_stmt(Helper::Pop, *handle, *space, Vec::new())
            }
            Container::Dynamic { handle, space } => {
                self.helper_stmt_handle(Helper::Pop, handle.clone(), *space, Vec::new())
            }
        }
    }

    /// Forget every item, keeping the run for the next one.
    fn container_clear(&mut self, container: &Container) -> rasm::Stmt {
        match container {
            Container::Scratch(name) => arena_clear(name),
            Container::Vms { handle, space } => write_cell(*handle + H_LEN, *space, mk_num("0")),
            Container::Dynamic { handle, space } => {
                self.need_helper(Helper::Ensure, *space);
                mk_stmt(
                    "data_replaceitemoflist",
                    vec![
                        dynamic_header(handle, *space, H_LEN),
                        mk_str(space.list()),
                        mk_num("0"),
                    ],
                )
            }
        }
    }

    /// Run a value-producing helper and read the cell it wrote.
    ///
    /// The helper writes its answer into a cell of the same list, which the
    /// caller then copies into a cell of its own. The copy is the point: two
    /// helpers called inside one expression would otherwise share the answer
    /// cell and the last one would win. The call is hoisted above the statement
    /// that needed it, like every other effectful reporter.
    fn helper_value(
        &mut self,
        kind: Helper,
        handle: usize,
        space: Space,
        args: Vec<rasm::Expr>,
    ) -> rasm::Expr {
        let out = self.out_cell(space);
        let mut all = args;
        all.push(mk_num(out.to_string()));
        let call = self.helper_stmt(kind, handle, space, all);
        let (temp, init) = self.temp_cell(read_cell(out, space));
        self.pre.push(call);
        self.pre.push(init);
        temp.read()
    }

    fn helper_value_handle(
        &mut self,
        kind: Helper,
        handle: rasm::Expr,
        space: Space,
        args: Vec<rasm::Expr>,
    ) -> rasm::Expr {
        let out = self.out_cell(space);
        let mut all = args;
        all.push(mk_num(out.to_string()));
        let call = self.helper_stmt_handle(kind, handle, space, all);
        let (temp, init) = self.temp_cell(read_cell(out, space));
        self.pre.push(call);
        self.pre.push(init);
        temp.read()
    }

    /// The cell a value-producing helper of this space writes into.
    fn out_cell(&mut self, space: Space) -> usize {
        match space {
            Space::Fixed => match self.out_fixed {
                Some(cell) => cell,
                None => {
                    let cell = self.alloc_cell();
                    self.out_fixed = Some(cell);
                    cell
                }
            },
            Space::Heap => match self.out_heap {
                Some(cell) => cell,
                None => {
                    let cell = self.alloc_heap_cells(1);
                    self.out_heap = Some(cell);
                    cell
                }
            },
        }
    }

    fn assign_place(
        &mut self,
        target: &ast::LValue,
        value: Typed,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let name = target.name.name.clone();
        self.reject_unsubstituted(&name, target.name.span, source)?;
        self.reject_shared_write(&name, target.name.span, source)?;
        self.reject_iterated_write(&name, target.name.span, source)?;
        match target.path.as_slice() {
            [] => {
                if let Some(binding) = self.lookup_scope(&name) {
                    if !binding.ty.is_value() && !binding.ty.is_list() {
                        return Err(no_value_for(source, target.span, &name, binding.ty));
                    }
                    expect(&value, binding.ty, &format!("`{name}`"), source)?;
                    let out = vec![binding.addr.write(value.expr.clone())];
                    return Ok(out);
                }
                if let Some((addr, ty)) = self.globals.scalar_addr(&name) {
                    expect(&value, ty, &format!("`{name}`"), source)?;
                    let out = vec![addr.write(value.expr.clone())];
                    return Ok(out);
                }
                let expected = self.variable_ty(&name, source, target.name.span)?;
                expect(&value, expected, &format!("`{name}`"), source)?;
                Ok(vec![Addr::cell(
                    self.cell_of(&name, source, target.name.span)?,
                    Arena::Vms,
                )
                .write(value.expr)])
            }
            path if matches!(path.last(), Some(ast::Accessor::Index(_))) => {
                let ast::Accessor::Index(index) = path.last().unwrap() else {
                    unreachable!();
                };
                let prefix = lvalue_prefix(&name, &path[..path.len() - 1], target.span);
                let (container, ty) = self.container_value(&prefix, source, params)?;
                let Ty::List(element) = ty else {
                    return Err(Error::new(
                        source.error(target.name.span.pos, format!("`{name}` is a map")),
                    ));
                };
                expect(&value, *element, &format!("`{name}`"), source)?;
                let (slot, mut out) = self.list_item_write(&container, index, source, params)?;
                out.push(container.write(slot, value.expr));
                Ok(out)
            }
            path if path
                .iter()
                .any(|accessor| matches!(accessor, ast::Accessor::Index(_))) =>
            {
                Err(Error::new(
                    source
                        .error(
                            target.span.pos,
                            format!("`{name}` has a field after an indexed item, which cannot be written"),
                        )
                        .span(target.span.len.max(1))
                        .note("store the item in a local first, or write a plain list item"),
                ))
            }
            _ => {
                let (addr, ty) = self.lvalue_place(target, source)?;
                expect(&value, ty, &format!("`{name}`"), source)?;
                Ok(vec![addr.write(value.expr)])
            }
        }
    }

    /// The declared type of an assignment target, read without lowering.
    fn lvalue_ty(&self, target: &ast::LValue) -> Option<Ty> {
        let name = &target.name.name;
        let mut ty = self
            .lookup_scope(name)
            .map(|local| local.ty)
            .or_else(|| self.locals.iter().find(|v| &v.name == name).map(|v| v.ty))
            .or_else(|| self.globals.var(name).map(|v| v.ty))?;
        for accessor in &target.path {
            ty = match accessor {
                ast::Accessor::Index(_) => {
                    let Ty::List(element) = ty else {
                        return None;
                    };
                    *element
                }
                ast::Accessor::Field(field) => {
                    let Ty::Struct(id) = ty else {
                        return None;
                    };
                    let layout = self.structs.get(&id)?;
                    layout.field(&field.name)?.ty
                }
            };
        }
        Some(ty)
    }

    /// Assign a list or map value to a whole container place.
    fn assign_container(
        &mut self,
        target: &ast::LValue,
        want: Ty,
        rhs: &Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let name = target.name.name.clone();
        self.reject_unsubstituted(&name, target.name.span, source)?;
        self.reject_shared_write(&name, target.name.span, source)?;
        self.reject_iterated_write(&name, target.name.span, source)?;
        let value = self.lower_container_value(rhs, want, source, params)?;
        expect(&value, want, &format!("`{name}`"), source)?;
        let handle = value.expr;
        let mut out = std::mem::take(&mut self.pre);
        match target.path.as_slice() {
            [] => {
                if let Some(binding) = self.lookup_scope(&name) {
                    if binding.access != Access::Own {
                        return Err(Error::new(
                            source
                                .error(
                                    target.name.span.pos,
                                    format!("`{name}` is a reference parameter, so its binding cannot be reassigned"),
                                )
                                .span(target.name.span.len.max(1))
                                .note("change the list or map through methods, or pass an owned value to the function"),
                        ));
                    }
                    let Addr::Cell { cell, .. } = binding.addr;
                    out.extend(self.drop_addr(&binding.addr, want));
                    out.push(binding.addr.write(handle));
                    self.moved.remove(&cell);
                    Ok(out)
                } else if self.globals.var(&name).is_some() {
                    Err(Error::new(
                        source
                            .error(
                                target.span.pos,
                                format!("`{name}` is a project-wide container and cannot be reassigned"),
                            )
                            .span(target.span.len.max(1))
                            .note("build a block-local `let` copy with `.clone()` and assign that instead"),
                    ))
                } else {
                    Err(self.unknown_name(&name, target.name.span, source))
                }
            }
            path if matches!(path.last(), Some(ast::Accessor::Index(_))) => {
                let ast::Accessor::Index(index) = path.last().unwrap() else {
                    unreachable!();
                };
                let prefix = lvalue_prefix(&name, &path[..path.len() - 1], target.span);
                let (parent, parent_ty) = self.container_value(&prefix, source, params)?;
                let Ty::List(element) = parent_ty else {
                    return Err(Error::new(
                        source.error(target.span.pos, format!("`{name}` is a map")),
                    ));
                };
                expect(
                    &Typed {
                        expr: mk_num("0"),
                        ty: *element,
                        span: target.span,
                    },
                    want,
                    &format!("`{name}`"),
                    source,
                )?;
                let (slot, mut writes) = self.list_item_write(&parent, index, source, params)?;
                out.append(&mut self.pre);
                out.append(&mut writes);
                if self.owns_heap(*element) {
                    let (old, old_init) = self.temp_cell(parent.read(slot.clone()));
                    out.push(old_init);
                    out.extend(self.drop_container_handle(old.read(), *element));
                }
                writes.push(parent.write(slot, handle));
                out.extend(writes);
                Ok(out)
            }
            _ => {
                let expr = lvalue_expr(&name, &target.path, target.span);
                let (addr, ty) = self.place(&expr, source)?;
                expect(
                    &Typed {
                        expr: mk_num("0"),
                        ty,
                        span: target.span,
                    },
                    want,
                    &format!("`{name}`"),
                    source,
                )?;
                out.append(&mut self.pre);
                out.extend(self.drop_addr(&addr, want));
                out.push(addr.write(handle));
                Ok(out)
            }
        }
    }

    /// `x += e` on whatever `x` is.
    fn compound_place(
        &mut self,
        target: &ast::LValue,
        opcode: &str,
        rhs: rasm::Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let name = target.name.name.clone();
        self.reject_unsubstituted(&name, target.name.span, source)?;
        self.reject_shared_write(&name, target.name.span, source)?;
        self.reject_iterated_write(&name, target.name.span, source)?;
        match target.path.as_slice() {
            [ast::Accessor::Index(index)] => {
                let (container, ty) = self.container_value(
                    &Expr::Name(ast::Path::single(target.name.clone())),
                    source,
                    params,
                )?;
                let Ty::List(element) = ty else {
                    return Err(Error::new(
                        source.error(target.name.span.pos, format!("`{name}` is a map")),
                    ));
                };
                // `+=` only means something for a number.
                let placeholder = Typed {
                    expr: mk_num("0"),
                    ty: *element,
                    span: target.span,
                };
                expect(&placeholder, Ty::Num, &format!("`{name}`"), source)?;
                let (slot, mut out) = self.list_item_write(&container, index, source, params)?;
                let read = container.read(slot.clone());
                out.push(container.write(slot, mk_call(opcode, vec![read, rhs])));
                Ok(out)
            }
            [] => {
                let (addr, ty) = if let Some(binding) = self.lookup_scope(&name) {
                    (binding.addr, binding.ty)
                } else if let Some(pair) = self.globals.scalar_addr(&name) {
                    pair
                } else {
                    let ty = self.variable_ty(&name, source, target.name.span)?;
                    (
                        Addr::cell(self.cell_of(&name, source, target.name.span)?, Arena::Vms),
                        ty,
                    )
                };
                let placeholder = Typed {
                    expr: mk_num("0"),
                    ty,
                    span: target.span,
                };
                expect(&placeholder, Ty::Num, &format!("`{name}`"), source)?;
                let combined = mk_call(opcode, vec![addr.read(), rhs]);
                let out = vec![addr.write(combined)];
                Ok(out)
            }
            _ => {
                let (addr, ty) = self.lvalue_place(target, source)?;
                let placeholder = Typed {
                    expr: mk_num("0"),
                    ty,
                    span: target.span,
                };
                expect(&placeholder, Ty::Num, &format!("`{name}`"), source)?;
                let combined = mk_call(opcode, vec![addr.read(), rhs]);
                let out = vec![addr.write(combined)];
                Ok(out)
            }
        }
    }

    // -- methods ----------------------------------------------------------

    // -- for loops --------------------------------------------------------

    /// Lower a `for` loop with its own block scope.
    ///
    /// The loop variable is a fresh VMS cell bound only for the body, and the
    /// compiler emits the cursor, bounds and increment itself. Nothing is
    /// spliced into the enclosing block.
    fn for_statement(
        &mut self,
        loop_stmt: &ast::ForStmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        self.reject_recursive_let(loop_stmt.span, source)?;
        for var in &loop_stmt.vars {
            self.reject_unsubstituted(&var.name, var.span, source)?;
            if let Some(error) = reserved(&var.name, var.span, source) {
                return Err(error);
            }
        }
        self.scopes.push(ScopeFrame::default());
        let result = self.lower_for(loop_stmt, source, params);
        self.scopes.pop();
        result
    }

    fn lower_for(
        &mut self,
        loop_stmt: &ast::ForStmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        match &loop_stmt.source {
            ast::ForSource::Range {
                start,
                end,
                inclusive,
            } => {
                if loop_stmt.vars.len() != 1 {
                    return Err(Error::new(
                        source.error(loop_stmt.span.pos, "a range loop binds one variable"),
                    ));
                }
                let var = &loop_stmt.vars[0];
                let from = self.expr(start, source, params)?;
                expect(&from, Ty::Num, "the start of a range", source)?;
                let to = self.expr(end, source, params)?;
                expect(&to, Ty::Num, "the end of a range", source)?;

                // Both bounds are evaluated once, before the first turn. The
                // loop variable is a separate cell, so assigning to it in the
                // body does not change the counter.
                let counter = Addr::cell(self.alloc_body_cell(), self.body_arena());
                let bound = Addr::cell(self.alloc_body_cell(), self.body_arena());
                let slot = Addr::cell(self.alloc_body_cell(), self.body_arena());
                self.bind(&var.name, slot.clone(), Ty::Num);

                let before = self.moved.clone();
                let mut body = vec![slot.write(counter.read())];
                self.loop_depth += 1;
                let lowered_body = self.block_stmts(&loop_stmt.body, source, params);
                self.loop_depth -= 1;
                body.extend(lowered_body?);
                self.moved = before;
                body.push(
                    counter.write(mk_call("operator_add", vec![counter.read(), mk_num("1")])),
                );

                let done = if *inclusive {
                    mk_call("operator_gt", vec![counter.read(), bound.read()])
                } else {
                    mk_call(
                        "operator_not",
                        vec![mk_call("operator_lt", vec![counter.read(), bound.read()])],
                    )
                };
                let mut out = std::mem::take(&mut self.pre);
                out.extend([
                    counter.write(mk_num("0")),
                    bound.write(mk_num("0")),
                    slot.write(mk_num("0")),
                    counter.write(from.expr),
                    bound.write(to.expr),
                ]);
                out.push(mk_block("control_repeat_until", vec![done], body));
                Ok(out)
            }
            ast::ForSource::Each(source_expr) => {
                let (name, container, ty) = self.iterable(source_expr, source)?;
                match (&ty, loop_stmt.vars.as_slice()) {
                    (Ty::List(element), [var]) => {
                        let cursor = Addr::cell(self.alloc_body_cell(), self.body_arena());
                        let slot = Addr::cell(self.alloc_body_cell(), self.body_arena());
                        let access = if element.is_list() || element.is_place() {
                            Access::Borrowed
                        } else {
                            Access::Own
                        };
                        self.bind_with_access(&var.name, slot.clone(), **element, access);

                        let before = self.moved.clone();
                        self.iterating.push(name);
                        self.loop_depth += 1;
                        let lowered = self.block_stmts(&loop_stmt.body, source, params);
                        self.loop_depth -= 1;
                        self.iterating.pop();
                        let mut user_body = lowered?;
                        self.moved = before;

                        let mut body = vec![slot.write(read_bool(
                            **element,
                            container.read(cursor.read()),
                        ))];
                        body.append(&mut user_body);
                        body.push(cursor.write(mk_call(
                            "operator_add",
                            vec![cursor.read(), mk_num("1")],
                        )));
                        let done = mk_call(
                            "operator_gt",
                            vec![cursor.read(), container.length()],
                        );
                        Ok(vec![
                            cursor.write(mk_num("1")),
                            slot.write(mk_num("0")),
                            mk_block("control_repeat_until", vec![done], body),
                        ])
                    }
                    (Ty::Map(key, value), [key_var, value_var]) => {
                        let cursor = Addr::cell(self.alloc_body_cell(), self.body_arena());
                        let key_slot = Addr::cell(self.alloc_body_cell(), self.body_arena());
                        let value_slot = Addr::cell(self.alloc_body_cell(), self.body_arena());
                        for (var, slot, ty) in [
                            (key_var, &key_slot, **key),
                            (value_var, &value_slot, **value),
                        ] {
                            let access = if ty.is_list() || ty.is_place() {
                                Access::Borrowed
                            } else {
                                Access::Own
                            };
                            self.bind_with_access(&var.name, slot.clone(), ty, access);
                        }

                        let before = self.moved.clone();
                        self.iterating.push(name);
                        self.loop_depth += 1;
                        let lowered = self.block_stmts(&loop_stmt.body, source, params);
                        self.loop_depth -= 1;
                        self.iterating.pop();
                        let mut user_body = lowered?;
                        self.moved = before;

                        let key_read = read_bool(
                            **key,
                            container.read(cursor.read()),
                        );
                        let value_index =
                            mk_call("operator_add", vec![cursor.read(), mk_num("1")]);
                        let value_read = read_bool(
                            **value,
                            container.read(value_index),
                        );
                        let mut body = vec![
                            key_slot.write(key_read),
                            value_slot.write(value_read),
                        ];
                        body.append(&mut user_body);
                        body.push(cursor.write(mk_call(
                            "operator_add",
                            vec![cursor.read(), mk_num("2")],
                        )));
                        let done = mk_call(
                            "operator_gt",
                            vec![cursor.read(), container.length()],
                        );
                        Ok(vec![
                            cursor.write(mk_num("1")),
                            key_slot.write(mk_num("0")),
                            value_slot.write(mk_num("0")),
                            mk_block("control_repeat_until", vec![done], body),
                        ])
                    }
                    (Ty::List(_), _) => Err(Error::new(
                        source
                            .error(
                                loop_stmt.vars[0].span.pos,
                                "a list loop binds one variable",
                            )
                            .span(loop_stmt.vars[0].span.len.max(1))
                            .note("write `for x in list { … }`, or walk a map as `for k, v in map { … }`"),
                    )),
                    (Ty::Map(..), _) => Err(Error::new(
                        source
                            .error(
                                loop_stmt.vars[0].span.pos,
                                "a map loop binds two variables, a key and a value",
                            )
                            .span(loop_stmt.vars[0].span.len.max(1))
                            .note("write `for k, v in map { … }`"),
                    )),
                    _ => Err(Error::new(
                        source.error(loop_stmt.span.pos, "a `for` loop walks a list or map"),
                    )),
                }
            }
        }
    }

    /// The declared list or map a `for` loop walks.
    fn iterable(&mut self, expr: &Expr, source: &Rc<Source>) -> Result<(String, Container, Ty)> {
        let Expr::Name(path) = expr else {
            return Err(Error::new(
                source
                    .error(expr.span().pos, "a `for` loop walks a declared list or map")
                    .span(expr.span().len.max(1))
                    .note("containers are named places; write the list or map's name"),
            ));
        };
        if !path.is_single() {
            return Err(Error::new(source.error(
                path.span.pos,
                format!("`{}` is not a value", path.display()),
            )));
        }
        let name = path.last().name.clone();
        self.reject_unsubstituted(&name, path.span, source)?;
        let ty = self
            .declared_ty(&name)
            .ok_or_else(|| self.unknown_name(&name, path.span, source))?;
        if !ty.is_list() {
            return Err(Error::new(
                source
                    .error(
                        path.span.pos,
                        format!(
                            "`{name}` is `{}`, and a `for` loop walks a list or map",
                            ty.name()
                        ),
                    )
                    .span(path.span.len.max(1))
                    .note("count numbers with a range: `for i in 0..n { … }`"),
            ));
        }
        let container = self.container_of(&name, source, path.span)?;
        Ok((name, container, ty))
    }

    /// Refuse a write to a container while a `for` loop is walking it.
    fn reject_iterated_write(&self, name: &str, span: Span, source: &Source) -> Result<()> {
        if !self.iterating.iter().any(|walked| walked == name) {
            return Ok(());
        }
        // A block-local binding of the same name shadows the container; writing
        // that binding does not touch the list or map the loop is reading.
        if let Some(binding) = self.lookup_scope(name) {
            if !binding.ty.is_list() {
                return Ok(());
            }
        }
        Err(Error::new(
            source
                .error(
                    span.pos,
                    format!("`{name}` cannot be changed while this `for` loop is walking it"),
                )
                .span(span.len.max(1))
                .note("the loop reads the list or map through the whole body")
                .note("collect the changes in another list, or walk a copy after the loop"),
        ))
    }

    /// Refuse a call whose function can change a container an open `for` loop
    /// is walking. Reading the container from a called function is allowed.
    fn reject_iterated_call(&self, name: &str, span: Span, source: &Source) -> Result<()> {
        let Some(writes) = self.fn_effects.get(name) else {
            return Ok(());
        };
        let Some(walked) = self
            .iterating
            .iter()
            .find(|walked| writes.contains(*walked))
        else {
            return Ok(());
        };
        Err(Error::new(
            source
                .error(
                    span.pos,
                    format!("`{name}` can change `{walked}` while this `for` loop is walking it"),
                )
                .span(span.len.max(1))
                .note(format!("`{name}` or a function it calls writes `{walked}`"))
                .note("the loop reads the list or map through the whole body")
                .note("collect the changes in another list, or walk a copy after the loop"),
        ))
    }

    /// The declared list or map a method receiver names, and where it lives.
    fn receiver(&mut self, expr: &Expr, source: &Rc<Source>) -> Result<(String, Container, Ty)> {
        // A container method borrows a container that already has an owner.
        // A fresh call result, literal or clone has no binding whose scope can
        // release it after the method finishes, so reject it instead of
        // leaking its heap cells.
        let temporary = matches!(expr, Expr::Call(_) | Expr::List { .. } | Expr::Map { .. })
            || matches!(
                expr,
                Expr::Method { name, .. } if name.name == "clone"
            );
        if temporary {
            return Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        format!(
                            "`{}` is a temporary list or map",
                            describe_expr(expr)
                        ),
                    )
                    .span(expr.span().len.max(1))
                    .note("bind it with `let` before calling a method on it, so its storage is released")
                    .note("methods borrow a container that has an owner"),
            ));
        }
        let (container, ty) = self.container_value(expr, source, &[])?;
        let name = match expr {
            Expr::Name(path) if path.is_single() => path.last().name.clone(),
            _ => describe_expr(expr),
        };
        Ok((name, container, ty))
    }

    /// Lower a value whose expected type may itself be a container.
    fn element_value(
        &mut self,
        expr: &Expr,
        want: Ty,
        what: &str,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<rasm::Expr> {
        if want.is_list() || matches!(want, Ty::Map(..)) {
            let lowered = self.lower_container_value(expr, want, source, params)?;
            expect(&lowered, want, what, source)?;
            return Ok(lowered.expr);
        }
        let value = self.expr(expr, source, params)?;
        expect(&value, want, what, source)?;
        Ok(value.expr)
    }

    /// The container a place-like expression names, as a computed handle.
    fn container_value(
        &mut self,
        expr: &Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<(Container, Ty)> {
        match expr {
            Expr::Name(path) if path.is_single() => {
                let name = path.last().name.clone();
                self.reject_unsubstituted(&name, path.span, source)?;
                if let Some(binding) = self.lookup_scope(&name) {
                    if !binding.ty.is_list() {
                        return Err(Error::new(
                            source
                                .error(
                                    path.span.pos,
                                    format!(
                                        "`{name}` is `{}`, and methods are for lists and maps",
                                        binding.ty.name()
                                    ),
                                )
                                .span(path.span.len),
                        ));
                    }
                    let Addr::Cell { cell, .. } = binding.addr;
                    if self.moved.contains(&cell) {
                        return Err(Error::new(
                            source
                                .error(
                                    path.span.pos,
                                    format!("`{name}` is used after it was moved"),
                                )
                                .span(path.span.len.max(1)),
                        ));
                    }
                    return Ok((
                        Container::Dynamic {
                            handle: binding.addr.read(),
                            space: Space::Heap,
                        },
                        binding.ty,
                    ));
                }
                let var = self
                    .locals
                    .iter()
                    .find(|v| v.name == name)
                    .or_else(|| self.globals.var(&name));
                let Some(var) = var else {
                    return Err(self.unknown_name(&name, path.span, source));
                };
                if !var.is_list {
                    return Err(Error::new(
                        source
                            .error(
                                path.span.pos,
                                format!(
                                    "`{name}` is `{}`, and methods are for lists and maps",
                                    var.ty.name()
                                ),
                            )
                            .span(path.span.len),
                    ));
                }
                if var.storage.is_scratch() {
                    return Ok((Container::Scratch(name), var.ty));
                }
                Ok((
                    Container::Vms {
                        handle: var.cell,
                        space: if var.dynamic {
                            Space::Heap
                        } else {
                            Space::Fixed
                        },
                    },
                    var.ty,
                ))
            }
            Expr::Field { .. } => {
                let (addr, ty) = self.place(expr, source)?;
                if !ty.is_list() {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!(
                                    "`{}` is `{}`, which is not a list or map",
                                    describe_expr(expr),
                                    ty.name()
                                ),
                            )
                            .span(expr.span().len.max(1)),
                    ));
                }
                Ok((
                    Container::Dynamic {
                        handle: addr.read(),
                        space: Space::Heap,
                    },
                    ty,
                ))
            }
            Expr::Index { list, index, span } => {
                let (container, base) = self.container_value(list, source, params)?;
                let Ty::List(element) = base else {
                    return Err(Error::new(
                        source
                            .error(span.pos, format!("`{}` is a map", describe_expr(list)))
                            .span(span.len.max(1))
                            .note("a map is read with `name.get(key)`"),
                    ));
                };
                if !element.is_list() {
                    return Err(Error::new(
                        source
                            .error(
                                span.pos,
                                format!(
                                    "an item of `{}` is `{}`, not a list or map",
                                    describe_expr(list),
                                    element.name()
                                ),
                            )
                            .span(span.len.max(1)),
                    ));
                }
                let lowered = self.expr(index, source, params)?;
                expect(&lowered, Ty::Num, "a list index", source)?;
                let position = self.scratch_index(lowered.expr);
                Ok((
                    Container::Dynamic {
                        handle: container.read(position),
                        space: Space::Heap,
                    },
                    *element,
                ))
            }
            Expr::Method {
                receiver,
                name,
                args,
                span,
            } => {
                if name.name == "clone" && args.is_empty() {
                    return Err(Error::new(
                        source
                            .error(expr.span().pos, "a cloned container is a temporary value")
                            .span(expr.span().len.max(1))
                            .note("bind it with `let` before using it as a place or receiver"),
                    ));
                }
                let value = self.method_expr(expr, receiver, name, args, source, params)?;
                if !value.ty.is_list() {
                    return Err(Error::new(
                        source
                            .error(
                                span.pos,
                                format!(
                                    "`{}` is `{}`, not a list or map",
                                    describe_expr(expr),
                                    value.ty.name()
                                ),
                            )
                            .span(span.len.max(1)),
                    ));
                }
                Ok((
                    Container::Dynamic {
                        handle: value.expr,
                        space: Space::Heap,
                    },
                    value.ty,
                ))
            }
            Expr::Call(_) => Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        "a container returned by a call is a temporary value",
                    )
                    .span(expr.span().len.max(1))
                    .note("bind it with `let` before using it as a place or receiver"),
            )),
            Expr::List { .. } | Expr::Map { .. } => Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        "a list or map literal is a temporary value",
                    )
                    .span(expr.span().len.max(1))
                    .note("bind it with `let` before using it as a place or receiver"),
            )),
            _ => Err(Error::new(
                source
                    .error(
                        expr.span().pos,
                        format!("`{}` is not a list or map", describe_expr(expr)),
                    )
                    .span(expr.span().len.max(1)),
            )),
        }
    }

    /// Infer the type of a list literal from its items.
    fn infer_container_ty(&self, expr: &Expr) -> Option<Ty> {
        match expr {
            Expr::List { items, .. } => {
                let first = items.first()?;
                let element = self.infer_value_ty(first)?;
                Some(Ty::list(element))
            }
            Expr::Map { entries, .. } => {
                let (key, value) = entries.first()?;
                Some(Ty::map(
                    self.infer_value_ty(key)?,
                    self.infer_value_ty(value)?,
                ))
            }
            _ => None,
        }
    }

    fn infer_value_ty(&self, expr: &Expr) -> Option<Ty> {
        match expr {
            Expr::Number { .. } => Some(Ty::Num),
            Expr::Str { .. } => Some(Ty::Str),
            Expr::Bool { .. } => Some(Ty::Bool),
            Expr::List { .. } => self.infer_container_ty(expr),
            Expr::Map { .. } => self.infer_container_ty(expr),
            Expr::Name(path) if path.is_single() => {
                let name = &path.last().name;
                if let Some(binding) = self.lookup_scope(name) {
                    Some(binding.ty)
                } else if let Some(constant) = self.consts.get(name) {
                    Some(match constant.kind {
                        ast::LiteralKind::Number(_) => Ty::Num,
                        ast::LiteralKind::Str(_) => Ty::Str,
                        ast::LiteralKind::Bool(_) => Ty::Bool,
                    })
                } else {
                    self.locals
                        .iter()
                        .find(|v| &v.name == name)
                        .or_else(|| self.globals.var(name))
                        .map(|var| var.ty)
                }
            }
            _ => None,
        }
    }

    /// A fresh empty container in the heap.
    fn fresh_container(&mut self) -> rasm::Expr {
        self.helper_value(Helper::Alloc, 0, Space::Heap, Vec::new())
    }

    /// Lower a value whose expected type is a list or map.
    fn lower_container_value(
        &mut self,
        expr: &Expr,
        want: Ty,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        match expr {
            Expr::List { items, span } => match want {
                Ty::List(element) => {
                    let handle = self.fresh_container();
                    let container = Container::Dynamic {
                        handle: handle.clone(),
                        space: Space::Heap,
                    };
                    for item in items {
                        let value =
                            self.element_value(item, *element, "a list item", source, params)?;
                        let push = self.container_push(&container, value);
                        self.pre.push(push);
                    }
                    Ok(Typed {
                        expr: handle,
                        ty: want,
                        span: *span,
                    })
                }
                Ty::Map(..) if items.is_empty() => {
                    let handle = self.fresh_container();
                    Ok(Typed {
                        expr: handle,
                        ty: want,
                        span: *span,
                    })
                }
                Ty::Map(..) => Err(Error::new(
                    source
                        .error(span.pos, "a map starts as `[]`")
                        .span(span.len.max(1)),
                )),
                _ => Err(Error::new(
                    source
                        .error(
                            span.pos,
                            format!("expected `{}`, found a list literal", want.name()),
                        )
                        .span(span.len.max(1)),
                )),
            },
            Expr::Map { entries, span } => {
                let Ty::Map(key_ty, value_ty) = want else {
                    return Err(Error::new(
                        source
                            .error(
                                span.pos,
                                format!("expected `{}`, found a map literal", want.name()),
                            )
                            .span(span.len.max(1)),
                    ));
                };
                let handle = self.fresh_container();
                let container = Container::Dynamic {
                    handle: handle.clone(),
                    space: Space::Heap,
                };
                for (key, value) in entries {
                    let key = self.element_value(key, *key_ty, "a map key", source, params)?;
                    let value =
                        self.element_value(value, *value_ty, "a map value", source, params)?;
                    let key_push = self.container_push(&container, key);
                    self.pre.push(key_push);
                    let value_push = self.container_push(&container, value);
                    self.pre.push(value_push);
                }
                Ok(Typed {
                    expr: handle,
                    ty: want,
                    span: *span,
                })
            }
            Expr::Call(_) => {
                let value = self.expr(expr, source, params)?;
                expect(&value, want, "a container value", source)?;
                Ok(value)
            }
            Expr::Method { name, args, .. } if name.name == "clone" && args.is_empty() => {
                let value = self.expr(expr, source, params)?;
                expect(&value, want, "a container value", source)?;
                Ok(value)
            }
            _ => {
                let (_, ty) = self.container_value(expr, source, params)?;
                let checked = Typed {
                    expr: mk_num("0"),
                    ty,
                    span: expr.span(),
                };
                expect(&checked, want, "a container value", source)?;
                let Expr::Name(path) = expr else {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                "this container is a borrowed place, not an owned value",
                            )
                            .span(expr.span().len.max(1))
                            .note("copy it with `.clone()` to take ownership"),
                    ));
                };
                if !path.is_single() {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                "a qualified name is not an owned container",
                            )
                            .span(expr.span().len.max(1)),
                    ));
                }
                let name = path.last().name.clone();
                let Some(local) = self.lookup_scope(&name) else {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!(
                                    "`{name}` is shared top-level state, so it cannot be moved"
                                ),
                            )
                            .span(expr.span().len.max(1))
                            .note("call `.clone()` to make an owned local copy"),
                    ));
                };
                if local.access != Access::Own {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!("cannot move out of `{name}`, which is borrowed"),
                            )
                            .span(expr.span().len.max(1))
                            .note("a `&T`, `&mut T` or loop binding is borrowed; call `.clone()` to make an owned copy"),
                    ));
                }
                if !self.allow_outer_move && local.depth < self.loop_depth {
                    return Err(Error::new(
                        source
                            .error(
                                expr.span().pos,
                                format!("`{name}` cannot be moved inside a loop because a later iteration could run again"),
                            )
                            .span(expr.span().len.max(1))
                            .note("copy it with `.clone()` inside the loop, or move it after the loop"),
                    ));
                }
                let Addr::Cell { cell, .. } = local.addr;
                let source_addr = local.addr;
                // Move through a temporary and clear the source before the
                // destination is written. Scope cells outlive their scope and
                // may be visited by another drop, so the old handle must not
                // stay behind to alias a container that has been freed.
                let (temp, init) = self.temp_cell(source_addr.read());
                self.pre.push(init);
                self.pre.push(source_addr.write(mk_num("0")));
                self.moved.insert(cell);
                Ok(Typed {
                    expr: temp.read(),
                    ty: want,
                    span: expr.span(),
                })
            }
        }
    }

    /// `receiver.method(args);` — the VMS methods that are statements.
    fn method_stmt(
        &mut self,
        stmt: &ast::MethodStmt,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        let (name, container, ty) = self.receiver(&stmt.receiver, source)?;
        let method = stmt.name.name.as_str();
        if mutating_method(method) {
            if let Some(root) = root_name(&stmt.receiver) {
                self.reject_shared_write(root, stmt.name.span, source)?;
                self.reject_iterated_write(root, stmt.name.span, source)?;
            }
            self.reject_shared_write(&name, stmt.name.span, source)?;
            self.reject_iterated_write(&name, stmt.name.span, source)?;
        }
        let arg = |at: usize, this: &mut Self| -> Result<Typed> {
            let Some(expr) = stmt.args.get(at) else {
                return Err(method_arity(source, &stmt.name, method, ty));
            };
            this.expr(expr, source, params)
        };
        if stmt.args.len() > 2 {
            return Err(method_arity(source, &stmt.name, method, ty));
        }
        match (ty, method) {
            (Ty::List(element), "push") if stmt.args.len() == 1 => {
                let value = self.element_value(
                    &stmt.args[0],
                    *element,
                    "the pushed value",
                    source,
                    params,
                )?;
                Ok(vec![self.container_push(&container, value)])
            }
            (Ty::List(element), "insert") if stmt.args.len() == 2 => {
                let index = arg(0, self)?;
                expect(&index, Ty::Num, "the position", source)?;
                let value = self.element_value(
                    &stmt.args[1],
                    *element,
                    "the inserted value",
                    source,
                    params,
                )?;
                let index = self.scratch_index(index.expr);
                Ok(vec![self.container_insert(&container, index, value)])
            }
            (Ty::List(element), "remove") if stmt.args.len() == 1 => {
                let index = arg(0, self)?;
                expect(&index, Ty::Num, "the position", source)?;
                let index = self.scratch_index(index.expr);
                if self.owns_heap(*element) && (element.is_list() || matches!(element, Ty::Map(..)))
                {
                    let (at, at_init) = self.temp_cell(index);
                    let valid = op(
                        "operator_and",
                        op("operator_gt", at.read(), mk_num("0")),
                        un(
                            "operator_not",
                            op("operator_gt", at.read(), container.length()),
                        ),
                    );
                    let drop = self.drop_element_handle(container.read(at.read()), *element);
                    Ok(vec![
                        at_init,
                        mk_block("control_if", vec![valid], drop),
                        self.container_remove(&container, at.read()),
                    ])
                } else {
                    Ok(vec![self.container_remove(&container, index)])
                }
            }
            (Ty::List(element), "clear") if stmt.args.is_empty() => {
                if self.owns_heap(*element) && (element.is_list() || matches!(element, Ty::Map(..)))
                {
                    let mut out = self.drop_children(&container, ty);
                    out.push(self.container_clear(&container));
                    Ok(out)
                } else {
                    Ok(vec![self.container_clear(&container)])
                }
            }
            (Ty::List(element), "pop") if stmt.args.is_empty() => {
                if self.owns_heap(*element) && (element.is_list() || matches!(element, Ty::Map(..)))
                {
                    let len = container.length();
                    let drop = self.drop_element_handle(container.read(len.clone()), *element);
                    Ok(vec![
                        mk_block(
                            "control_if",
                            vec![op("operator_gt", len, mk_num("0"))],
                            drop,
                        ),
                        self.container_pop(&container),
                    ])
                } else {
                    Ok(vec![self.container_pop(&container)])
                }
            }
            (Ty::List(element), "set") if stmt.args.len() == 2 => {
                let index = arg(0, self)?;
                expect(&index, Ty::Num, "the position", source)?;
                let value =
                    self.element_value(&stmt.args[1], *element, "the new value", source, params)?;
                let index = self.scratch_index(index.expr);
                if self.owns_heap(*element) && (element.is_list() || matches!(element, Ty::Map(..)))
                {
                    let (at, at_init) = self.temp_cell(index);
                    let valid = op(
                        "operator_and",
                        op("operator_gt", at.read(), mk_num("0")),
                        un(
                            "operator_not",
                            op("operator_gt", at.read(), container.length()),
                        ),
                    );
                    let drop = self.drop_element_handle(container.read(at.read()), *element);
                    Ok(vec![
                        at_init,
                        mk_block("control_if", vec![valid], drop),
                        container.write(at.read(), value),
                    ])
                } else {
                    Ok(vec![container.write(index, value)])
                }
            }
            (Ty::List(_), "reverse") if stmt.args.is_empty() => {
                let (front, front_init) = self.temp_cell(mk_num("1"));
                let (back, back_init) = self.temp_cell(container.length());
                let (held, held_init) = self.temp_cell(mk_num("0"));
                let body = vec![
                    held.write(container.read(front.read())),
                    container.write(front.read(), container.read(back.read())),
                    container.write(back.read(), held.read()),
                    front.write(mk_call("operator_add", vec![front.read(), mk_num("1")])),
                    back.write(mk_call("operator_subtract", vec![back.read(), mk_num("1")])),
                ];
                let done = mk_call(
                    "operator_not",
                    vec![mk_call("operator_lt", vec![front.read(), back.read()])],
                );
                Ok(vec![
                    front_init,
                    back_init,
                    held_init,
                    mk_block("control_repeat_until", vec![done], body),
                ])
            }
            (Ty::List(element), "extend") if stmt.args.len() == 1 => {
                let (other_name, other, other_ty) = self.receiver(&stmt.args[0], source)?;
                if other_ty != ty {
                    return Err(Error::new(
                        source
                            .error(
                                stmt.args[0].span().pos,
                                format!(
                                    "`extend` needs another `{}`, found `{}`",
                                    ty.name(),
                                    other_ty.name()
                                ),
                            )
                            .span(stmt.args[0].span().len.max(1)),
                    ));
                }
                if other_name == name {
                    return Err(Error::new(
                        source
                            .error(
                                stmt.name.span.pos,
                                format!("`{name}` cannot be extended with itself"),
                            )
                            .span(stmt.name.span.len.max(1))
                            .note("copy the items to another list first if doubling is the aim"),
                    ));
                }
                let (cursor, cursor_init) = self.temp_cell(mk_num("1"));
                let mut body = Vec::new();
                if self.owns_heap(*element) && (element.is_list() || matches!(element, Ty::Map(..)))
                {
                    let src_child = Container::Dynamic {
                        handle: other.read(cursor.read()),
                        space: Space::Heap,
                    };
                    let mark = self.pre.len();
                    let fresh = self.fresh_container();
                    body.extend(self.pre.split_off(mark));
                    let dst = Container::Dynamic {
                        handle: fresh.clone(),
                        space: Space::Heap,
                    };
                    self.clone_container_into(&src_child, *element, &dst, source, &mut body)?;
                    body.push(self.container_push(&container, fresh));
                } else {
                    body.push(self.container_push(&container, other.read(cursor.read())));
                }
                body.push(cursor.write(mk_call("operator_add", vec![cursor.read(), mk_num("1")])));
                let done = mk_call("operator_gt", vec![cursor.read(), other.length()]);
                Ok(vec![
                    cursor_init,
                    mk_block("control_repeat_until", vec![done], body),
                ])
            }
            (Ty::Map(key, value), "clear") if stmt.args.is_empty() => {
                let nested = ((key.is_list() || matches!(key, Ty::Map(..)))
                    && self.owns_heap(*key))
                    || ((value.is_list() || matches!(value, Ty::Map(..)))
                        && self.owns_heap(*value));
                if nested {
                    let mut out = self.drop_children(&container, ty);
                    out.push(self.container_clear(&container));
                    Ok(out)
                } else {
                    Ok(vec![self.container_clear(&container)])
                }
            }
            (Ty::Map(key, value), "set") if stmt.args.len() == 2 => {
                let k = if self.owns_heap(*key) && (key.is_list() || matches!(key, Ty::Map(..))) {
                    self.element_value(&stmt.args[0], *key, "the key", source, params)?
                } else {
                    let k = arg(0, self)?;
                    expect(&k, *key, "the key", source)?;
                    k.expr
                };
                let v = if self.owns_heap(*value)
                    && (value.is_list() || matches!(value, Ty::Map(..)))
                {
                    self.element_value(&stmt.args[1], *value, "the value", source, params)?
                } else {
                    let v = arg(1, self)?;
                    expect(&v, *value, "the value", source)?;
                    v.expr
                };
                // Where the key is, once: the test and the write both need it.
                let found = self.container_index(&container, k.clone());
                let value_at = mk_call("operator_add", vec![found.clone(), mk_num("1")]);
                let mut yes = if self.owns_heap(*value)
                    && (value.is_list() || matches!(value, Ty::Map(..)))
                {
                    self.drop_element_handle(container.read(value_at.clone()), *value)
                } else {
                    Vec::new()
                };
                yes.push(container.write(value_at, v.clone()));
                let no = vec![
                    self.container_push(&container, k),
                    self.container_push(&container, v),
                ];
                Ok(vec![mk_block_else(
                    "control_if_else",
                    vec![mk_call("operator_gt", vec![found, mk_num("0")])],
                    yes,
                    no,
                )])
            }
            (Ty::Map(key, value), "remove") if stmt.args.len() == 1 => {
                let k = if self.owns_heap(*key) && (key.is_list() || matches!(key, Ty::Map(..))) {
                    self.element_value(&stmt.args[0], *key, "the key", source, params)?
                } else {
                    let k = arg(0, self)?;
                    expect(&k, *key, "the key", source)?;
                    k.expr
                };
                let found = self.container_index(&container, k);
                // The value follows its key, so deleting the key twice removes
                // the pair.
                let mut yes = Vec::new();
                if self.owns_heap(*key) && (key.is_list() || matches!(key, Ty::Map(..))) {
                    yes.extend(self.drop_element_handle(container.read(found.clone()), *key));
                }
                if self.owns_heap(*value) && (value.is_list() || matches!(value, Ty::Map(..))) {
                    let value_at = mk_call("operator_add", vec![found.clone(), mk_num("1")]);
                    yes.extend(self.drop_element_handle(container.read(value_at), *value));
                }
                yes.push(self.container_remove(&container, found.clone()));
                yes.push(self.container_remove(&container, found.clone()));
                Ok(vec![mk_block(
                    "control_if",
                    vec![mk_call("operator_gt", vec![found, mk_num("0")])],
                    yes,
                )])
            }
            _ => Err(no_such_method(source, &stmt.name, method, ty, false)),
        }
    }

    /// `receiver.method(args)` — the VMS methods that are values.
    fn method_expr(
        &mut self,
        expr: &Expr,
        receiver: &Expr,
        name: &Ident,
        args: &[Expr],
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        let (_receiver_name, container, ty) = self.receiver(receiver, source)?;
        let method = name.name.as_str();
        let value_of = |this: &mut Self, at: usize| -> Result<Typed> {
            let Some(arg) = args.get(at) else {
                return Err(method_arity(source, name, method, ty));
            };
            this.expr(arg, source, params)
        };
        match (ty, method, args.len()) {
            (Ty::List(_), "len", 0) => Ok(Typed {
                expr: container.length(),
                ty: Ty::Num,
                span: expr.span(),
            }),
            (Ty::List(element), "contains", 1) => {
                let value = value_of(self, 0)?;
                expect(&value, *element, "the value", source)?;
                let found = self.container_index(&container, value.expr);
                Ok(Typed {
                    expr: mk_call("operator_gt", vec![found, mk_num("0")]),
                    ty: Ty::Bool,
                    span: expr.span(),
                })
            }
            (Ty::List(element), "index_of", 1) => {
                let value = value_of(self, 0)?;
                expect(&value, *element, "the value", source)?;
                let found = self.container_index(&container, value.expr);
                Ok(Typed {
                    expr: self.user_index(found),
                    ty: Ty::Num,
                    span: expr.span(),
                })
            }
            (Ty::List(element), "at", 1) => {
                let index = value_of(self, 0)?;
                expect(&index, Ty::Num, "the position", source)?;
                let index = self.scratch_index(index.expr);
                let expr_out = container.read(index);
                Ok(Typed {
                    expr: if element.is_list() || matches!(*element, Ty::Map(..)) {
                        expr_out
                    } else {
                        read_bool(*element, expr_out)
                    },
                    ty: *element,
                    span: expr.span(),
                })
            }
            (Ty::List(element), "first", 0) => {
                let expr_out = container.read(mk_num("1"));
                Ok(Typed {
                    expr: if element.is_list() || matches!(*element, Ty::Map(..)) {
                        expr_out
                    } else {
                        read_bool(*element, expr_out)
                    },
                    ty: *element,
                    span: expr.span(),
                })
            }
            // The last item is the one at the list's length, which the run
            // keeps, so it is one read at a computed index — not a loop.
            (Ty::List(element), "last", 0) => {
                let expr_out = container.read(container.length());
                Ok(Typed {
                    expr: if element.is_list() || matches!(*element, Ty::Map(..)) {
                        expr_out
                    } else {
                        read_bool(*element, expr_out)
                    },
                    ty: *element,
                    span: expr.span(),
                })
            }
            // The whole list as one string.
            (Ty::List(element), "text", 0) => Ok(Typed {
                expr: self.container_text(&container, *element),
                ty: Ty::Str,
                span: expr.span(),
            }),
            (Ty::List(_), "is_empty", 0) => Ok(Typed {
                expr: mk_call("operator_equals", vec![container.length(), mk_num("0")]),
                ty: Ty::Bool,
                span: expr.span(),
            }),
            (Ty::Map(..), "is_empty", 0) => Ok(Typed {
                expr: mk_call("operator_equals", vec![container.length(), mk_num("0")]),
                ty: Ty::Bool,
                span: expr.span(),
            }),
            (Ty::Map(..), "len", 0) => Ok(Typed {
                expr: mk_call("operator_divide", vec![container.length(), mk_num("2")]),
                ty: Ty::Num,
                span: expr.span(),
            }),
            (Ty::Map(key, _), "has", 1) => {
                let k = value_of(self, 0)?;
                expect(&k, *key, "the key", source)?;
                let found = self.container_index(&container, k.expr);
                Ok(Typed {
                    expr: mk_call("operator_gt", vec![found, mk_num("0")]),
                    ty: Ty::Bool,
                    span: expr.span(),
                })
            }
            (Ty::Map(key, value), "get", 1) => {
                let k = value_of(self, 0)?;
                expect(&k, *key, "the key", source)?;
                // A missing key has position zero, and `item 1 of` a map is
                // its first *key*, so the read is guarded by a test. The two
                // cells are the cost of a table whose keys are not indices.
                let found = self.container_index(&container, k.expr);
                let (slot, slot_init) = self.temp_cell(mk_str(""));
                self.pre.push(slot_init);
                self.pre.push(mk_block(
                    "control_if",
                    vec![mk_call("operator_gt", vec![found.clone(), mk_num("0")])],
                    vec![slot
                        .write(container.read(mk_call("operator_add", vec![found, mk_num("1")])))],
                ));
                Ok(Typed {
                    expr: if value.is_list() || matches!(*value, Ty::Map(..)) {
                        slot.read()
                    } else {
                        read_bool(*value, slot.read())
                    },
                    ty: *value,
                    span: expr.span(),
                })
            }
            (Ty::Map(key, value), "get_or", 2) => {
                let k = value_of(self, 0)?;
                expect(&k, *key, "the key", source)?;
                let fallback = value_of(self, 1)?;
                expect(&fallback, *value, "the fallback value", source)?;
                let found = self.container_index(&container, k.expr);
                let (slot, slot_init) = self.temp_cell(fallback.expr);
                self.pre.push(slot_init);
                self.pre.push(mk_block(
                    "control_if",
                    vec![mk_call("operator_gt", vec![found.clone(), mk_num("0")])],
                    vec![
                        slot.write(if value.is_list() || matches!(*value, Ty::Map(..)) {
                            container.read(mk_call("operator_add", vec![found, mk_num("1")]))
                        } else {
                            read_bool(
                                *value,
                                container.read(mk_call("operator_add", vec![found, mk_num("1")])),
                            )
                        }),
                    ],
                ));
                Ok(Typed {
                    expr: if value.is_list() || matches!(*value, Ty::Map(..)) {
                        slot.read()
                    } else {
                        read_bool(*value, slot.read())
                    },
                    ty: *value,
                    span: expr.span(),
                })
            }
            (ty, "clone", 0) if ty.is_list() || matches!(ty, Ty::Map(..)) => {
                self.clone_container(&container, ty, expr.span(), source)
            }
            _ => Err(no_such_method(source, name, method, ty, true)),
        }
    }

    /// Deep-copy a list or map into a fresh heap container.
    fn clone_container(
        &mut self,
        container: &Container,
        ty: Ty,
        span: Span,
        source: &Rc<Source>,
    ) -> Result<Typed> {
        let mark = self.pre.len();
        let fresh = self.fresh_container();
        let mut out = self.pre.split_off(mark);
        let dst = Container::Dynamic {
            handle: fresh.clone(),
            space: Space::Heap,
        };
        self.clone_container_into(container, ty, &dst, source, &mut out)?;
        self.pre.extend(out);
        Ok(Typed {
            expr: fresh,
            ty,
            span,
        })
    }

    /// Emit the copy loop for one container into `out`.
    fn clone_container_into(
        &mut self,
        src: &Container,
        ty: Ty,
        dst: &Container,
        source: &Rc<Source>,
        out: &mut Vec<rasm::Stmt>,
    ) -> Result<()> {
        let (length, length_init) = self.temp_cell(src.length());
        let (cursor, cursor_init) = self.temp_cell(mk_num("1"));
        let mut body = Vec::new();
        let step = match ty {
            Ty::List(element) => {
                if matches!(*element, Ty::Struct(_)) {
                    return Err(Error::new(
                        source.error(Pos::default(), "a container of structs is not supported"),
                    ));
                }
                let value = if element.is_list() || matches!(*element, Ty::Map(..)) {
                    let src_child = Container::Dynamic {
                        handle: src.read(cursor.read()),
                        space: Space::Heap,
                    };
                    let mark = self.pre.len();
                    let fresh = self.fresh_container();
                    body.extend(self.pre.split_off(mark));
                    let child = Container::Dynamic {
                        handle: fresh.clone(),
                        space: Space::Heap,
                    };
                    self.clone_container_into(&src_child, *element, &child, source, &mut body)?;
                    fresh
                } else {
                    read_bool(*element, src.read(cursor.read()))
                };
                body.push(self.container_push(dst, value));
                1
            }
            Ty::Map(key, value_ty) => {
                let key_read = if key.is_list() || matches!(*key, Ty::Map(..)) {
                    let src_child = Container::Dynamic {
                        handle: src.read(cursor.read()),
                        space: Space::Heap,
                    };
                    let mark = self.pre.len();
                    let fresh = self.fresh_container();
                    body.extend(self.pre.split_off(mark));
                    let child = Container::Dynamic {
                        handle: fresh.clone(),
                        space: Space::Heap,
                    };
                    self.clone_container_into(&src_child, *key, &child, source, &mut body)?;
                    fresh
                } else {
                    read_bool(*key, src.read(cursor.read()))
                };
                body.push(self.container_push(dst, key_read));
                let value = if value_ty.is_list() || matches!(*value_ty, Ty::Map(..)) {
                    let src_child = Container::Dynamic {
                        handle: src.read(mk_call("operator_add", vec![cursor.read(), mk_num("1")])),
                        space: Space::Heap,
                    };
                    let mark = self.pre.len();
                    let fresh = self.fresh_container();
                    body.extend(self.pre.split_off(mark));
                    let child = Container::Dynamic {
                        handle: fresh.clone(),
                        space: Space::Heap,
                    };
                    self.clone_container_into(&src_child, *value_ty, &child, source, &mut body)?;
                    fresh
                } else {
                    read_bool(
                        *value_ty,
                        src.read(mk_call("operator_add", vec![cursor.read(), mk_num("1")])),
                    )
                };
                body.push(self.container_push(dst, value));
                2
            }
            _ => {
                return Err(Error::new(
                    source.error(Pos::default(), "cannot copy a non-container"),
                ));
            }
        };
        body.push(cursor.write(mk_call(
            "operator_add",
            vec![cursor.read(), mk_num(step.to_string())],
        )));
        let done = mk_call("operator_gt", vec![cursor.read(), length.read()]);
        out.push(length_init);
        out.push(cursor_init);
        out.push(mk_block("control_repeat_until", vec![done], body));
        Ok(())
    }

    fn variable_ty(&self, name: &str, source: &Source, span: Span) -> Result<Ty> {
        if let Some(var) = self.locals.iter().find(|v| v.name == name) {
            if var.is_list {
                return Err(list_where_scalar(source, span, name));
            }
            return Ok(var.ty);
        }
        if let Some(var) = self.globals.var(name) {
            if var.is_list {
                return Err(list_where_scalar(source, span, name));
            }
            return Ok(var.ty);
        }
        Err(Error::new(
            source
                .error(span.pos, format!("there is no variable called `{name}`"))
                .span(span.len)
                .note("declare it with `let name: num = 0;`"),
        ))
    }

    fn list_element(&self, name: &str, source: &Source, span: Span) -> Result<Ty> {
        if let Some(var) = self.locals.iter().find(|v| v.name == name) {
            if let Some(element) = var.ty.element() {
                return Ok(element);
            }
        }
        if let Some(var) = self.globals.var(name) {
            if let Some(element) = var.ty.element() {
                return Ok(element);
            }
        }
        Err(Error::new(
            source
                .error(span.pos, format!("there is no list called `{name}`"))
                .span(span.len)
                .note("declare it with `let name: list<num> = [];`"),
        ))
    }

    /// How many times an expression may be evaluated, structurally.
    fn purity_of(&self, expr: &Expr) -> Purity {
        match expr {
            Expr::Number { .. } | Expr::Str { .. } | Expr::Bool { .. } => Purity::Pure,
            Expr::Param(_) => Purity::Pure,
            Expr::Name(path) => {
                if !path.is_single() {
                    return Purity::Pure;
                }
                let name = &path.last().name;
                if self.lookup_scope(name).is_some() {
                    // A `let` copies its value into its cell once, so reading the
                    // cell twice cannot disagree with itself.
                    Purity::Pure
                } else if self.consts.contains_key(name) {
                    Purity::Pure
                } else if self.locals.iter().any(|v| &v.name == name)
                    || self.globals.var(name).is_some()
                {
                    Purity::Sampled
                } else {
                    // A parameter reporter is pure.
                    Purity::Pure
                }
            }
            Expr::Call(call) => {
                if call.callee.is_single() {
                    let name = call.callee.last().name.as_str();
                    // A conversion is as pure as what it converts: it is a retype.
                    if (name == "num" || name == "str") && call.args.len() == 1 {
                        return self.purity_of(&call.args[0]);
                    }
                    // A call to an `fn` is as pure as its argument, which we
                    // cannot see here; be conservative.
                    return Purity::Sampled;
                }
                match self.split_std(&call.callee) {
                    Some((module, name)) => match stdlib::opcode_for(&module, &name) {
                        Some(opcode) => purity::of(opcode),
                        None => Purity::Sampled,
                    },
                    None => Purity::Sampled,
                }
            }
            Expr::Index { .. } => Purity::Sampled,
            Expr::Field { base, .. } => self.purity_of(base),
            Expr::Method { receiver, name, .. } => {
                // `get` writes two cells of its own, so it must not be copied;
                // every other method is as pure as what it is called on.
                if name.name == "get" {
                    Purity::Effectful
                } else {
                    self.purity_of(receiver)
                }
            }
            Expr::Struct { .. } => Purity::Effectful,
            Expr::List { .. } => Purity::Effectful,
            Expr::Map { .. } => Purity::Effectful,
            Expr::Unary { operand, .. } => self.purity_of(operand),
            Expr::Binary { lhs, rhs, .. } => self.purity_of(lhs).max(self.purity_of(rhs)),
            Expr::Interpolated { parts, .. } => parts
                .iter()
                .map(|part| match part {
                    ast::InterpPart::Text(_) => Purity::Pure,
                    ast::InterpPart::Hole(expr) => self.purity_of(expr),
                })
                .max()
                .unwrap_or(Purity::Pure),
            Expr::Macro(_) => Purity::Sampled,
        }
    }

    // -- macros -----------------------------------------------------------

    fn expand(
        &mut self,
        call: &ast::MacroCall,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<(Expansion, Rc<MacroDef>)> {
        let name = call.name.name.clone();
        let candidates = self.macros.get(&name).cloned().unwrap_or_default();
        if candidates.is_empty() {
            return Err(Error::new(
                source
                    .error(call.name.span.pos, format!("cannot find a macro `{name}`"))
                    .span(call.name.span.len),
            )
            .note(format!(
                "`{name}!(…)` calls a macro; `{name}(…)` calls a function or standard block"
            )));
        }
        let given = call.args.len();
        let Some(def) = candidates.iter().find(|def| def.accepts(given)).cloned() else {
            if let [only] = candidates.as_slice() {
                let expected: Vec<String> =
                    only.params.iter().map(|p| p.name.name.clone()).collect();
                return Err(Error::new(
                    source
                        .error(
                            call.span.pos,
                            format!(
                                "`{}` takes {} argument{}, but {} were given",
                                only.name,
                                only.required_args(),
                                if only.required_args() == 1 { "" } else { "s" },
                                given
                            ),
                        )
                        .span(call.span.len)
                        .note(format!("{} takes {}", only.name, expected.join(", ")))
                        .note(format!("it is declared as {}", only.signature())),
                ));
            }
            let signatures: Vec<String> = candidates.iter().map(|def| def.signature()).collect();
            return Err(Error::new(
                source
                    .error(
                        call.span.pos,
                        format!("`{name}` has no overload that takes {given} argument(s)"),
                    )
                    .span(call.span.len)
                    .note(format!("its overloads are {}", signatures.join("; "))),
            ));
        };
        // A macro is refused when its *definition* reaches itself. A call that
        // arrives through a substituted argument is the caller's code, not a
        // step of this expansion, so `for` inside `for` is not a cycle.
        if let Some(chain) = self.macro_cycles.get(&name) {
            return Err(Error::new(
                source
                    .error(
                        call.name.span.pos,
                        format!("`{name}` expands into itself"),
                    )
                    .span(call.name.span.len)
                    .note(format!("the cycle is {}", chain.join(" → ")))
                    .note("macro expansion must be acyclic; that is what makes every program cost a decidable number of blocks"),
            ));
        }
        if self.macro_depth >= MAX_EXPANSION_DEPTH {
            return Err(Error::new(
                source
                    .error(call.name.span.pos, format!("`{name}` expands too deeply"))
                    .span(call.name.span.len)
                    .note(format!("macro expansion may not nest more than {MAX_EXPANSION_DEPTH} deep"))
                    .note("macro expansion must be acyclic; that is what makes every program cost a decidable number of blocks"),
            ));
        }

        // Check the arguments against the declared parameter kinds. An omitted
        // trailing argument is filled from the parameter's default expression,
        // with the arguments already matched substituted for its `$` names.
        let mut subs: HashMap<String, ast::MacroArg> = HashMap::new();
        let empty_renames = HashMap::new();
        for (index, param) in def.params.iter().enumerate() {
            // A name written where the macro wants an `ident` is a name, not an
            // expression: `repeat_counted(step, 5)` reads better than making the
            // caller remember which parameters are mentions.
            let (arg, omitted) = match call.args.get(index) {
                Some(written) => (coerce_arg(&param.kind, written), false),
                None => {
                    let Some(default) = &param.default else {
                        unreachable!("the selected overload accepts this arity")
                    };
                    (
                        MacroArg::Expr(subst_expr(default, &subs, &empty_renames, &def)),
                        true,
                    )
                }
            };
            let ok = matches!(
                (&param.kind, &arg),
                (ast::MacroParamKind::Block, MacroArg::Block(_))
                    | (ast::MacroParamKind::Ident, MacroArg::Ident(_))
                    | (ast::MacroParamKind::Expr(_), MacroArg::Expr(_))
            );
            if !ok {
                return Err(Error::new(
                    source
                        .error(
                            if omitted {
                                call.span.pos
                            } else {
                                macro_arg_span(&arg).pos
                            },
                            format!(
                                "`{}` expects {} for `${}`, found {}",
                                def.name,
                                param.kind.describe(),
                                param.name.name,
                                describe_arg(&arg)
                            ),
                        )
                        .span(if omitted {
                            call.span.len
                        } else {
                            macro_arg_span(&arg).len
                        }),
                ));
            }
            if let (ast::MacroParamKind::Expr(Some(want)), MacroArg::Expr(expr)) =
                (&param.kind, &arg)
            {
                if self.macros.contains_key(&name) {
                    // The argument is lowered again where it is substituted, so
                    // this check must not leave effects behind.
                    let mark = self.pre.len();
                    let found = self.expr(expr, source, params)?.ty;
                    self.pre.truncate(mark);
                    if found != *want {
                        return Err(Error::new(
                            source
                                .error(
                                    expr.span().pos,
                                    format!(
                                        "`{}` expects `{}` for `${}`, found `{}`",
                                        def.name,
                                        want.name(),
                                        param.name.name,
                                        found.name()
                                    ),
                                )
                                .span(expr.span().len)
                                .note(format!("it is declared as {}", def.signature()))
                                .note(def.origin_note()),
                        ));
                    }
                }
            }
            subs.insert(param.name.name.clone(), arg);
        }

        // A substitution used in more than one statement of the expansion must
        // be safe to evaluate more than once.
        if let MacroBody::Stmts(body) = &def.body {
            for param in &def.params {
                if !matches!(param.kind, ast::MacroParamKind::Expr(_)) {
                    continue;
                }
                let uses = body
                    .iter()
                    .filter(|stmt| mentions_stmt(stmt, &param.name.name))
                    .count();
                if uses <= 1 {
                    continue;
                }
                let Some(MacroArg::Expr(expr)) = subs.get(&param.name.name) else {
                    continue;
                };
                let purity = self.purity_of(expr);
                if purity.may_be_duplicated() {
                    continue;
                }
                return Err(Error::new(
                    source
                        .error(
                            expr.span().pos,
                            format!(
                                "`{}` expands `${}` into {uses} statements, and {} is {}",
                                def.name,
                                param.name.name,
                                describe_expr(expr),
                                purity.name()
                            ),
                        )
                        .span(expr.span().len)
                        .note(format!("it is declared as {}", def.signature()))
                        .note("bind it once with `let`, or pass something the compiler can copy"),
                ));
            }
        }

        let renames = self.renames(&def);
        let expansion: Expansion = match &def.body {
            MacroBody::Expr(expr) => Expansion::Expr(subst_expr(expr, &subs, &renames, &def)),
            MacroBody::Stmts(body) => {
                let mut out = Vec::new();
                for stmt in body {
                    out.extend(subst_stmt(stmt, &subs, &renames, &def));
                }
                Expansion::Stmts(out)
            }
        };
        Ok((expansion, def))
    }

    /// Lower an expanded macro body: one nested expansion deeper, and inside a
    /// macro, so internal temporaries and `$name` targets are allowed.
    fn lower_macro_stmts(
        &mut self,
        stmts: &[Stmt],
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Vec<rasm::Stmt>> {
        self.macro_depth += 1;
        let saved = self.in_macro;
        self.in_macro = true;
        let result = self.stmts(stmts, source, params);
        self.in_macro = saved;
        self.macro_depth -= 1;
        result
    }

    /// Lower an expanded macro expression, one nested expansion deeper.
    fn lower_macro_expr(
        &mut self,
        expr: &Expr,
        source: &Rc<Source>,
        params: &[ParamInfo],
    ) -> Result<Typed> {
        self.macro_depth += 1;
        let result = self.expr(expr, source, params);
        self.macro_depth -= 1;
        result
    }

    /// The names the macro body introduces, mapped to fresh ones.
    ///
    /// This is what makes a macro hygienic: a name it declares is its own, and
    /// two expansions of the same macro cannot share a variable.
    fn renames(&mut self, def: &MacroDef) -> HashMap<String, String> {
        let mut declared: Vec<String> = Vec::new();
        collect_declared(&def.body, &mut declared);
        self.hygiene += 1;
        let index = self.hygiene;
        let mut map = HashMap::new();
        for name in declared {
            // A `$name` is either supplied by the caller — in which case it was
            // substituted away already — or a lowering error. Either way it is
            // not a temporary, so it is never renamed.
            if name.starts_with('$') {
                continue;
            }
            map.insert(name.clone(), format!("{name}__{}_{index}", def.name));
        }
        map
    }
}

// ---------------------------------------------------------------------------
// Substitution
// ---------------------------------------------------------------------------

fn subst_expr(
    expr: &Expr,
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
    def: &MacroDef,
) -> Expr {
    match expr {
        Expr::Param(ident) => match subs.get(&ident.name) {
            Some(MacroArg::Expr(expr)) => expr.clone(),
            Some(MacroArg::Ident(found)) => Expr::Name(ast::Path::single(Ident::new(
                found.name.clone(),
                found.span,
            ))),
            _ => Expr::Param(ident.clone()),
        },
        Expr::Name(path) => {
            let mut path = path.clone();
            if let Some(last) = path.segments.last_mut() {
                if let Some(fresh) = renames.get(&last.name) {
                    last.name = fresh.clone();
                }
            }
            Expr::Name(path)
        }
        Expr::Number { .. } | Expr::Str { .. } | Expr::Bool { .. } => expr.clone(),
        Expr::Call(call) => Expr::Call(ast::CallExpr {
            callee: rename_path(&call.callee, renames),
            args: call
                .args
                .iter()
                .map(|arg| subst_expr(arg, subs, renames, def))
                .collect(),
            span: call.span,
        }),
        Expr::Index { list, index, span } => Expr::Index {
            list: Box::new(subst_expr(list, subs, renames, def)),
            index: Box::new(subst_expr(index, subs, renames, def)),
            span: *span,
        },
        Expr::Unary { op, operand, span } => Expr::Unary {
            op: *op,
            operand: Box::new(subst_expr(operand, subs, renames, def)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr(lhs, subs, renames, def)),
            rhs: Box::new(subst_expr(rhs, subs, renames, def)),
            span: *span,
        },
        Expr::Interpolated { parts, span } => Expr::Interpolated {
            parts: parts
                .iter()
                .map(|part| match part {
                    ast::InterpPart::Text(text) => ast::InterpPart::Text(text.clone()),
                    ast::InterpPart::Hole(expr) => {
                        ast::InterpPart::Hole(subst_expr(expr, subs, renames, def))
                    }
                })
                .collect(),
            span: *span,
        },
        Expr::Macro(call) => Expr::Macro(subst_macro_call(call, subs, renames, def)),
        Expr::List { items, span } => Expr::List {
            items: items
                .iter()
                .map(|item| subst_expr(item, subs, renames, def))
                .collect(),
            span: *span,
        },
        Expr::Map { entries, span } => Expr::Map {
            entries: entries
                .iter()
                .map(|(key, value)| {
                    (
                        subst_expr(key, subs, renames, def),
                        subst_expr(value, subs, renames, def),
                    )
                })
                .collect(),
            span: *span,
        },
        Expr::Field { base, name, span } => Expr::Field {
            base: Box::new(subst_expr(base, subs, renames, def)),
            name: name.clone(),
            span: *span,
        },
        Expr::Method {
            receiver,
            name,
            args,
            span,
        } => Expr::Method {
            receiver: Box::new(subst_expr(receiver, subs, renames, def)),
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| subst_expr(arg, subs, renames, def))
                .collect(),
            span: *span,
        },
        Expr::Struct { name, fields, span } => Expr::Struct {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|(field, value)| (field.clone(), subst_expr(value, subs, renames, def)))
                .collect(),
            span: *span,
        },
    }
}

fn subst_macro_call(
    call: &ast::MacroCall,
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
    def: &MacroDef,
) -> ast::MacroCall {
    ast::MacroCall {
        name: call.name.clone(),
        args: call
            .args
            .iter()
            .map(|arg| match arg {
                MacroArg::Expr(expr) => MacroArg::Expr(subst_expr(expr, subs, renames, def)),
                MacroArg::Block(body) => MacroArg::Block(
                    body.iter()
                        .flat_map(|stmt| subst_stmt(stmt, subs, renames, def))
                        .collect(),
                ),
                MacroArg::Ident(ident) => MacroArg::Ident(ident.clone()),
                MacroArg::Param(ident) => match subs.get(&ident.name) {
                    Some(MacroArg::Ident(found)) => MacroArg::Ident(found.clone()),
                    Some(MacroArg::Expr(expr)) => MacroArg::Expr(expr.clone()),
                    _ => MacroArg::Param(ident.clone()),
                },
            })
            .collect(),
        span: call.span,
    }
}

/// A `$body` in statement position becomes the statements it stands for.
fn subst_stmt(
    stmt: &Stmt,
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
    def: &MacroDef,
) -> Vec<Stmt> {
    match stmt {
        Stmt::Param(ident) => match subs.get(&ident.name) {
            Some(MacroArg::Block(body)) => body.clone(),
            _ => Vec::new(),
        },
        Stmt::Let(decl) => vec![Stmt::Let(ast::LetStmt {
            name: subst_ident(&decl.name, subs, renames),
            ty: decl.ty,
            value: subst_expr(&decl.value, subs, renames, def),
            span: decl.span,
        })],
        Stmt::Var(decl) => {
            vec![Stmt::Var(ast::VarDecl {
                public: decl.public,
                name: subst_ident(&decl.name, subs, renames),
                ty: decl.ty,
                init: decl.init.clone(),
                // A statement `var` is a hygienic temporary, so it has no
                // decorators to carry through an expansion.
                decorators: Vec::new(),
                span: decl.span,
            })]
        }
        Stmt::Assign(assign) => vec![Stmt::Assign(ast::AssignStmt {
            target: subst_lvalue(&assign.target, subs, renames, def),
            value: subst_expr(&assign.value, subs, renames, def),
            span: assign.span,
        })],
        Stmt::CompoundAssign(assign) => vec![Stmt::CompoundAssign(ast::CompoundAssignStmt {
            target: subst_lvalue(&assign.target, subs, renames, def),
            op: assign.op,
            value: subst_expr(&assign.value, subs, renames, def),
            span: assign.span,
        })],
        Stmt::Return(ret) => vec![Stmt::Return(ast::ReturnStmt {
            value: ret
                .value
                .as_ref()
                .map(|value| subst_expr(value, subs, renames, def)),
            span: ret.span,
        })],
        Stmt::Call(call) => vec![Stmt::Call(ast::CallStmt {
            callee: rename_path(&call.callee, renames),
            args: call
                .args
                .iter()
                .map(|arg| subst_expr(arg, subs, renames, def))
                .collect(),
            body: call.body.as_ref().map(|body| {
                body.iter()
                    .flat_map(|stmt| subst_stmt(stmt, subs, renames, def))
                    .collect()
            }),
            body_span: call.body_span,
            span: call.span,
        })],
        Stmt::If(if_stmt) => vec![Stmt::If(ast::IfStmt {
            cond: subst_expr(&if_stmt.cond, subs, renames, def),
            then_branch: flatten(&if_stmt.then_branch, subs, renames, def),
            else_branch: if_stmt
                .else_branch
                .as_ref()
                .map(|body| flatten(body, subs, renames, def)),
            span: if_stmt.span,
        })],
        Stmt::Loop(loop_stmt) => vec![Stmt::Loop(ast::LoopStmt {
            kind: match &loop_stmt.kind {
                ast::LoopKind::Repeat(expr) => {
                    ast::LoopKind::Repeat(subst_expr(expr, subs, renames, def))
                }
                ast::LoopKind::RepeatUntil(expr) => {
                    ast::LoopKind::RepeatUntil(subst_expr(expr, subs, renames, def))
                }
                ast::LoopKind::Forever => ast::LoopKind::Forever,
            },
            body: flatten(&loop_stmt.body, subs, renames, def),
            span: loop_stmt.span,
        })],
        Stmt::For(for_stmt) => vec![Stmt::For(ast::ForStmt {
            vars: for_stmt
                .vars
                .iter()
                .map(|var| subst_ident(var, subs, renames))
                .collect(),
            source: match &for_stmt.source {
                ast::ForSource::Range {
                    start,
                    end,
                    inclusive,
                } => ast::ForSource::Range {
                    start: subst_expr(start, subs, renames, def),
                    end: subst_expr(end, subs, renames, def),
                    inclusive: *inclusive,
                },
                ast::ForSource::Each(expr) => {
                    ast::ForSource::Each(subst_expr(expr, subs, renames, def))
                }
            },
            body: flatten(&for_stmt.body, subs, renames, def),
            span: for_stmt.span,
        })],
        Stmt::Match(match_stmt) => vec![Stmt::Match(ast::MatchStmt {
            subject: subst_expr(&match_stmt.subject, subs, renames, def),
            arms: match_stmt
                .arms
                .iter()
                .map(|arm| ast::MatchArm {
                    pattern: arm.pattern.clone(),
                    body: flatten(&arm.body, subs, renames, def),
                    span: arm.span,
                })
                .collect(),
            span: match_stmt.span,
        })],
        Stmt::Macro(call) => vec![Stmt::Macro(subst_macro_call(call, subs, renames, def))],
        Stmt::Method(stmt) => vec![Stmt::Method(ast::MethodStmt {
            receiver: subst_expr(&stmt.receiver, subs, renames, def),
            name: stmt.name.clone(),
            args: stmt
                .args
                .iter()
                .map(|arg| subst_expr(arg, subs, renames, def))
                .collect(),
            span: stmt.span,
        })],
    }
}

/// Substitute through an assignment target's own expressions.
fn subst_lvalue(
    target: &ast::LValue,
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
    def: &MacroDef,
) -> ast::LValue {
    ast::LValue {
        name: subst_ident(&target.name, subs, renames),
        path: target
            .path
            .iter()
            .map(|accessor| match accessor {
                ast::Accessor::Field(name) => ast::Accessor::Field(name.clone()),
                ast::Accessor::Index(index) => {
                    ast::Accessor::Index(Box::new(subst_expr(index, subs, renames, def)))
                }
            })
            .collect(),
        span: target.span,
    }
}

/// The `fn` calls named inside an assignment target.
fn collect_lvalue_calls(target: &ast::LValue, out: &mut Vec<String>) {
    for accessor in &target.path {
        if let ast::Accessor::Index(index) = accessor {
            collect_calls_expr(index, out);
        }
    }
}

/// Whether an assignment target mentions `name`.
fn mentions_lvalue(target: &ast::LValue, name: &str) -> bool {
    target.name.name == name
        || target.path.iter().any(|accessor| match accessor {
            ast::Accessor::Field(field) => field.name == name,
            ast::Accessor::Index(index) => mentions_expr(index, name),
        })
}

fn flatten(
    body: &[Stmt],
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
    def: &MacroDef,
) -> Vec<Stmt> {
    body.iter()
        .flat_map(|stmt| subst_stmt(stmt, subs, renames, def))
        .collect()
}

fn rename_ident(ident: &Ident, renames: &HashMap<String, String>) -> Ident {
    match renames.get(&ident.name) {
        Some(fresh) => Ident::new(fresh.clone(), ident.span),
        None => ident.clone(),
    }
}

/// Substitute a name that a declaration or an assignment introduces.
///
/// A `$name` is the caller's: it is replaced by whatever the caller supplied,
/// and stays as it is when the caller supplied nothing (which lowering then
/// reports). Anything else is renamed so two expansions cannot collide.
fn subst_ident(
    ident: &Ident,
    subs: &HashMap<String, ast::MacroArg>,
    renames: &HashMap<String, String>,
) -> Ident {
    match ident.name.strip_prefix('$') {
        Some(param) => match subs.get(param) {
            Some(MacroArg::Ident(found)) => found.clone(),
            Some(MacroArg::Expr(Expr::Name(path))) if path.is_single() => path.last().clone(),
            _ => ident.clone(),
        },
        None => rename_ident(ident, renames),
    }
}

fn rename_path(path: &ast::Path, renames: &HashMap<String, String>) -> ast::Path {
    let mut path = path.clone();
    if let Some(last) = path.segments.last_mut() {
        if let Some(fresh) = renames.get(&last.name) {
            last.name = fresh.clone();
        }
    }
    path
}

/// The type a block requires of the variable it names, when it does arithmetic
/// on it. Everything else takes whatever the variable holds.
fn variable_constraint(opcode: &str) -> Option<Ty> {
    match opcode {
        "data_changevariableby" => Some(Ty::Num),
        _ => None,
    }
}

/// Turn a plain name into an `ident` argument when that is what the parameter
/// wants.
fn coerce_arg(kind: &ast::MacroParamKind, arg: &MacroArg) -> MacroArg {
    match (kind, arg) {
        (ast::MacroParamKind::Ident, MacroArg::Expr(Expr::Name(path))) if path.is_single() => {
            MacroArg::Ident(path.last().clone())
        }
        _ => arg.clone(),
    }
}

/// Every function name a statement block mentions in call position.
fn collect_calls_block(stmts: &[Stmt], out: &mut Vec<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Call(call) => {
                if call.callee.is_single() {
                    out.push(call.callee.last().name.clone());
                }
                for arg in &call.args {
                    collect_calls_expr(arg, out);
                }
                if let Some(body) = &call.body {
                    collect_calls_block(body, out);
                }
            }
            Stmt::Let(decl) => collect_calls_expr(&decl.value, out),
            Stmt::Assign(assign) => {
                collect_lvalue_calls(&assign.target, out);
                collect_calls_expr(&assign.value, out);
            }
            Stmt::CompoundAssign(assign) => {
                collect_lvalue_calls(&assign.target, out);
                collect_calls_expr(&assign.value, out);
            }
            Stmt::Method(stmt) => {
                collect_calls_expr(&stmt.receiver, out);
                for arg in &stmt.args {
                    collect_calls_expr(arg, out);
                }
            }
            Stmt::Return(ret) => {
                if let Some(value) = &ret.value {
                    collect_calls_expr(value, out);
                }
            }
            Stmt::If(if_stmt) => {
                collect_calls_expr(&if_stmt.cond, out);
                collect_calls_block(&if_stmt.then_branch, out);
                if let Some(body) = &if_stmt.else_branch {
                    collect_calls_block(body, out);
                }
            }
            Stmt::Loop(loop_stmt) => {
                match &loop_stmt.kind {
                    ast::LoopKind::Repeat(expr) | ast::LoopKind::RepeatUntil(expr) => {
                        collect_calls_expr(expr, out);
                    }
                    ast::LoopKind::Forever => {}
                }
                collect_calls_block(&loop_stmt.body, out);
            }
            Stmt::For(loop_stmt) => {
                match &loop_stmt.source {
                    ast::ForSource::Range { start, end, .. } => {
                        collect_calls_expr(start, out);
                        collect_calls_expr(end, out);
                    }
                    ast::ForSource::Each(expr) => collect_calls_expr(expr, out),
                }
                collect_calls_block(&loop_stmt.body, out);
            }
            Stmt::Match(match_stmt) => {
                collect_calls_expr(&match_stmt.subject, out);
                for arm in &match_stmt.arms {
                    collect_calls_block(&arm.body, out);
                }
            }
            Stmt::Macro(call) => {
                out.push(call.name.name.clone());
                for arg in &call.args {
                    match arg {
                        MacroArg::Expr(expr) => collect_calls_expr(expr, out),
                        MacroArg::Block(body) => collect_calls_block(body, out),
                        MacroArg::Ident(_) | MacroArg::Param(_) => {}
                    }
                }
            }
            Stmt::Var(_) | Stmt::Param(_) => {}
        }
    }
}

fn collect_calls_expr(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Call(call) => {
            if call.callee.is_single() {
                out.push(call.callee.last().name.clone());
            }
            for arg in &call.args {
                collect_calls_expr(arg, out);
            }
        }
        Expr::Index { list, index, .. } => {
            collect_calls_expr(list, out);
            collect_calls_expr(index, out);
        }
        Expr::Unary { operand, .. } => collect_calls_expr(operand, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_calls_expr(lhs, out);
            collect_calls_expr(rhs, out);
        }
        Expr::Interpolated { parts, .. } => {
            for part in parts {
                if let ast::InterpPart::Hole(expr) = part {
                    collect_calls_expr(expr, out);
                }
            }
        }
        Expr::Macro(call) => {
            out.push(call.name.name.clone());
            for arg in &call.args {
                if let MacroArg::Expr(expr) = arg {
                    collect_calls_expr(expr, out);
                }
            }
        }
        Expr::Field { base, .. } => collect_calls_expr(base, out),
        Expr::Method { receiver, args, .. } => {
            collect_calls_expr(receiver, out);
            for arg in args {
                collect_calls_expr(arg, out);
            }
        }
        Expr::Struct { fields, .. } => {
            for (_, value) in fields {
                collect_calls_expr(value, out);
            }
        }
        Expr::List { items, .. } => {
            for item in items {
                collect_calls_expr(item, out);
            }
        }
        Expr::Map { entries, .. } => {
            for (key, value) in entries {
                collect_calls_expr(key, out);
                collect_calls_expr(value, out);
            }
        }
        Expr::Number { .. }
        | Expr::Str { .. }
        | Expr::Bool { .. }
        | Expr::Name(_)
        | Expr::Param(_) => {}
    }
}

/// A call chain from `start` back to `start`, when there is one.
fn cycle_through(edges: &HashMap<String, Vec<String>>, start: &str) -> Option<Vec<String>> {
    let empty: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut stack: Vec<(String, Vec<String>)> = vec![(start.to_string(), vec![start.to_string()])];
    while let Some((node, path)) = stack.pop() {
        for next in edges.get(&node).unwrap_or(&empty) {
            if next == start {
                let mut chain = path.clone();
                chain.push(start.to_string());
                return Some(chain);
            }
            if visited.insert(next.clone()) {
                let mut extended = path.clone();
                extended.push(next.clone());
                stack.push((next.clone(), extended));
            }
        }
    }
    None
}

/// Every name a macro body declares for itself.
fn collect_declared(body: &MacroBody, out: &mut Vec<String>) {
    match body {
        MacroBody::Expr(_) => {}
        MacroBody::Stmts(stmts) => collect_declared_stmts(stmts, out),
    }
}

fn collect_declared_stmts(stmts: &[Stmt], out: &mut Vec<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Var(decl) => out.push(decl.name.name.clone()),
            Stmt::Let(decl) => out.push(decl.name.name.clone()),
            Stmt::Call(call) => {
                if let Some(body) = &call.body {
                    collect_declared_stmts(body, out);
                }
            }
            Stmt::If(if_stmt) => {
                collect_declared_stmts(&if_stmt.then_branch, out);
                if let Some(body) = &if_stmt.else_branch {
                    collect_declared_stmts(body, out);
                }
            }
            Stmt::Loop(loop_stmt) => collect_declared_stmts(&loop_stmt.body, out),
            Stmt::For(loop_stmt) => {
                for var in &loop_stmt.vars {
                    out.push(var.name.clone());
                }
                collect_declared_stmts(&loop_stmt.body, out);
            }
            Stmt::Match(match_stmt) => {
                for arm in &match_stmt.arms {
                    collect_declared_stmts(&arm.body, out);
                }
            }
            Stmt::Macro(call) => {
                for arg in &call.args {
                    if let MacroArg::Block(body) = arg {
                        collect_declared_stmts(body, out);
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Typed {
    expr: rasm::Expr,
    ty: Ty,
    span: Span,
}

/// What a macro call expanded to.
enum Expansion {
    Expr(Expr),
    Stmts(Block),
}

fn expect(value: &Typed, want: Ty, what: &str, source: &Source) -> Result<()> {
    if value.ty == want {
        return Ok(());
    }
    let mut error = Error::new(
        source
            .error(
                value.span.pos,
                format!(
                    "{what} must be `{}`, found `{}`",
                    want.name(),
                    value.ty.name()
                ),
            )
            .span(value.span.len.max(1)),
    );
    if ty::conversion(value.ty, want).is_some() {
        error = error.note(format!(
            "convert it with `{}()`; the two directions Scratch coerces are free",
            want.name()
        ));
    }
    Err(error)
}

fn arity_error(
    name: &str,
    params: &[(String, Ty)],
    args: &[Expr],
    span: Span,
    source: &Source,
) -> Error {
    let list: Vec<String> = params
        .iter()
        .map(|(name, ty)| format!("{name}: {}", ty.name()))
        .collect();
    Error::new(
        source
            .error(
                span.pos,
                format!(
                    "`{name}` takes {} argument{}, but {} were given",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
            )
            .span(span.len.max(1))
            .note(format!("its signature is `{name}({})`", list.join(", "))),
    )
}

/// The diagnostic for a catalog block raven refuses to expose.
///
/// raven reaches every block in the catalog — and for these five, what it has to
/// say is *no*. They are the low-level "name a Scratch variable and set it"
/// interface, which is exactly the interface the virtual memory system exists to
/// replace.
fn forbidden_block(
    source: &Source,
    path: &ast::Path,
    module: &str,
    name: &str,
    why: &str,
) -> Error {
    Error::new(
        source
            .error(
                path.span.pos,
                format!("`{module}::{name}` is not available in raven"),
            )
            .span(path.span.len.max(1))
            .note(why.to_string())
            .note("raw Scratch variables and lists are the layer raven compiles *to*, not the layer a program writes"),
    )
}

/// A standard-library block only an extended Scratch runtime provides.
fn extended_block(source: &Source, path: &ast::Path, module: &str, name: &str) -> Error {
    Error::new(
        source
            .error(
                path.span.pos,
                format!("`{module}::{name}` is not a block of vanilla Scratch 3"),
            )
            .span(path.span.len.max(1))
            .note("raven targets vanilla Scratch 3 only")
            .note("TurboWarp and every other extended Scratch runtime are out of scope"),
    )
}

/// `x` names something that is not one value.
fn no_value_for(source: &Source, span: Span, name: &str, ty: Ty) -> Error {
    Error::new(
        source
            .error(
                span.pos,
                format!("`{name}` is a `{}`, which is not one value", ty.name()),
            )
            .span(span.len.max(1))
            .note("a struct is a frame of cells: write a field, or build it in a declaration"),
    )
}

/// A method that does not exist on this type.
///
/// The list of methods depends on where the call sits: `pop` and `clear` are
/// statements, and offering them to an expression would promise a value that
/// does not exist.
fn no_such_method(source: &Source, span: &Ident, method: &str, ty: Ty, value: bool) -> Error {
    let methods: &str = match (ty, value) {
        (Ty::List(_), true) => {
            "`len`, `is_empty`, `at`, `first`, `last`, `text`, `contains`, `index_of`"
        }
        (Ty::List(_), false) => {
            "`push`, `insert`, `set`, `remove`, `clear`, `pop`, `reverse`, `extend`"
        }
        (Ty::Map(..), true) => "`len`, `is_empty`, `get`, `get_or`, `has`",
        (Ty::Map(..), false) => "`set`, `remove`, `clear`",
        (_, _) => "none",
    };
    Error::new(
        source
            .error(
                span.span.pos,
                format!("`{}` has no method `{method}`", ty.name()),
            )
            .span(span.span.len.max(1))
            .note(format!(
                "the methods of `{}` that {} are {methods}",
                ty.name(),
                if value {
                    "produce a value"
                } else {
                    "are statements"
                }
            )),
    )
}

/// Methods that change the container they are called on.
///
/// A `for` loop borrows the list or map it walks, so its body may not call one
/// of these. The list is shared by the statement lowering and the method
/// diagnostics.
fn mutating_method(method: &str) -> bool {
    matches!(
        method,
        "push" | "insert" | "remove" | "clear" | "pop" | "set" | "reverse" | "extend"
    )
}

/// A method called with the wrong number of arguments.
fn method_arity(source: &Source, span: &Ident, method: &str, ty: Ty) -> Error {
    Error::new(
        source
            .error(
                span.span.pos,
                format!(
                    "`{method}` on `{}` was given the wrong number of arguments",
                    ty.name()
                ),
            )
            .span(span.span.len.max(1))
            .note("see the methods listed for this type in the documentation"),
    )
}

fn list_where_scalar(source: &Source, span: Span, name: &str) -> Error {
    Error::new(
        source
            .error(span.pos, format!("`{name}` is a list, not a variable"))
            .span(span.len)
            .note("read an item with `name[i]`, or use a method such as `name.len()`"),
    )
}

fn duplicate(source: &Source, name: &Ident, what: &str) -> Error {
    Error::new(source.error(
        name.span.pos,
        format!("`{}` is declared as a {what} more than once", name.name),
    ))
}

/// How a compound assignment is spelled, for a diagnostic.
fn compound_spelling(op: ast::BinOp) -> String {
    format!("{}=", op.text())
}

fn describe_arg(arg: &MacroArg) -> &'static str {
    match arg {
        MacroArg::Expr(_) => "an expression",
        MacroArg::Ident(_) => "a name",
        MacroArg::Block(_) => "a `{ … }` block",
        MacroArg::Param(_) => "a macro parameter",
    }
}

fn macro_arg_span(arg: &MacroArg) -> Span {
    match arg {
        MacroArg::Expr(expr) => expr.span(),
        MacroArg::Ident(ident) => ident.span,
        MacroArg::Block(body) => body.first().map_or(Span::default(), Stmt::span),
        MacroArg::Param(ident) => ident.span,
    }
}

fn spec_block_span(spec: &BlockSpec) -> Span {
    let _ = spec;
    Span::default()
}

/// How a block reads, for an arity error.
fn signature_of(spec: &BlockSpec) -> String {
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|arg| format!("{}: {:?}", arg.name.to_lowercase(), arg.shape))
        .collect();
    format!("`{}({})`", spec.opcode, args.join(", "))
}

fn literal_expr(literal: &ast::Literal) -> rasm::Expr {
    match &literal.kind {
        ast::LiteralKind::Number(text) => mk_num(text.clone()),
        ast::LiteralKind::Str(text) => mk_str(text.clone()),
        ast::LiteralKind::Bool(value) => mk_bool(*value),
    }
}

fn describe_expr(expr: &Expr) -> String {
    match expr {
        Expr::Number { text, .. } => format!("the literal `{text}`"),
        Expr::Str { .. } => "a string literal".to_string(),
        Expr::Bool { .. } => "a boolean literal".to_string(),
        Expr::Name(path) => format!("`{}`", path.display()),
        Expr::Call(call) => format!("`{}`", call.callee.display()),
        Expr::Index { .. } => "a list read".to_string(),
        Expr::Unary { .. } | Expr::Binary { .. } => "an operator".to_string(),
        Expr::Interpolated { .. } => "an interpolated string".to_string(),
        Expr::Macro(call) => format!("`{}`", call.name.name),
        Expr::Param(ident) => format!("`${}`", ident.name),
        Expr::Field { base, name, .. } => format!("`{}.{}`", describe_expr(base), name.name),
        Expr::Method { name, .. } => format!("`{}`", name.name),
        Expr::Struct { name, .. } => format!("a `{}` literal", name.name),
        Expr::List { .. } => "a list literal".to_string(),
        Expr::Map { .. } => "a map literal".to_string(),
    }
}

/// The variable a place expression starts from, through fields and indexes.
fn root_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(path) if path.is_single() => Some(path.last().name.as_str()),
        Expr::Field { base, .. } => root_name(base),
        Expr::Index { list, .. } => root_name(list),
        Expr::Method { receiver, .. } => root_name(receiver),
        _ => None,
    }
}

/// The variable a place expression is rooted at.
/// Build the expression an lvalue's accessor path names.
fn lvalue_expr(name: &str, path: &[ast::Accessor], span: Span) -> Expr {
    let mut expr = Expr::Name(ast::Path::single(Ident {
        name: name.to_string(),
        span,
    }));
    for accessor in path {
        expr = match accessor {
            ast::Accessor::Field(field) => Expr::Field {
                base: Box::new(expr),
                name: field.clone(),
                span,
            },
            ast::Accessor::Index(index) => Expr::Index {
                list: Box::new(expr),
                index: Box::new((**index).clone()),
                span,
            },
        };
    }
    expr
}

fn lvalue_prefix(name: &str, path: &[ast::Accessor], span: Span) -> Expr {
    lvalue_expr(name, path, span)
}

fn expr_root_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(path) if path.is_single() => Some(path.last().name.as_str()),
        Expr::Field { base, .. } => expr_root_name(base),
        _ => None,
    }
}

/// Whether a statement mentions a name anywhere inside it.
fn mentions_stmt(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::Let(decl) => decl.name.name == name || mentions_expr(&decl.value, name),
        Stmt::Var(decl) => decl.name.name == name,
        Stmt::Assign(assign) => {
            mentions_lvalue(&assign.target, name) || mentions_expr(&assign.value, name)
        }
        Stmt::CompoundAssign(assign) => {
            mentions_lvalue(&assign.target, name) || mentions_expr(&assign.value, name)
        }
        Stmt::Method(stmt) => {
            mentions_expr(&stmt.receiver, name)
                || stmt.args.iter().any(|arg| mentions_expr(arg, name))
        }
        Stmt::Return(ret) => ret
            .value
            .as_ref()
            .is_some_and(|value| mentions_expr(value, name)),
        Stmt::Call(call) => {
            call.args.iter().any(|arg| mentions_expr(arg, name))
                || call
                    .body
                    .as_ref()
                    .is_some_and(|body| body.iter().any(|s| mentions_stmt(s, name)))
        }
        Stmt::If(if_stmt) => {
            mentions_expr(&if_stmt.cond, name)
                || if_stmt.then_branch.iter().any(|s| mentions_stmt(s, name))
                || if_stmt
                    .else_branch
                    .as_ref()
                    .is_some_and(|body| body.iter().any(|s| mentions_stmt(s, name)))
        }
        Stmt::Loop(loop_stmt) => {
            let head = match &loop_stmt.kind {
                ast::LoopKind::Repeat(expr) | ast::LoopKind::RepeatUntil(expr) => {
                    mentions_expr(expr, name)
                }
                ast::LoopKind::Forever => false,
            };
            head || loop_stmt.body.iter().any(|s| mentions_stmt(s, name))
        }
        Stmt::For(loop_stmt) => {
            let head = match &loop_stmt.source {
                ast::ForSource::Range { start, end, .. } => {
                    mentions_expr(start, name) || mentions_expr(end, name)
                }
                ast::ForSource::Each(expr) => mentions_expr(expr, name),
            };
            loop_stmt.vars.iter().any(|var| var.name == name)
                || head
                || loop_stmt.body.iter().any(|s| mentions_stmt(s, name))
        }
        Stmt::Match(match_stmt) => {
            mentions_expr(&match_stmt.subject, name)
                || match_stmt
                    .arms
                    .iter()
                    .any(|arm| arm.body.iter().any(|s| mentions_stmt(s, name)))
        }
        Stmt::Macro(call) => call.args.iter().any(|arg| mentions_arg(arg, name)),
        Stmt::Param(ident) => ident.name == name,
    }
}

fn mentions_arg(arg: &MacroArg, name: &str) -> bool {
    match arg {
        MacroArg::Expr(expr) => mentions_expr(expr, name),
        MacroArg::Ident(ident) => ident.name == name,
        MacroArg::Block(body) => body.iter().any(|stmt| mentions_stmt(stmt, name)),
        MacroArg::Param(ident) => ident.name == name,
    }
}

fn mentions_expr(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Name(path) => path.is_single() && path.last().name == name,
        Expr::Call(call) => call.args.iter().any(|arg| mentions_expr(arg, name)),
        Expr::Index { list, index, .. } => mentions_expr(list, name) || mentions_expr(index, name),
        Expr::Unary { operand, .. } => mentions_expr(operand, name),
        Expr::Binary { lhs, rhs, .. } => mentions_expr(lhs, name) || mentions_expr(rhs, name),
        Expr::Interpolated { parts, .. } => parts.iter().any(|part| match part {
            ast::InterpPart::Text(_) => false,
            ast::InterpPart::Hole(expr) => mentions_expr(expr, name),
        }),
        Expr::Macro(call) => call.args.iter().any(|arg| mentions_arg(arg, name)),
        Expr::Param(ident) => ident.name == name,
        Expr::Field { base, .. } => mentions_expr(base, name),
        Expr::List { items, .. } => items.iter().any(|item| mentions_expr(item, name)),
        Expr::Map { entries, .. } => entries
            .iter()
            .any(|(key, value)| mentions_expr(key, name) || mentions_expr(value, name)),
        Expr::Method { receiver, args, .. } => {
            mentions_expr(receiver, name) || args.iter().any(|arg| mentions_expr(arg, name))
        }
        Expr::Struct { fields, .. } => fields.iter().any(|(_, value)| mentions_expr(value, name)),
        Expr::Number { .. } | Expr::Str { .. } | Expr::Bool { .. } => false,
    }
}

/// The closest name in `candidates`, for "did you mean".
fn closest<'c>(name: &str, candidates: &[&'c str]) -> Option<&'c str> {
    let mut best: Option<(usize, &str)> = None;
    for candidate in candidates {
        let distance = levenshtein(name, candidate);
        if distance <= 2 && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, name)| name)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// A path from `from` to `to`, worked out lexically.
///
/// Neither path need exist: the emitted tree is written after the source is
/// lowered, so the compiler cannot ask the file system where anything is. Both
/// are built from the project root, so comparing components is enough.
fn relative(from: &Path, to: &Path) -> String {
    let from_components: Vec<_> = from.components().collect();
    let to_components: Vec<_> = to.components().collect();
    let mut common = 0;
    while common < from_components.len()
        && common < to_components.len()
        && from_components[common] == to_components[common]
    {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..from_components.len() {
        out.push("..");
    }
    for component in &to_components[common..] {
        out.push(component.as_os_str());
    }
    if out.as_os_str().is_empty() {
        ".".to_string()
    } else {
        out.display().to_string().replace('\\', "/")
    }
}
