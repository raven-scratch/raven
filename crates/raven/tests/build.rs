//! End-to-end tests for the raven compiler.
//!
//! Each test writes a tiny project into a temporary directory, compiles it, and
//! asserts on what came out — either the raven-asm `raven expand` prints, or the
//! `.sb3` that was written. Nothing here reaches into the compiler's internals;
//! these are the tests a user would write.

use std::path::{Path, PathBuf};

use raven::driver::{self, Options};
use raven_scratch::diag::Source;

/// A scratch project on disk.
struct Project {
    dir: PathBuf,
    stage: String,
    sprites: Vec<(String, String)>,
    modules: Vec<(String, String)>,
    extensions: Vec<String>,
    index_base: Option<u8>,
}

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "raven-test-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the project directory");
        Project {
            dir,
            stage: "stage { }".to_string(),
            sprites: Vec::new(),
            modules: Vec::new(),
            extensions: Vec::new(),
            index_base: None,
        }
    }
    fn index_base(mut self, base: u8) -> Self {
        self.index_base = Some(base);
        self
    }
    fn stage(mut self, source: &str) -> Self {
        self.stage = source.to_string();
        self
    }

    fn sprite(mut self, name: &str, source: &str) -> Self {
        self.sprites.push((name.to_string(), source.to_string()));
        self
    }

    fn module(mut self, path: &str, source: &str) -> Self {
        self.modules.push((path.to_string(), source.to_string()));
        self
    }

    fn extension(mut self, name: &str) -> Self {
        self.extensions.push(name.to_string());
        self
    }

    fn write(&self) -> PathBuf {
        let manifest = self.dir.join(raven::identity::MANIFEST);
        let mut toml = String::new();
        toml.push_str("[project]\nname = \"test\"\noutput = \"dist\"\n");
        let extensions: Vec<String> = self.extensions.iter().map(|e| format!("\"{e}\"")).collect();
        toml.push_str(&format!("extensions = [{}]\n", extensions.join(", ")));
        if let Some(base) = self.index_base {
            toml.push_str(&format!("index_base = {base}\n"));
        }
        toml.push_str("\n[targets]\nstage = \"src/stage.rav\"\n");
        if self.sprites.is_empty() {
            toml.push_str("sprites = []\n");
        } else {
            let list: Vec<String> = self
                .sprites
                .iter()
                .map(|(name, _)| format!("\"src/sprites/{name}.rav\""))
                .collect();
            toml.push_str(&format!("sprites = [{}]\n", list.join(", ")));
        }
        write(
            &self.dir.join("src/stage.rav"),
            &ensure_costume(&self.stage),
        );
        // raven-asm rejects a target with no costume, so every fixture target
        // gets one unless it declares its own.
        write(
            &self.dir.join("assets/blank.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"></svg>",
        );
        for (name, source) in &self.sprites {
            write(
                &self.dir.join(format!("src/sprites/{name}.rav")),
                &ensure_costume(source),
            );
        }
        for (path, source) in &self.modules {
            write(&self.dir.join(format!("src/{path}.rav")), source);
        }
        std::fs::write(manifest.clone(), toml).expect("write the manifest");
        manifest
    }

    fn options(&self) -> Options {
        Options::new(self.dir.join(raven::identity::MANIFEST))
    }

    /// The raven-asm the project lowers to, as one string.
    fn expand(&self) -> String {
        self.write();
        match driver::expand(&self.options()) {
            Ok(files) => files
                .into_iter()
                .map(|(_, source)| source)
                .collect::<Vec<_>>()
                .join("\n"),
            Err(error) => panic!("expansion failed:\n{}", error.render()),
        }
    }

    /// The diagnostic the project fails with.
    fn expect_error(&self) -> raven_scratch::diag::Error {
        self.write();
        match driver::check(&self.options()) {
            Ok(_) => panic!("expected an error, but the project compiled"),
            Err(error) => error,
        }
    }

    fn build(&self) -> (PathBuf, Vec<u8>) {
        self.write();
        let result = match driver::build(&self.options()) {
            Ok(result) => result,
            Err(error) => panic!("build failed:\n{}", error.render()),
        };
        let artifact = result.artifact.expect("a build writes an artifact");
        let bytes = std::fs::read(&artifact).expect("read the artifact");
        (artifact, bytes)
    }

    /// Compile a single file's source and return its diagnostic, for syntax
    /// errors that need no project around them.
    fn _parse_error(&self, text: &str) -> raven_scratch::diag::Error {
        let source = Source::new("inline.rav", text);
        raven::parser::parse(&source).expect_err("expected a parse error")
    }

    /// The warnings a check produces.
    fn warnings(&self) -> Vec<String> {
        self.write();
        driver::check(&self.options())
            .expect("the project must check")
            .into_iter()
            .map(|diag| diag.message)
            .collect()
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the parent directory");
    }
    std::fs::write(path, contents).expect("write the file");
}

/// Give a target a costume if the fixture did not declare one.
///
/// `raven-asm` makes a costumeless target a hard error, so a fixture only ever
/// has to say what it is testing about the language.
fn ensure_costume(source: &str) -> String {
    if source.contains("costume") {
        return source.to_string();
    }
    match source.find('{') {
        Some(at) => format!(
            "{}\n    costume \"blank\" = \"assets/blank.svg\";\n{}",
            &source[..=at],
            &source[at + 1..]
        ),
        None => source.to_string(),
    }
}

fn expect_error_contains(project: &Project, needle: &str) {
    let error = project.expect_error();
    let rendered = error.render();
    assert!(
        rendered.contains(needle),
        "expected a diagnostic mentioning {needle:?}, got:\n{rendered}"
    );
}

#[allow(dead_code)]
fn _unused(_: &Project) {}

// ---------------------------------------------------------------------------
// The memory system's headline law
// ---------------------------------------------------------------------------

/// raven 1.0 keeps every raven name inside the VMS: a built project declares
/// no Scratch variables at all, and its only lists are the arena (`_vms` and
/// its heaps). No source syntax can escape this.
#[test]
fn a_built_project_declares_no_scratch_variables() {
    let project = Project::new("no-scratch-vars").sprite(
        "A",
        r#"sprite "A" {
            let score: num = 0;
            let trail: list<num> = [];

            on flag_clicked {
                score += 1;
                trail.push(1);
                let local = score * 2;
                looks::say(f"{local}");
            }
        }"#,
    );
    project.write();
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("the fixture builds");
    let text = std::fs::read_to_string(project.dir.join("dist/project.json"))
        .expect("--debug writes project.json");
    let built: serde_json::Value = serde_json::from_str(&text).expect("valid json");

    for target in built["targets"].as_array().expect("targets") {
        assert!(
            target["variables"]
                .as_object()
                .expect("variables")
                .is_empty(),
            "raven 1.0 must not declare Scratch variables"
        );
        for list in target["lists"].as_object().expect("lists").values() {
            let list_name = list[0].as_str().expect("a list name");
            let arena =
                list_name == "_vms" || list_name == "_heap" || list_name.starts_with("_heap");
            assert!(
                arena,
                "`{list_name}` is outside the VMS (only `_vms` and its heaps may be declared)"
            );
        }
    }
}

#[test]
fn v1_rejects_raw_scratch_storage_and_legacy_escapes() {
    let decorator = Project::new("v1-decorator")
        .sprite("A", r#"sprite "A" { @scratch_global let x: num = 0; }"#);
    expect_error_contains(&decorator, "decorators are not part of raven 1.0");

    let watch = Project::new("v1-watch").sprite("A", r#"sprite "A" { watch x; }"#);
    expect_error_contains(&watch, "watch");

    let console = Project::new("v1-console").sprite(
        "A",
        r#"sprite "A" { on flag_clicked { console::log("x"); } }"#,
    );
    expect_error_contains(&console, "console::log");
}

#[test]
fn v1_requires_explicit_standard_library_modules() {
    let bare = Project::new("v1-bare")
        .sprite("A", r#"sprite "A" { on flag_clicked { move_steps(10); } }"#);
    expect_error_contains(&bare, "needs its module");

    let explicit = Project::new("v1-explicit").sprite(
        "A",
        r#"sprite "A" { on flag_clicked { motion::move_steps(10); } }"#,
    );
    let asm = explicit.expand();
    assert!(asm.contains("motion_movesteps(10)"));
}

#[test]
fn v1_scripts_and_procs_use_only_the_vms() {
    let project = Project::new("v1-vms-only").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            fn bump() {
                let local = n + 1;
                n = local;
            }
            on flag_clicked {
                let local = 1;
                bump();
                looks::say(f"{local}");
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("global list _vms ="), "{asm}");
    assert!(!asm.contains("_stack"), "no script stacks in 1.0:\n{asm}");
    assert!(!asm.contains("global var"), "no Scratch variables:\n{asm}");
    assert!(!asm.contains("data_variable"), "{asm}");
    assert!(!asm.contains("data_setvariableto"), "{asm}");
}

#[test]
fn a_build_is_reproducible() {
    let project = Project::new("repro").sprite(
        "A",
        r#"sprite "A" {
                let n: num = 0;
                on flag_clicked {
                    for i in 0..3 { n += 1; }
                    looks::say(f"n is {n}");
                }
            }"#,
    );
    let (_, first) = project.build();
    let (_, second) = project.build();
    assert_eq!(first, second, "the same source must produce the same bytes");
}

#[test]
fn the_emitted_raven_asm_rebuilds_to_the_same_archive() {
    let project = Project::new("emit").sprite(
        "A",
        r#"sprite "A" {
                let n: num = 0;
                on flag_clicked {
                    repeat 3 { n += 1; }
                }
            }"#,
    );
    let (_, from_raven) = project.build();

    let mut options = project.options();
    options.emit_asm = true;
    let result = driver::build(&options).expect("build with --emit-asm");
    let asm = result.asm_dir.expect("--emit-asm keeps the tree");
    let rebuilt = raven_asm::compile::build(&asm.join(raven_asm::manifest::MANIFEST_NAME))
        .expect("the emitted tree must be a raven-asm project");
    // `raven-asm` does not write the archive itself, so compare the project.
    let json = serde_json::to_vec(&rebuilt.project).expect("serialize");
    let direct = {
        let mut direct_options = project.options();
        direct_options.debug = true;
        driver::build(&direct_options).expect("build with --debug");
        let path = project.dir.join("dist/project.json");
        std::fs::read(path).expect("read project.json")
    };
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&json).expect("parse the rebuilt project"),
        serde_json::from_slice::<serde_json::Value>(&direct).expect("parse the direct project"),
        "the emitted raven-asm must describe the same project"
    );
    assert!(!from_raven.is_empty());
}

// ---------------------------------------------------------------------------
// What each construct lowers to
// ---------------------------------------------------------------------------

#[test]
fn sugar_lowers_to_the_blocks_the_documentation_promises() {
    let project = Project::new("lowering").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            let xs: list<num> = [];
            on flag_clicked {
                n += 1;
                n -= 2;
                while n > 0 { n -= 1; }
                for i in 0..3 { xs.push(i); }
                let m = n;
                match m {
                    1 => { looks::say("one"); },
                    _ => { looks::say(f"n={n}"); },
                }
                if n <= 1 { looks::hide(); }
            }
        }"#,
    );
    let asm = project.expand();

    // `n` is a cell of `_vms`, so a compound assignment is a read, an operator
    // and a write — there is no Scratch variable and no
    // `data_changevariableby` anywhere.
    assert!(
        asm.contains(
            "data_replaceitemoflist(1, \"_vms\", operator_add(data_itemoflist(1, \"_vms\"), 1))"
        ),
        "{asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", operator_subtract(data_itemoflist(1, \"_vms\"), 2))"),
        "{asm}"
    );
    assert!(!asm.contains("data_variable("), "{asm}");
    assert!(!asm.contains("data_changevariableby"), "{asm}");
    assert!(!asm.contains("data_setvariableto"), "{asm}");
    assert!(!asm.contains("var n = 0;"), "{asm}");
    assert!(asm.contains("control_repeat_until(operator_not("), "{asm}");
    // The `for` counter and `let m` live in `_vms` too.
    assert!(asm.contains("list _vms = ["), "{asm}");
    assert!(!asm.contains("var i = 0;"), "no Scratch counter: {asm}");
    assert!(
        asm.contains("operator_add(data_itemoflist("),
        "`i += 1` reads and rewrites its cell: {asm}"
    );
    assert!(asm.contains("control_if_else("), "match arms: {asm}");
    assert!(
        asm.contains("operator_not(operator_lt("),
        "`>=` is two blocks: {asm}"
    );
    assert!(
        asm.contains("operator_not(operator_gt("),
        "`<=` is two blocks: {asm}"
    );
    assert!(asm.contains("operator_join("), "interpolation: {asm}");
}

#[test]
fn a_colour_input_takes_a_literal_or_a_number() {
    let project = Project::new("colour").sprite(
        "A",
        r##"sprite "A" {
            let c: num = 0;
            on flag_clicked {
                pen::set_pen_color_to_color("#ff8800");
                c = 255;
                pen::set_pen_color_to_color(c);
                pen::set_pen_color_to_color(c * 65536 + 1);
            }
        }"##,
    );
    let asm = project.expand();
    // A `"#rrggbb"` literal stays the `colour_picker` shadow.
    assert!(asm.contains("pen_setPenColorToColor(\"#ff8800\")"), "{asm}");
    // A number arrives as a reporter; Scratch reads it as 0xrrggbb. A pen that
    // can only be told literal colours cannot draw a picture it computed.
    assert!(
        asm.contains("pen_setPenColorToColor(data_itemoflist("),
        "{asm}"
    );
    assert!(
        asm.contains("pen_setPenColorToColor(operator_add("),
        "{asm}"
    );

    let named = Project::new("colour-name").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                pen::set_pen_color_to_color("red");
            }
        }"#,
    );
    expect_error_contains(&named, "a colour is written");

    let text = Project::new("colour-text").sprite(
        "A",
        r#"sprite "A" {
            let s: str = "";
            on flag_clicked {
                pen::set_pen_color_to_color(s);
            }
        }"#,
    );
    expect_error_contains(&text, "a colour must be `num`");
}

#[test]
fn an_fn_lowers_to_a_call_and_a_proc_is_a_call() {
    let project = Project::new("callables").sprite(
        "A",
        r#"sprite "A" {
            fn twice(x: num) -> num { x * 2 }
            fn shout() warp { looks::say("hi"); }
            on flag_clicked {
                looks::say(twice(21));
                shout();
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc twice(x: num)"), "{asm}");
    assert!(asm.contains("twice(21);"), "{asm}");
    assert!(!asm.contains("operator_multiply(21, 2)"), "{asm}");
    assert!(asm.contains("shout;"), "a `proc` is a real call: {asm}");
    assert!(asm.contains("proc shout() warp"), "{asm}");
}

#[test]
fn a_module_proc_is_copied_into_every_target_that_uses_it() {
    let project = Project::new("copy")
        .module(
            "lib/shapes",
            r#"pub fn square(size: num) warp {
                repeat 4 {
                    motion::move_steps(size);
                    motion::turn_right(90);
                }
            }"#,
        )
        .sprite(
            "A",
            "use lib::shapes::square;\nsprite \"A\" { on flag_clicked { square(10); } }",
        )
        .sprite(
            "B",
            "use lib::shapes::square;\nsprite \"B\" { on flag_clicked { square(20); } }",
        );
    let asm = project.expand();
    assert_eq!(
        asm.matches("proc square(size: num) warp").count(),
        2,
        "one copy per target: {asm}"
    );
}

#[test]
fn an_unused_proc_is_not_emitted() {
    let project = Project::new("unused").sprite(
        "A",
        r#"sprite "A" {
            fn never() { looks::say("no"); }
            on flag_clicked { looks::hide(); }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("proc never"), "{asm}");
}

#[test]
fn menus_become_their_scratch_values() {
    let project = Project::new("menus").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                motion::set_rotation_style(RotationStyle::LeftRight);
                control::stop(StopOption::ThisScript);
                if sensing::key_pressed(Key::Space) { looks::say("space"); }
                looks::set_effect_to(Effect::Ghost, 50);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("motion_setrotationstyle(\"left-right\")"),
        "{asm}"
    );
    assert!(asm.contains("control_stop(\"this script\")"), "{asm}");
    assert!(asm.contains("sensing_keypressed(\"space\")"), "{asm}");
    assert!(asm.contains("looks_seteffectto(\"GHOST\", 50)"), "{asm}");
}

/// The key *boolean* is an input slot, so a string the program computed fills
/// it. A literal has to arrive as a reporter, which is one `join` — and a
/// literal that names a fixed key stays the clean dropdown.
#[test]
fn the_key_boolean_takes_a_string_reporter() {
    let project = Project::new("key-reporter").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let custom = "F5";
                let empty = "";
                if sensing::key_pressed(Key::from(custom)) { looks::say("erase"); }
                if sensing::key_pressed(Key::from(empty)) { looks::say("none"); }
                if sensing::key_pressed(Key::Space) { looks::say("space"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("sensing_keypressed(data_itemoflist("),
        "a custom key is a reporter: {asm}"
    );
    assert!(
        asm.contains("sensing_keypressed(\"space\")"),
        "a known key stays the dropdown: {asm}"
    );
}

/// Extended key names are not vanilla Scratch 3 dropdown variants.
#[test]
fn the_extended_key_names_are_fixed_values() {
    let project = Project::new("key-extended").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                if sensing::key_pressed(Key::Escape) { looks::say("out"); }
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("Escape"), "{rendered}");
}

#[test]
fn the_key_boolean_takes_a_computed_string() {
    let project = Project::new("key-computed").sprite(
        "A",
        r#"sprite "A" {
            let prefix: str = "back";
            on flag_clicked {
                let key = f"{prefix}space";
                if sensing::key_pressed(Key::from(key)) { looks::say(key); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("sensing_keypressed(data_itemoflist("),
        "a computed key is already a reporter, so it is passed as it is: {asm}"
    );
}

/// The hat's key is a *field*: a dropdown baked into the block, with no slot
/// for a reporter. Mouse-wheel scrolling reaches it as an up/down arrow; the
/// boolean never sees one.
#[test]
fn the_key_hat_takes_only_a_variant() {
    let project = Project::new("key-hat").sprite(
        "A",
        r#"sprite "A" {
            on key_pressed("backspace") { looks::hide(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("this input takes a `Key`"), "{rendered}");
    assert!(rendered.contains("Key::Space"), "{rendered}");
    assert!(rendered.contains("Key::Enter"), "{rendered}");
}

#[test]
fn a_menu_literal_must_be_typed() {
    let project = Project::new("raw-costume").sprite(
        "A",
        r#"sprite "A" {
            costume "home" = "assets/blank.svg";
            on flag_clicked { looks::switch_costume_to("home"); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("takes a `Costume` value"), "{rendered}");
    assert!(rendered.contains("Costume::from"), "{rendered}");
}

#[test]
fn a_menu_value_carries_its_projects_names() {
    let project = Project::new("typed-costume").sprite(
        "A",
        r#"sprite "A" {
            costume "home" = "assets/blank.svg";
            sound "beep" = "assets/beep.wav";
            on flag_clicked {
                looks::switch_costume_to(Costume::from("home"));
                sound::play(Sound::from("beep"));
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_switchcostumeto(\"home\")"), "{asm}");
    assert!(asm.contains("sound_play(\"beep\")"), "{asm}");
}

#[test]
fn a_menu_value_checks_the_declared_name() {
    let project = Project::new("typed-missing").sprite(
        "A",
        r#"sprite "A" {
            costume "home" = "assets/blank.svg";
            on flag_clicked { looks::switch_costume_to(Costume::from("missing")); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("no costume called `missing`"),
        "{rendered}"
    );
}

#[test]
fn a_menu_value_cannot_cross_dropdown_types() {
    let project = Project::new("wrong-menu").sprite(
        "A",
        r#"sprite "A" {
            costume "home" = "assets/blank.svg";
            sound "beep" = "assets/beep.wav";
            on flag_clicked { looks::switch_costume_to(Sound::from("beep")); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("different menu type"), "{rendered}");
}

#[test]
fn a_fixed_menu_field_refuses_a_run_time_value() {
    let project = Project::new("dynamic-hat").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let key: str = "space";
                if sensing::key_pressed(Key::from(key)) { looks::say("space"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("sensing_keypressed("), "{asm}");

    let hat = Project::new("dynamic-hat-field").sprite(
        "A",
        r#"sprite "A" {
            let key: str = "space";
            on key_pressed(Key::from(key)) { looks::say("space"); }
        }"#,
    );
    let rendered = hat.expect_error().render();
    assert!(rendered.contains("fixed in the block"), "{rendered}");
    assert!(rendered.contains("Key::Space"), "{rendered}");
}

#[test]
fn a_menu_value_can_be_stored_and_used() {
    let project = Project::new("typed-local").sprite(
        "A",
        r#"sprite "A" {
            costume "home" = "assets/blank.svg";
            on flag_clicked {
                let target: Costume = Costume::from("home");
                looks::switch_costume_to(target);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_switchcostumeto("), "{asm}");
    assert!(
        asm.contains("data_itemoflist("),
        "a stored menu value is read as a reporter: {asm}"
    );
}

#[test]
fn sprite_menu_specials_and_names_are_typed() {
    let project = Project::new("sprite-menu")
        .sprite(
            "A",
            r#"sprite "A" {
                on flag_clicked {
                    motion::goto(Sprite::MousePointer);
                    motion::goto(Sprite::from("Player"));
                }
            }"#,
        )
        .sprite("Player", r#"sprite "Player" { }"#);
    let asm = project.expand();
    assert!(asm.contains("motion_goto(\"_mouse_\")"), "{asm}");
    assert!(asm.contains("motion_goto(\"Player\")"), "{asm}");
}

#[test]
fn sprite_menu_checks_the_special_value_at_the_call_site() {
    let project = Project::new("sprite-special").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                if sensing::touching_object(Sprite::RandomPosition) { looks::say("no"); }
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("not accepted by this menu"), "{rendered}");
}

#[test]
fn a_body_taking_block_is_written_with_its_body() {
    let project = Project::new("body").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            let k: num = 0;
            on flag_clicked {
                repeat 3 { n += 1; }
                looks::hide();
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("control_repeat(3) {"), "{asm}");
    // `data_changevariableby` is gone with the Scratch variables, so `n += 1`
    // is a read, an add and a write into its cell.
    assert!(
        asm.contains(
            "data_replaceitemoflist(1, \"_vms\", operator_add(data_itemoflist(1, \"_vms\"), 1))"
        ),
        "{asm}"
    );
}

#[test]
fn extended_blocks_are_not_raven_blocks() {
    let project = Project::new("while").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            on flag_clicked {
                control::while(n < 3) { n += 1; }
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("control::while"), "{rendered}");
    assert!(rendered.contains("vanilla Scratch 3"), "{rendered}");
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[test]
fn a_type_error_names_both_types() {
    let project = Project::new("types").sprite(
        "A",
        r#"sprite "A" {
            let name: str = "";
            on flag_clicked {
                looks::say(name + 1);
            }
        }"#,
    );
    expect_error_contains(&project, "the left of `+` must be `num`, found `str`");
}

#[test]
fn assigning_the_wrong_type_is_an_error() {
    let project = Project::new("assign").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            on flag_clicked { n = "text"; }
        }"#,
    );
    expect_error_contains(&project, "`n` must be `num`, found `str`");
}

#[test]
fn an_unknown_name_suggests_the_closest_one() {
    let project = Project::new("names").sprite(
        "A",
        r#"sprite "A" {
            let score: num = 0;
            on flag_clicked { looks::say(scoree); }
        }"#,
    );
    expect_error_contains(&project, "cannot find `scoree`");
}

#[test]
fn a_macro_argument_of_the_wrong_type_is_rejected() {
    let project = Project::new("macro-type").sprite(
        "A",
        r#"sprite "A" {
            let name: str = "";
            on flag_clicked { name += 1; }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("needs `num`") || rendered.contains("must be `num`"),
        "{rendered}"
    );
}

#[test]
fn a_let_captures_a_sampled_value_once() {
    let project = Project::new("purity").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let x = motion::x_position();
                if x > 0 { looks::say("right"); }
                if x < 0 { looks::say("left"); }
            }
        }"#,
    );
    let asm = project.expand();
    // `let x` reserves one VMS cell, and the world is read exactly once.
    assert_eq!(asm.matches("motion_xposition").count(), 1, "{asm}");
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", motion_xposition())"),
        "{asm}"
    );
    assert!(asm.contains("data_itemoflist("), "{asm}");
}

#[test]
fn a_let_value_may_be_read_many_times() {
    let project = Project::new("pure-alias").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let n = 2 * 3;
                looks::say(n);
                looks::say(n);
            }
        }"#,
    );
    project.expand();
}

/// `num(x)` and `str(x)` are the two free conversions: they retype a value and
/// emit no block of their own, so the pushed cell holds exactly what was written.
#[test]
fn the_two_conversions_are_free() {
    let project = Project::new("conversions").sprite(
        "A",
        r#"sprite "A" {
            let score: num = 0;
            on flag_clicked {
                let a: num = num("12");
                let b: str = str(score);
                looks::say(b);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("data_replaceitemoflist(2, \"_vms\", \"12\")"),
        "`num(\"12\")` must be the literal, with no block of its own:\n{asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(3, \"_vms\", data_itemoflist(1, \"_vms\"))"),
        "`str(score)` must be the cell read it wrapped:\n{asm}"
    );
}

#[test]
fn a_conversion_of_a_bool_is_rejected() {
    let project = Project::new("no-bool-cast").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { let b: num = num(true); }
        }"#,
    );
    expect_error_contains(&project, "cannot convert `bool`");
}

#[test]
fn a_block_let_inside_a_proc_is_allowed_but_pub_is_not() {
    let project = Project::new("var-in-proc").sprite(
        "A",
        r#"sprite "A" {
            fn p() {
                let temp: num = 0;
                temp += 1;
            }
            on flag_clicked { p(); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("_vms"), "{asm}");

    let public = Project::new("pub-in-proc").sprite(
        "A",
        r#"sprite "A" {
            fn p() { pub let temp: num = 0; }
            on flag_clicked { p(); }
        }"#,
    );
    let error = public.expect_error();
    assert!(
        error
            .to_string()
            .contains("only allowed on a top-level item"),
        "{error}"
    );
}

#[test]
fn a_shadowing_variable_is_rejected() {
    let project = Project::new("shadow")
        .stage("stage { pub let n: num = 0; }")
        .sprite("A", "sprite \"A\" { let n: num = 0; }");
    expect_error_contains(&project, "would shadow a project-wide variable");
}

#[test]
fn an_undeclared_broadcast_is_rejected() {
    let project = Project::new("broadcast").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { events::broadcast("nope"); }
        }"#,
    );
    expect_error_contains(&project, "there is no broadcast called \"nope\"");
}

#[test]
fn an_unknown_menu_variant_lists_the_values() {
    let project = Project::new("menu").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { motion::set_rotation_style(RotationStyle::Sideways); }
        }"#,
    );
    expect_error_contains(&project, "is not a value of this menu");
}

#[test]
fn a_list_read_needs_an_index() {
    let project = Project::new("list-value").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked { looks::say(xs); }
        }"#,
    );
    expect_error_contains(&project, "is a list");
}

#[test]
fn a_void_fn_cannot_produce_a_value() {
    let project = Project::new("void-fn-value").sprite(
        "A",
        r#"sprite "A" {
            fn p() { }
            on flag_clicked { looks::say(p()); }
        }"#,
    );
    expect_error_contains(&project, "is an `fn` that returns no value");
}

#[test]
fn proc_is_removed_from_raven() {
    let project = Project::new("proc-removed").sprite(
        "A",
        r#"sprite "A" {
            proc p() { }
            on flag_clicked { p(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("`proc` was removed from raven: use `fn`"),
        "{rendered}"
    );
    assert!(rendered.contains("fn name(...) warp { ... }"), "{rendered}");
}

#[test]
fn a_call_needs_a_semicolon() {
    let project = Project::new("semicolon").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { looks::hide }
        }"#,
    );
    expect_error_contains(&project, "expected `(`");
}

#[test]
fn a_missing_module_names_the_file_it_looked_for() {
    let project =
        Project::new("missing-module").sprite("A", "use lib::nope::thing;\nsprite \"A\" { }");
    expect_error_contains(&project, "cannot find the module");
}

#[test]
fn an_imported_item_must_be_public() {
    let project = Project::new("private")
        .module("lib/m", "pub fn visible() { looks::say(\"x\"); }")
        .sprite("A", "use lib::m::hidden;\nsprite \"A\" { }");
    expect_error_contains(&project, "has no public item `hidden`");
}

/// A module has no target, so a `var` it declares has nowhere to belong unless
/// it is `pub`. The old silence was the wart; now it is a diagnostic.
#[test]
fn a_private_module_var_is_an_error() {
    let project = Project::new("module-private-var")
        .module("lib/m", "let hidden: num = 0;")
        .sprite(
            "A",
            "use lib::m;\nsprite \"A\" { on flag_clicked { looks::hide(); } }",
        );
    expect_error_contains(&project, "declared in a module without `pub`");
}

/// `@scratch_sprite` names a sprite-local Scratch variable, and a module is not a
/// sprite.
/// A `pub var` is one cell of the one arena, and other files reach that cell by
/// importing the name — the same value, not a copy.
#[test]
fn an_imported_pub_var_is_one_shared_cell() {
    let project = Project::new("shared-cell")
        .module("lib/m", "pub let shared: num = 0;")
        .sprite(
            "A",
            "use lib::m::shared;\nsprite \"A\" { on flag_clicked { shared += 1; } }",
        )
        .sprite(
            "B",
            "use lib::m::shared;\nsprite \"B\" { on flag_clicked { shared += 10; } }",
        );
    let asm = project.expand();
    assert!(asm.contains("global list _vms = [0];"), "{asm}");
    assert_eq!(
        asm.matches("data_replaceitemoflist(1, \"_vms\"").count(),
        3,
        "the one bootstrap plus both sprites write the same cell: {asm}"
    );
}

/// A `@scratch_global` declaration is one Scratch variable whoever can name it,
/// so two of them may not share a name even when neither is `pub`.
/// A `pub` Scratch-global declaration travels: an importer reaches the one real
/// Scratch variable the module named, not a copy of it.
/// A stage script and a sprite script each keep block-scoped state, and their
/// stacks are numbered across the project so the two cannot collide on a name.
/// Without `pub`, a declaration is still one cell of the one arena, but no other
/// file can name it.
#[test]
fn a_private_var_is_not_visible_to_another_target() {
    let project = Project::new("file-private")
        .stage("stage { on flag_clicked { looks::say(score); } }")
        .sprite(
            "A",
            r#"sprite "A" {
                let score: num = 0;
                on flag_clicked { looks::hide(); }
            }"#,
        );
    expect_error_contains(&project, "cannot find `score`");
}

/// There is exactly one arena, and the stage owns it: no sprite declares a `_vms`
/// of its own, so a cell index means the same thing everywhere.
#[test]
fn the_arena_is_one_list_the_stage_owns() {
    let project = Project::new("one-arena")
        .sprite(
            "A",
            r#"sprite "A" { let n: num = 1; on flag_clicked { looks::say(n); } }"#,
        )
        .sprite(
            "B",
            r#"sprite "B" { let n: num = 2; on flag_clicked { looks::say(n); } }"#,
        );
    project.write();
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("the fixture builds");
    let text = std::fs::read_to_string(project.dir.join("dist/project.json")).expect("json");
    let built: serde_json::Value = serde_json::from_str(&text).expect("parse");
    for target in built["targets"].as_array().expect("targets") {
        let lists = target["lists"].as_object().expect("lists");
        let has_arena = lists.values().any(|v| v[0] == "_vms");
        if target["isStage"] == true {
            assert!(has_arena, "the stage declares the one arena");
        } else {
            assert!(!has_arena, "a sprite must not declare an arena of its own");
        }
    }
}

#[test]
fn an_extension_that_nothing_uses_is_a_warning() {
    let project = Project::new("extension").extension("pen").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { looks::say("no pen here"); }
        }"#,
    );
    let warnings = project.warnings();
    assert!(warnings.iter().any(|w| w.contains("pen")), "{warnings:?}");
}

#[test]
fn an_extension_that_is_used_is_not_warned_about() {
    let project = Project::new("extension-used").extension("pen").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { pen::clear(); }
        }"#,
    );
    assert!(project.warnings().is_empty());
}

// ---------------------------------------------------------------------------
// The virtual memory system
// ---------------------------------------------------------------------------

#[test]
fn a_local_lives_in_the_vms_list_and_nowhere_else() {
    let project = Project::new("vms").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let n = 2;
                looks::say(n);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("global list _vms = [\"\"]"),
        "the script's local lives in the one VMS arena: {asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", 2)"),
        "`let n = 2` writes one cell: {asm}"
    );
    assert!(
        asm.contains("looks_say(data_itemoflist(1, \"_vms\"))"),
        "reading `n` is one VMS read: {asm}"
    );
    assert!(!asm.contains("_stack"), "no stack of its own: {asm}");
    assert!(!asm.contains("data_delete"), "nothing is popped: {asm}");
    assert!(!asm.contains("data_setvariableto"), "{asm}");
    assert!(!asm.contains("data_variable("), "{asm}");
}

/// Scratch cannot grow a list by replacing into it: `data_replaceitemoflist`
/// runs `Cast.toListIndex(index, length, false)`, which rejects an index past the
/// end, so a write into a shorter list is dropped without a word. `_vms` is
/// therefore declared with one item per cell the program can reach, and this is
/// the test that keeps it that way.
#[test]
fn a_let_shadows_and_the_outer_binding_returns() {
    let project = Project::new("shadow-let").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let x = 1;
                if 1 == 1 {
                    let x = 2;
                    looks::say(x);
                }
                looks::say(x);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("looks_say(data_itemoflist(2, \"_vms\"))"),
        "the shadowing `let` is the deeper cell: {asm}"
    );
    assert!(
        asm.contains("looks_say(data_itemoflist(1, \"_vms\"))"),
        "and the outer one is visible again: {asm}"
    );
}

#[test]
fn a_for_counter_is_scoped_to_the_loop() {
    let project = Project::new("for-after").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                for i in 0..3 { }
                looks::say(i);
            }
        }"#,
    );
    expect_error_contains(&project, "cannot find `i`");
}

#[test]
fn a_for_bound_is_evaluated_once() {
    let project = Project::new("for-bound").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                for i in 0..xs.len() { }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("control_repeat_until(operator_not(operator_lt("),
        "{asm}"
    );
    // Both ends of the range are evaluated into cells before the first turn,
    // so the loop tests the same bound every time.
    let loop_at = asm.find("control_repeat_until(").expect("the loop");
    let bound_at = asm
        .find("data_replaceitemoflist(5, \"_vms\", data_itemoflist(2, \"_vms\"))")
        .expect("the bound is stored once");
    assert!(
        bound_at < loop_at,
        "the bound is stored before the loop: {asm}"
    );
    assert_eq!(
        asm[loop_at..]
            .matches("data_itemoflist(2, \"_vms\")")
            .count(),
        0,
        "the bound is not re-read each turn: {asm}"
    );
}

#[test]
fn the_vms_name_is_reserved() {
    let project = Project::new("vms-reserved").sprite(
        "A",
        r#"sprite "A" {
            let _vms: num = 0;
            on flag_clicked { looks::hide(); }
        }"#,
    );
    expect_error_contains(&project, "reserved for the virtual memory system");
}

// ---------------------------------------------------------------------------
// Compound assignment
// ---------------------------------------------------------------------------

#[test]
fn a_compound_assignment_changes_a_vms_cell_by_three_blocks() {
    let project = Project::new("compound-var").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;
            on flag_clicked { n += 1; n *= 2; }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains(
            "data_replaceitemoflist(1, \"_vms\", operator_add(data_itemoflist(1, \"_vms\"), 1))"
        ),
        "{asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", operator_multiply(data_itemoflist(1, \"_vms\"), 2))"),
        "{asm}"
    );
    assert!(!asm.contains("data_variable("), "{asm}");
    assert!(!asm.contains("data_setvariableto"), "{asm}");
}

#[test]
fn a_compound_assignment_rewrites_a_vms_cell() {
    let project = Project::new("compound-cell").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let n = 1;
                n += 2;
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains(
            "data_replaceitemoflist(1, \"_vms\", operator_add(data_itemoflist(1, \"_vms\"), 2))"
        ),
        "{asm}"
    );
    assert!(!asm.contains("_stack"), "{asm}");
}

// ---------------------------------------------------------------------------
// `proc` return values
// ---------------------------------------------------------------------------

#[test]
fn an_fn_can_return_a_value() {
    let project = Project::new("proc-return").sprite(
        "A",
        r#"sprite "A" {
            fn double(n: num) -> num { return n * 2; }
            on flag_clicked { looks::say(double(4)); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc double(n: num)"), "{asm}");
    assert!(asm.contains("data_replaceitemoflist("), "{asm}");
    assert!(asm.contains("control_stop(\"this script\")"), "{asm}");
    // The call is hoisted above the statement that reads its result.
    let call = asm.find("double(4);").expect("the call: {asm}");
    let say = asm.find("looks_say(").expect("the say: {asm}");
    assert!(call < say, "the call comes first: {asm}");
    assert!(
        !asm.contains("return"),
        "a `return` emits no block fence: {asm}"
    );
    // And the emitted tree is real raven-asm: a build consumes it.
    let _ = project.build();
}

#[test]
fn returning_calls_are_evaluated_left_to_right() {
    let project = Project::new("call-order").sprite(
        "A",
        r#"sprite "A" {
            fn f(n: num) -> num { return n; }
            fn g(n: num) -> num { return n + 1; }
            on flag_clicked {
                looks::say(f(1) + f(2));
                looks::say(g(3) * f(4));
            }
        }"#,
    );
    let asm = project.expand();
    let at = |needle: &str| {
        asm.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing from\n{asm}"))
    };
    assert!(at("f(1);") < at("f(2);"), "{asm}");
    assert!(at("f(2);") < at("looks_say("), "{asm}");
    assert!(at("g(3);") < at("f(4);"), "{asm}");
}

#[test]
fn a_return_outside_a_proc_is_rejected() {
    let project = Project::new("return-script").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { return; }
        }"#,
    );
    expect_error_contains(&project, "only allowed inside an `fn` body");
}

#[test]
fn a_return_value_in_a_void_proc_is_rejected() {
    let project = Project::new("return-void").sprite(
        "A",
        r#"sprite "A" {
            fn p() { return 1; }
            on flag_clicked { p(); }
        }"#,
    );
    expect_error_contains(&project, "does not return a value");
}

#[test]
fn a_return_value_is_checked_against_the_declared_type() {
    let project = Project::new("return-type").sprite(
        "A",
        r#"sprite "A" {
            fn p() -> num { return "no"; }
            on flag_clicked { p(); }
        }"#,
    );
    expect_error_contains(&project, "the returned value must be `num`, found `str`");
}

// ---------------------------------------------------------------------------
// Correctness fixes
// ---------------------------------------------------------------------------

#[test]
fn a_wildcard_arm_must_be_last() {
    let project = Project::new("wildcard").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let n = 1;
                match n {
                    _ => { looks::say("any"); },
                    1 => { looks::say("one"); },
                }
            }
        }"#,
    );
    expect_error_contains(&project, "the `_` arm must be last");
}

#[test]
fn an_effectful_match_subject_is_copied_into_a_cell() {
    let project = Project::new("match-cell").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                match motion::x_position() {
                    1 => { looks::say("one"); },
                    _ => { looks::say("other"); },
                }
            }
        }"#,
    );
    let asm = project.expand();
    // A sensor is read once, written to a VMS cell, and every arm compares
    // the copy.
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", motion_xposition())"),
        "{asm}"
    );
    assert!(
        asm.contains("operator_equals(data_itemoflist(1, \"_vms\"), 1)"),
        "{asm}"
    );
    assert_eq!(asm.matches("motion_xposition()").count(), 1, "{asm}");
}

#[test]
fn a_variable_match_subject_needs_no_cell() {
    let project = Project::new("match-cell-var").sprite(
        "A",
        r#"sprite "A" {
            let score: num = 0;
            on flag_clicked {
                match score {
                    1 => { looks::say("one"); },
                    2 => { looks::say("two"); },
                    _ => { looks::say("other"); },
                }
            }
        }"#,
    );
    let asm = project.expand();
    // `score` is already a cell, and reading a cell twice cannot disagree with
    // itself, so there is no copy: every arm compares the variable's own cell.
    assert!(
        asm.contains("operator_equals(data_itemoflist(1, \"_vms\"), 1)"),
        "{asm}"
    );
    assert!(
        asm.contains("operator_equals(data_itemoflist(1, \"_vms\"), 2)"),
        "{asm}"
    );
    assert!(!asm.contains("_stack"), "no copy is made: {asm}");
}

#[test]
fn a_pure_match_subject_needs_no_cell() {
    let project = Project::new("match-pure").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                match 1 + 1 {
                    1 => { looks::say("one"); },
                    _ => { looks::say("other"); },
                }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("_vms"), "no cell is needed: {asm}");
    assert!(
        asm.contains("operator_equals(operator_add(1, 1), 1)"),
        "{asm}"
    );
}

#[test]
fn a_single_arm_match_needs_no_cell() {
    let project = Project::new("match-one").sprite(
        "A",
        r#"sprite "A" {
            let score: num = 0;
            on flag_clicked {
                match score {
                    1 => { looks::say("one"); },
                }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("operator_equals(data_itemoflist(1, \"_vms\"), 1)"),
        "{asm}"
    );
    assert_eq!(
        asm.matches("data_itemoflist(1, \"_vms\")").count(),
        1,
        "the variable's own cell, read once: {asm}"
    );
}

#[test]
fn a_const_can_be_a_match_pattern() {
    let project = Project::new("match-const").sprite(
        "A",
        r#"sprite "A" {
            const SIDES: num = 4;
            on flag_clicked {
                let n = 4;
                match n {
                    SIDES => { looks::say("four"); },
                    _ => { looks::say("other"); },
                }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("operator_equals(data_itemoflist(1, \"_vms\"), 4)"),
        "{asm}"
    );
}

#[test]
fn a_macro_cycle_names_the_whole_chain() {
    let project = Project::new("macro-cycle").sprite(
        "A",
        r#"sprite "A" {
            macro a() -> stmts { b!(); }
            macro b() -> stmts { a!(); }
            on flag_clicked { a!(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("the cycle is a → b → a"), "{rendered}");
}

#[test]
fn a_self_recursive_macro_is_still_a_cycle() {
    let project = Project::new("macro-self-cycle").sprite(
        "A",
        r#"sprite "A" {
            macro again() -> stmts { again!(); }
            on flag_clicked { again!(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("expands into itself"), "{rendered}");
    assert!(
        rendered.contains("the cycle is again → again"),
        "{rendered}"
    );
}

#[test]
fn a_macro_body_may_nest_inside_itself() {
    let project = Project::new("macro-nesting").sprite(
        "A",
        r#"sprite "A" {
            let total: num = 4;
            on flag_clicked {
                for i in 0..2 { for j in 0..2 { looks::say(f"{i}{j}"); } }
                while total > 0 { while total > 0 { total -= 1; } }
            }
        }"#,
    );
    let asm = project.expand();
    // Two `for`s and two `while`s, nesting inside themselves; the arena
    // reservation proc has a loop of its own and is not part of the count.
    let body = asm.split("proc __vms_reserve").next().unwrap_or(&asm);
    assert_eq!(body.matches("control_repeat_until").count(), 4, "{asm}");
}

#[test]
fn a_for_can_run_an_inclusive_range() {
    let project = Project::new("for-inclusive").sprite(
        "A",
        r#"sprite "A" {
            let total: num = 0;
            on flag_clicked { for i in 0..=3 { total += i; } }
        }"#,
    );
    let asm = project.expand();
    // `..=` binds the end in cell 3 and repeats until the counter is past it.
    // The project-wide `total` is cell 1 and the loop counter is cell 2.
    assert!(
        asm.contains("data_replaceitemoflist(3, \"_vms\", 3)"),
        "{asm}"
    );
    assert!(
        asm.contains("control_repeat_until(operator_gt(data_itemoflist(2, \"_vms\"), data_itemoflist(3, \"_vms\")))"),
        "{asm}"
    );
}

#[test]
fn a_for_walks_a_list() {
    let project = Project::new("for-each").sprite(
        "A",
        r#"sprite "A" {
            let trail: list<num> = [1, 2, 3];
            on flag_clicked { for x in trail { looks::say(x); } }
        }"#,
    );
    let asm = project.expand();
    // `for_each` reads the run's length cell and indexes the run; the cursor
    // is cell 7 and the loop variable is cell 8.
    assert!(
        asm.contains("data_itemoflist(2, \"_vms\")"),
        "the length is the handle's own cell: {asm}"
    );
    assert!(
        asm.contains(
            "data_itemoflist(operator_add(data_itemoflist(1, \"_vms\"), \
             operator_subtract(data_itemoflist(7, \"_vms\"), 1)), \"_vms\")"
        ),
        "the item is the run's base plus the cursor: {asm}"
    );
}

#[test]
fn a_zero_based_project_indexes_lists_from_zero() {
    let project = Project::new("zero-index").index_base(0).sprite(
        "A",
        r#"sprite "A" {
                let xs: list<num> = [10, 20, 30];
                on flag_clicked {
                    let i = 1;
                    xs[0] = xs[i] + xs.at(2);
                    looks::say(xs.index_of(20));
                    xs.insert(0, 5);
                    xs.remove(1);
                }
            }"#,
    );
    let asm = project.expand();
    // `xs[0]` is Scratch's item 1, and a computed `xs[i]` is `i + 1`.
    assert!(
        asm.contains("data_replaceitemoflist(data_itemoflist(1, \"_heap\")"),
        "the write to xs[0] lands on the first item: {asm}"
    );
    assert!(
        asm.contains("operator_add(data_itemoflist(") && asm.contains(", 1)"),
        "the computed index is offset into Scratch's 1-based addressing: {asm}"
    );
    // `index_of` reports 0-based positions; absence becomes -1.
    assert!(
        asm.contains("__vh_index(1, 20, 7)")
            && asm.contains("operator_subtract(data_itemoflist(2, \"_vms\"), 1)"),
        "index_of subtracts one from Scratch's 1-based position: {asm}"
    );
}

#[test]
fn a_zero_based_for_eaches_from_zero() {
    let project = Project::new("zero-for-each").index_base(0).sprite(
        "A",
        r#"sprite "A" {
                let xs: list<num> = [1, 2, 3];
                on flag_clicked { for x in xs { looks::say(x); } }
            }"#,
    );
    let asm = project.expand();
    // The cursor is the container's own 1-based address even in a 0-based
    // project; the user-visible index base only applies where the program
    // writes an index.
    assert!(
        asm.contains("data_replaceitemoflist(7, \"_vms\", 1)"),
        "the internal cursor starts at one: {asm}"
    );
    assert!(
        asm.contains(
            "control_repeat_until(operator_gt(data_itemoflist(7, \"_vms\"), data_itemoflist(2, \"_vms\")))"
        ),
        "the loop walks until the internal cursor passes the length: {asm}"
    );
}

#[test]
fn an_invalid_index_base_is_a_manifest_error() {
    let project = Project::new("index-base-bad").index_base(2).sprite(
        "A",
        r#"sprite "A" {
                on flag_clicked { looks::say("hi"); }
            }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("`project.index_base` must be 0 or 1"),
        "{rendered}"
    );
}

#[test]
fn a_loop_is_a_forever() {
    let project = Project::new("loop-forever").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { loop { looks::say("on"); } }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("control_forever"), "{asm}");
}

#[test]
fn a_macro_result_type_is_checked() {
    let project = Project::new("macro-result").sprite(
        "A",
        r#"sprite "A" {
            macro bad() -> num { "text" }
            on flag_clicked { looks::say(bad!()); }
        }"#,
    );
    expect_error_contains(
        &project,
        "`bad` is declared `-> num`, but it produces `str`",
    );
}

#[test]
fn an_index_read_has_the_element_type() {
    let project = Project::new("index-read").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked { motion::set_x(xs[1]); }
        }"#,
    );
    let asm = project.expand();
    // `xs[1]` is the run's first item, so the base read is the index.
    assert!(
        asm.contains("data_itemoflist(data_itemoflist(1, \"_vms\"), \"_vms\")"),
        "{asm}"
    );
}

#[test]
fn an_index_write_takes_the_element_type() {
    let project = Project::new("index-write").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked { xs[1] = "text"; }
        }"#,
    );
    expect_error_contains(&project, "`xs` must be `num`, found `str`");
}

#[test]
fn an_index_write_of_the_right_type_is_accepted() {
    let project = Project::new("index-write-ok").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked { xs[1] = 3; }
        }"#,
    );
    let asm = project.expand();
    // The write makes sure the item exists first, then replaces it. An index
    // write in place does not need the heap, so the run stays in the arena.
    assert!(asm.contains("__vm_ensure(1, 1)"), "{asm}");
    assert!(
        asm.contains("data_replaceitemoflist(data_itemoflist(1, \"_vms\"), \"_vms\", 3)"),
        "{asm}"
    );
}

#[test]
fn the_prelude_can_be_shadowed() {
    let project = Project::new("shadow-prelude").sprite(
        "A",
        r#"sprite "A" {
            macro while_loop($cond: expr<bool>, $body: block) -> stmts { $body; }
            on flag_clicked { while 1 > 2 { looks::hide(); } }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("control_repeat_until"), "{asm}");
    assert!(asm.contains("looks_hide"), "{asm}");
}

#[test]
fn two_user_macros_of_the_same_name_are_a_duplicate() {
    let project = Project::new("dup-macro").sprite(
        "A",
        r#"sprite "A" {
            macro m() -> stmts { }
            macro m() -> stmts { }
            on flag_clicked { m!(); }
        }"#,
    );
    expect_error_contains(&project, "declared as a macro more than once");
}

#[test]
fn macros_with_different_arities_overload() {
    let project = Project::new("macro-overload").sprite(
        "A",
        r#"sprite "A" {
            macro mark() -> stmts { looks::say("none"); }
            macro mark($x: expr<num>) -> stmts { looks::say($x); }
            on flag_clicked { mark!(); mark!(7); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_say(\"none\")"), "{asm}");
    assert!(asm.contains("looks_say(7)"), "{asm}");
}

#[test]
fn overlapping_macro_overloads_are_rejected() {
    let project = Project::new("macro-overlap").sprite(
        "A",
        r#"sprite "A" {
            macro mark($a: expr<num>) -> stmts { }
            macro mark($a: expr<num>, $b: expr<num> = 1) -> stmts { }
            on flag_clicked { mark!(1); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("declared as a macro more than once"),
        "{rendered}"
    );
    assert!(rendered.contains("the new overload is"), "{rendered}");
}

#[test]
fn macro_defaults_fill_the_omitted_arguments_in_order() {
    let project = Project::new("macro-defaults").sprite(
        "A",
        r#"sprite "A" {
            macro bump($x: expr<num>, $by: expr<num> = 1) -> num { $x + $by }
            macro next($a: expr<num>, $b: expr<num> = $a * 2) -> num { $b }
            on flag_clicked {
                looks::say(bump!(4));
                looks::say(bump!(4, 3));
                looks::say(next!(4));
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("operator_add(4, 1)"), "{asm}");
    assert!(asm.contains("operator_add(4, 3)"), "{asm}");
    assert!(
        asm.contains("operator_multiply(4, 2)"),
        "a default references an earlier parameter: {asm}"
    );
}

#[test]
fn macro_defaults_must_trail_and_only_annotate_expressions() {
    let trailing = Project::new("macro-default-order").sprite(
        "A",
        r#"sprite "A" {
            macro mark($a: expr<num> = 1, $b: expr<num>) -> stmts { }
            on flag_clicked { mark!(1, 2); }
        }"#,
    );
    let rendered = trailing.expect_error().render();
    assert!(rendered.contains("default"), "{rendered}");

    let block = Project::new("macro-default-block").sprite(
        "A",
        r#"sprite "A" {
            macro mark($body: block = 1) -> stmts { $body; }
            on flag_clicked { mark! { } }
        }"#,
    );
    let rendered = block.expect_error().render();
    assert!(rendered.contains("default"), "{rendered}");
}

#[test]
fn a_macro_must_be_called_with_a_bang() {
    let project = Project::new("macro-bare-call").sprite(
        "A",
        r#"sprite "A" {
            macro mark() -> stmts { looks::say("yes"); }
            on flag_clicked { mark(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("macros are called with `!`"),
        "{rendered}"
    );
    assert!(rendered.contains("mark!(…)"), "{rendered}");
}

#[test]
fn explicit_macro_calls_accept_brackets_and_a_trailing_block() {
    let project = Project::new("macro-bangs").sprite(
        "A",
        r#"sprite "A" {
            macro run($body: block) -> stmts { $body; }
            macro twice($x: expr<num>) -> num { $x + $x }
            on flag_clicked {
                run! { looks::say("hi"); }
                looks::say(twice![2]);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_say(\"hi\")"), "{asm}");
    assert!(asm.contains("operator_add(2, 2)"), "{asm}");
}

#[test]
fn a_macro_temporary_beside_a_parameter_is_renamed() {
    let project = Project::new("hygiene-var").sprite(
        "A",
        r#"sprite "A" {
            macro m($x: expr<num>) -> stmts {
                let x: num = 0;
                x += $x;
            }
            on flag_clicked { m!(1); }
        }"#,
    );
    let asm = project.expand();
    // A macro's `var` is one VMS cell: the temporary is written and read by
    // index, and it never becomes a Scratch variable.
    assert!(!asm.contains("var x"), "no Scratch temporary: {asm}");
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", 0)"),
        "{asm}"
    );
    assert!(
        asm.contains("operator_add(data_itemoflist(1, \"_vms\"), 1)"),
        "{asm}"
    );
}

#[test]
fn an_unsubstituted_parameter_is_a_clear_error() {
    let project = Project::new("hygiene-param").sprite(
        "A",
        r#"sprite "A" {
            macro m() -> stmts { let $x: num = 0; }
            on flag_clicked { m!(); }
        }"#,
    );
    expect_error_contains(&project, "is a macro parameter with no value");
}

// ---------------------------------------------------------------------------
// Bare standard-library names
// ---------------------------------------------------------------------------

#[test]
fn a_user_variable_wins_over_a_bare_standard_library_name() {
    let project = Project::new("bare-value").sprite(
        "A",
        r#"sprite "A" {
            let hide: num = 0;
            on flag_clicked { hide(1); }
        }"#,
    );
    expect_error_contains(&project, "is a value, not a call");
}

#[test]
fn a_user_proc_shadows_a_bare_standard_library_name() {
    let project = Project::new("bare-shadow").sprite(
        "A",
        r#"sprite "A" {
            fn say(text: str) { looks::hide(); }
            on flag_clicked { say("hi"); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("say(\"hi\")"), "{asm}");
    assert!(!asm.contains("looks_say("), "{asm}");
}

// ---------------------------------------------------------------------------
// The emitted tree is not destroyed by a build
// ---------------------------------------------------------------------------

#[test]
fn a_user_file_in_the_asm_directory_survives_a_build() {
    let project = Project::new("asm-keep").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked { looks::hide(); }
        }"#,
    );
    project.write();
    let asm_dir = project.dir.join("dist/asm");
    std::fs::create_dir_all(&asm_dir).expect("create the asm directory");
    let keep = asm_dir.join("notes.txt");
    std::fs::write(&keep, "mine").expect("write the user file");
    let stale = asm_dir.join("src/stale.rasm");
    std::fs::create_dir_all(stale.parent().expect("parent")).expect("create src");
    std::fs::write(&stale, "old").expect("write a stale file");

    let _ = project.build();

    assert!(keep.exists(), "a user file must survive a build");
    assert_eq!(std::fs::read_to_string(&keep).expect("read"), "mine");
    assert!(!stale.exists(), "a stale `.rasm` file is removed");
}

// ---------------------------------------------------------------------------
// Recursion and `_vms` cells
// ---------------------------------------------------------------------------

#[test]
fn a_let_in_a_recursive_proc_is_rejected() {
    let project = Project::new("recursive-let").sprite(
        "A",
        r#"sprite "A" {
            fn p(n: num) {
                let t = n;
                if n > 0 { p(n - 1); }
                looks::say(t);
            }
            on flag_clicked { p(3); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("`p` is recursive"), "{rendered}");
    assert!(rendered.contains("the cycle is p → p"), "{rendered}");
    assert!(rendered.contains("not a stack frame"), "{rendered}");
    assert!(
        rendered.contains("pass the value as a parameter"),
        "{rendered}"
    );
}

#[test]
fn a_for_counter_in_a_recursive_proc_is_rejected() {
    let project = Project::new("recursive-for").sprite(
        "A",
        r#"sprite "A" {
            fn p(n: num) {
                for i in 0..n { looks::say(i); }
                if n > 0 { p(n - 1); }
            }
            on flag_clicked { p(2); }
        }"#,
    );
    expect_error_contains(&project, "is recursive, so a `let` in its body");
}

#[test]
fn mutual_recursion_reports_a_chain_through_the_cycle() {
    let project = Project::new("recursive-mutual").sprite(
        "A",
        r#"sprite "A" {
            fn a(n: num) { let t = n; b(n); }
            fn b(n: num) { a(n); }
            on flag_clicked { a(1); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("a → b → a") || rendered.contains("b → a → b"),
        "{rendered}"
    );
}

#[test]
fn a_recursive_proc_without_block_locals_still_builds() {
    let project = Project::new("recursive-ok").sprite(
        "A",
        r#"sprite "A" {
            fn count(n: num) {
                if n <= 0 { return; }
                count(n - 1);
            }
            on flag_clicked { count(5); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("count("), "{asm}");
    // A recursive procedure that keeps everything in its parameters is fine.
    let _ = project.build();
}

#[test]
fn a_recursive_fn_is_rejected() {
    let project = Project::new("recursive-fn").sprite(
        "A",
        r#"sprite "A" {
            fn fact(n: num) -> num {
                if n <= 1 { return 1; }
                return n * fact(n - 1);
            }
            on flag_clicked { looks::say(fact(5)); }
        }"#,
    );
    expect_error_contains(&project, "is recursive and returns a value");
}

// ---------------------------------------------------------------------------
// The memory system's own surface
// ---------------------------------------------------------------------------

#[test]
fn a_scalar_var_is_a_cell_and_never_a_scratch_variable() {
    let project = Project::new("vms-scalar").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 7;
            on flag_clicked { n += 1; looks::say(n); }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("list _vms = [7];"),
        "the declaration's value is the cell's: {asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", operator_add("),
        "`n += 1` rewrites the cell: {asm}"
    );
    assert!(!asm.contains("var n"), "{asm}");
    assert!(!asm.contains("data_variable("), "{asm}");
    assert!(!asm.contains("data_setvariableto"), "{asm}");
}

#[test]
fn the_raw_variable_blocks_are_refused_with_an_explanation() {
    for call in [
        "data::value_of(n)",
        "data::set_variable_to(n, 1)",
        "data::change_variable_by(n, 1)",
    ] {
        let source = format!(
            r#"sprite "A" {{
                let n: num = 0;
                on flag_clicked {{ {call}; }}
            }}"#
        );
        let project = Project::new("forbidden").sprite("A", &source);
        let rendered = project.expect_error().render();
        assert!(
            rendered.contains("is not available in raven"),
            "`{call}` produced:\n{rendered}"
        );
        assert!(
            rendered.contains("VMS cell")
                || rendered.contains("virtual memory")
                || rendered.contains("raw Scratch"),
            "`{call}` produced:\n{rendered}"
        );
    }
}

#[test]
fn a_project_wide_scalar_lives_in_the_one_arena() {
    let project = Project::new("gvm")
        .stage("stage { pub let best: num = 4; }")
        .sprite(
            "A",
            r#"sprite "A" {
                on flag_clicked {
                    if best < 10 { best = best + 1; }
                }
            }"#,
        );
    let asm = project.expand();
    assert!(
        asm.contains("global list _vms = [4];"),
        "one cell, holding its declared value, on the stage: {asm}"
    );
    assert!(asm.contains("data_itemoflist(1, \"_vms\")"), "{asm}");
    assert!(asm.contains("data_replaceitemoflist(1, \"_vms\""), "{asm}");
    assert!(!asm.contains("data_variable("), "{asm}");
}

#[test]
fn a_struct_is_a_frame_of_cells_read_by_constant_index() {
    let project = Project::new("struct").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            let home: Point = Point { x: 1, y: 2 };
            on flag_clicked {
                home.x = home.y + 1;
                looks::say(home.x);
            }
        }"#,
    );
    let asm = project.expand();
    // Two cells, holding the declaration's values.
    assert!(asm.contains("list _vms = [1, 2];"), "{asm}");
    // `home.x` is cell 1, `home.y` is cell 2, and each is one block.
    assert!(
        asm.contains(
            "data_replaceitemoflist(1, \"_vms\", operator_add(data_itemoflist(2, \"_vms\"), 1))"
        ),
        "{asm}"
    );
    assert!(
        asm.contains("looks_say(data_itemoflist(1, \"_vms\"))"),
        "{asm}"
    );
    assert!(!asm.contains("data_variable("), "{asm}");
}

#[test]
fn a_nested_struct_composes_constants() {
    let project = Project::new("struct-nested").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            struct Segment { from: Point, to: Point }
            on flag_clicked {
                let seg: Segment = Segment {
                    from: Point { x: 0, y: 0 },
                    to: Point { x: 3, y: 4 },
                };
                looks::say(seg.to.x);
            }
        }"#,
    );
    let asm = project.expand();
    // In the VMS, `from` is cells 1-2 and `to` is 3-4, so `seg.to.x` is cell 3
    // (two offsets added at compile time); cells 5-8 hold the initializers.
    assert!(
        asm.contains("looks_say(data_itemoflist(3, \"_vms\"))"),
        "{asm}"
    );
    assert!(!asm.contains("_stack"), "{asm}");
}

#[test]
fn a_struct_is_not_a_value() {
    let project = Project::new("struct-value").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            let home: Point = Point { x: 1, y: 2 };
            on flag_clicked { looks::say(home); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("which is not one value"), "{rendered}");
}

#[test]
fn an_unknown_field_lists_the_fields() {
    let project = Project::new("struct-field").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            let home: Point = Point { x: 1, y: 2 };
            on flag_clicked { looks::say(home.z); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("has no field `z`"), "{rendered}");
}

#[test]
fn a_list_method_is_the_block_it_says_it_is() {
    let project = Project::new("list-methods").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                xs.push(1);
                xs.insert(1, 2);
                xs.remove(1);
                let n = xs.len();
                let at = xs.at(n);
                if xs.contains(1) { looks::say(at); }
                if !xs.is_empty() { looks::say(xs.text()); }
                xs.clear();
            }
        }"#,
    );
    let asm = project.expand();
    // Every mutating method is one call to the memory manager, and every read
    // is a run of the heap at a computed index.
    assert!(asm.contains("__vh_push(1, 1)"), "{asm}");
    assert!(asm.contains("__vh_insert(1, 1, 2)"), "{asm}");
    assert!(asm.contains("__vh_remove(1, 1)"), "{asm}");
    assert!(
        asm.contains("data_itemoflist(2, \"_heap\")"),
        "`len` is the handle's length cell: {asm}"
    );
    assert!(asm.contains("__vh_index(1, 1,"), "`contains`: {asm}");
    assert!(asm.contains("__vh_text(1,"), "`text`: {asm}");
    assert!(
        asm.contains("data_replaceitemoflist(2, \"_heap\", 0)"),
        "`clear` forgets the length: {asm}"
    );
    // There is a Scratch list, but it is the heap, not the raven list.
    assert!(!asm.contains("list xs ="), "{asm}");
    let _ = project.build();
}

#[test]
fn a_map_is_one_list_of_alternating_keys_and_values() {
    let project = Project::new("map").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            on flag_clicked {
                scores.set("a", 1);
                scores.set("b", 2);
                let found = scores.get("a");
                let n = scores.len();
                if scores.has("b") { looks::say(f"{found}{n}"); }
                scores.remove("a");
            }
        }"#,
    );
    let asm = project.expand();
    // A map is a run of the heap holding alternating keys and values: there is
    // no Scratch list for it.
    assert!(!asm.contains("list scores ="), "{asm}");
    // `set` finds the key once, then replaces the value after it or appends the
    // pair.
    assert!(asm.contains("__vh_index(1, \"a\","), "{asm}");
    assert!(asm.contains("__vh_push(1, \"a\")"), "{asm}");
    assert!(asm.contains("__vh_push(1, 1)"), "{asm}");
    assert!(asm.contains("control_if_else("), "{asm}");
    // `get` is guarded, so a missing key cannot read the first key's value.
    assert!(asm.contains("control_if(operator_gt("), "{asm}");
    assert!(
        asm.contains("operator_divide(data_itemoflist(2, \"_heap\"), 2)"),
        "`len` is half the run: {asm}"
    );
    // `remove` removes the key and the value that follows it.
    assert!(asm.matches("__vh_remove(1,").count() >= 2, "{asm}");
    let _ = project.build();
}

#[test]
fn a_for_loop_walks_a_map_as_key_and_value_pairs() {
    let project = Project::new("for-map").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            on flag_clicked {
                for key, value in scores {
                    looks::say(key);
                    looks::say(f"{value}");
                }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("control_repeat_until("), "{asm}");
    assert!(asm.contains(", 2)"), "the cursor advances by a pair: {asm}");
    assert!(
        asm.contains("operator_add(data_itemoflist(4, \"_vms\"), 1)"),
        "the value is the cell after the key: {asm}"
    );
    assert!(asm.matches("looks_say(").count() == 2, "{asm}");
}

#[test]
fn a_for_loop_shadows_and_restores_an_outer_binding() {
    let project = Project::new("for-shadow").sprite(
        "A",
        r#"sprite "A" {
            let i: num = 7;
            on flag_clicked {
                for i in 0..3 {
                    i = 99;
                }
                looks::say(i);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("looks_say(data_itemoflist(1, \"_vms\"))"),
        "the outer binding is still the one the script reads: {asm}"
    );
}

#[test]
fn a_for_loop_refuses_to_change_the_place_it_is_walking() {
    let project = Project::new("for-borrow-list").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2];
            on flag_clicked {
                for x in xs {
                    xs.push(x);
                }
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "cannot be changed while this `for` loop is walking it",
    );
}

#[test]
fn a_map_loop_refuses_a_write_to_the_map() {
    let project = Project::new("for-borrow-map").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            on flag_clicked {
                for key, value in scores {
                    scores.remove(key);
                }
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "cannot be changed while this `for` loop is walking it",
    );
}

#[test]
fn a_for_loop_refuses_a_function_that_changes_the_walked_container() {
    let project = Project::new("for-borrow-fn").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2];
            let scores: map<str, num> = [];
            fn add() { xs.push(1); }
            fn drop(key: str) { scores.remove(key); }
            on flag_clicked {
                for x in xs { add(); }
                for key, value in scores { drop(key); }
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("can change `xs` while this `for` loop is walking it"),
        "{rendered}"
    );
}

#[test]
fn a_map_loop_refuses_a_function_that_changes_the_map() {
    let project = Project::new("for-borrow-map-fn").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            fn drop(key: str) { scores.remove(key); }
            on flag_clicked {
                for key, value in scores { drop(key); }
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "can change `scores` while this `for` loop is walking it",
    );
}

#[test]
fn a_for_loop_refuses_a_transitive_writer_and_a_macro_writer() {
    let project = Project::new("for-borrow-transitive").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2];
            macro grow() -> stmts { xs.push(1); }
            fn add() { grow!(); }
            fn bump() { add(); }
            on flag_clicked {
                for x in xs { bump(); }
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "can change `xs` while this `for` loop is walking it",
    );
}

#[test]
fn a_for_loop_allows_a_function_that_only_reads_the_walked_container() {
    let project = Project::new("for-borrow-reader").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2];
            fn total() -> num { return xs.len(); }
            on flag_clicked {
                for x in xs { looks::say(total()); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_say"), "{asm}");
}

#[test]
fn list_methods_change_and_extend_the_run() {
    let project = Project::new("list-methods").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2, 3];
            let more: list<num> = [4];
            on flag_clicked {
                xs.set(1, 9);
                xs.reverse();
                xs.extend(more);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("9"), "{asm}");
    assert!(asm.matches("control_repeat_until").count() >= 2, "{asm}");
    assert!(
        asm.contains("__vh_push("),
        "extend pushes onto the run: {asm}"
    );
    assert!(!asm.contains("for_each"), "{asm}");
}

#[test]
fn container_copy_loops_stop_when_the_cursor_passes_the_end() {
    let project = Project::new("container-copy-loops").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let xs: list<num> = [1, 2, 3];
                let ys: list<num> = xs.clone();
                ys.extend(xs);
                looks::say(ys.len());
            }
        }"#,
    );
    let asm = project.expand();
    assert_eq!(
        asm.matches("control_repeat_until(operator_gt(").count(),
        2,
        "clone and extend copy until the cursor passes the length: {asm}"
    );
    assert!(
        !asm.contains("control_repeat_until(operator_not(operator_gt("),
        "a negated test would skip the copy loop entirely: {asm}"
    );
    let _ = project.build();
}

#[test]
fn a_map_get_or_reports_the_fallback_without_writing() {
    let project = Project::new("map-get-or").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            on flag_clicked {
                let n = scores.get_or("a", 0);
                looks::say(n);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("control_if(operator_gt("), "{asm}");
    assert!(asm.contains("looks_say("), "{asm}");
}

#[test]
fn a_map_get_or_checks_the_fallback_type() {
    let project = Project::new("map-get-or-type").sprite(
        "A",
        r#"sprite "A" {
            let scores: map<str, num> = [];
            on flag_clicked {
                let n = scores.get_or("a", "none");
                looks::say(n);
            }
        }"#,
    );
    expect_error_contains(&project, "the fallback value");
}

#[test]
fn a_method_that_does_not_exist_says_what_does() {
    let project = Project::new("method-missing").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked { xs.wibble(); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("has no method `wibble`"), "{rendered}");
    assert!(rendered.contains("`push`"), "{rendered}");
}

#[test]
fn a_statement_after_a_return_is_unreachable() {
    let project = Project::new("unreachable").sprite(
        "A",
        r#"sprite "A" {
            fn p() -> num {
                return 1;
                looks::say("no");
            }
            on flag_clicked { let n = p(); looks::say(n); }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("unreachable"), "{rendered}");
    assert!(
        rendered.contains("nothing attaches below one"),
        "{rendered}"
    );
}

// ---------------------------------------------------------------------------
// Debug output
// ---------------------------------------------------------------------------

#[test]
fn a_plain_build_writes_only_the_archive() {
    let project = Project::new("plain-build")
        .sprite("A", r#"sprite "A" { on flag_clicked { looks::hide(); } }"#);
    let _ = project.build();
    let dist = project.dir.join("dist");
    let names: Vec<String> = std::fs::read_dir(&dist)
        .expect("dist exists")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["test.sb3".to_string()], "{names:?}");
}

#[test]
fn a_debug_build_writes_the_asm_and_the_project_json() {
    let project = Project::new("debug-build")
        .sprite("A", r#"sprite "A" { on flag_clicked { looks::hide(); } }"#);
    let _ = project.build();
    let mut options = project.options();
    options.debug = true;
    let result = driver::build(&options).expect("build with --debug");
    let asm = result.asm_dir.expect("--debug keeps the tree");
    assert!(asm.join("raven-asm.toml").exists(), "the staging manifest");
    assert!(asm.join("src/stage.rasm").exists(), "the lowered stage");
    let json = project.dir.join("dist/project.json");
    let text = std::fs::read_to_string(&json).expect("project.json");
    assert!(text.contains("\"targets\""), "{text}");
    // The two outputs describe the same project.
    let rebuilt = raven_asm::compile::build(&asm.join(raven_asm::manifest::MANIFEST_NAME))
        .expect("the emitted tree is a raven-asm project");
    assert_eq!(
        serde_json::to_value(&rebuilt.project).expect("serialize"),
        serde_json::from_str::<serde_json::Value>(&text).expect("parse"),
        "the kept raven-asm must rebuild to the kept project.json"
    );
}

// ---------------------------------------------------------------------------
// Reading a list, and why a boolean cannot be stored
// ---------------------------------------------------------------------------

/// A list written in place is a *table*, and stays in the fixed arena. Only a
/// run that is pushed to or inserted into is a heap object — and the two live in
/// different lists for Scratch's own reason: `add to list` is refused once a
/// list holds 200,000 items, so a large table sharing an arena with a growing
/// run would freeze it.
#[test]
fn a_table_written_in_place_stays_out_of_the_heap() {
    let project = Project::new("table").sprite(
        "A",
        r#"sprite "A" {
            pub let table: list<num> = [1, 2, 3];
            pub let log: list<num> = [];
            on flag_clicked {
                table[1] = table[2];
                log.push(1);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("__vm_ensure("),
        "the table's in-place write stays in `_vms`: {asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(operator_add(data_itemoflist("),
        "and the write itself names `_vms`: {asm}"
    );
    assert!(
        asm.contains("__vh_push("),
        "the growing list is the heap's: {asm}"
    );
    assert!(
        !asm.contains("__vm_push("),
        "the table is never grown: {asm}"
    );
    let _ = project.build();
}

/// A value-producing helper writes its answer into a cell the caller names, and
/// a procedure call's arguments are positional — so the answer cell is last in
/// the declaration and last in the call. The caller copies it into a cell of its
/// own, so a second call in the same expression cannot overwrite the first.
#[test]
fn a_value_helper_takes_the_answer_cell_last() {
    let project = Project::new("helper-out").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                let n = xs.index_of(1);
                let t = xs.text();
                looks::say(f"{n}{t}");
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("proc __vm_text(h: num, letters: num, out: num) warp"),
        "the answer cell is declared last: {asm}"
    );
    assert!(
        asm.contains("__vm_text(1, 0, 4)"),
        "and passed last, after the element rule: {asm}"
    );
    assert!(
        asm.contains("data_replaceitemoflist(7, \"_vms\", data_itemoflist(4, \"_vms\"))"),
        "the caller copies the answer into a cell of its own: {asm}"
    );
    assert!(asm.contains("__vm_index(1, 1, 4)"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_list_a_macro_pushes_to_is_growable() {
    // A mutating method inside a macro body names its list directly — a macro
    // cannot be handed one to push to — so the scan sees it and the run goes to
    // the heap.
    let project = Project::new("macro-push").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            macro add_one() -> stmts { xs.push(1); }
            on flag_clicked { add_one!(); }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("list _heap = ["),
        "the run is the heap's: {asm}"
    );
    assert!(asm.contains("__vh_push("), "{asm}");
    assert!(!asm.contains("list xs ="), "{asm}");
    let _ = project.build();
}

#[test]
fn a_list_is_a_place_and_not_a_value() {
    let project = Project::new("list-value").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let a: list<num> = [1];
                let b: list<num> = a;
                looks::say(a.len());
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(
        rendered.contains("`a` is used after it was moved"),
        "{rendered}"
    );
}

#[test]
fn every_way_of_reading_a_list_is_the_block_it_says_it_is() {
    let project = Project::new("list-reads").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                let a = xs[1];
                let b = xs.at(2);
                let c = xs.first();
                let d = xs.last();
                let e = xs.len();
                let f = xs.text();
                let h = xs.index_of(1);
                if xs.contains(1) { looks::say("has 1"); }
                if !xs.is_empty() { looks::say(f"{a}{b}{c}{d}{e}{f}{h}"); }
            }
        }"#,
    );
    let asm = project.expand();
    // Every read is the run of the arena at an index: a constant index folds
    // its `- 1`, a computed one does not.
    assert!(
        asm.contains("data_itemoflist(data_itemoflist(1, \"_vms\"), \"_vms\")"),
        "`xs[1]` and `xs.first()`: {asm}"
    );
    assert!(
        asm.contains("data_itemoflist(operator_add(data_itemoflist(1, \"_vms\"), 1), \"_vms\")"),
        "`xs.at(2)`: {asm}"
    );
    assert!(
        asm.contains(
            "operator_add(data_itemoflist(1, \"_vms\"), \
             operator_subtract(data_itemoflist(2, \"_vms\"), 1))"
        ),
        "`last` reads at the length: {asm}"
    );
    assert!(
        asm.contains("data_itemoflist(2, \"_vms\")"),
        "`len` is the handle's length cell: {asm}"
    );
    assert!(asm.contains("__vm_text(1,"), "`text`: {asm}");
    assert!(asm.contains("__vm_index(1, 1,"), "`index_of`: {asm}");
    assert!(
        asm.contains("operator_equals(data_itemoflist(2, \"_vms\"), 0)"),
        "`is_empty` is a length test: {asm}"
    );
    assert!(!asm.contains("data_listcontents"), "{asm}");
}

#[test]
fn a_boolean_literal_is_a_constant_comparison() {
    let project = Project::new("bool-literal").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                if true { looks::say("always"); }
                if !false { looks::say("also"); }
                looks::say(f"{true} {false}");
            }
        }"#,
    );
    let asm = project.expand();
    // Scratch has no `true`/`false` block, so each literal is the one-block
    // comparison that has that constant value.
    assert!(asm.contains("control_if(operator_equals(1, 1))"), "{asm}");
    assert!(asm.contains("operator_not(operator_equals(1, 0))"), "{asm}");
    let _ = project.build();
}

/// A boolean is stored as scratch keeps it — its own `true`/`false` in a cell or
/// a list item — and read back with `<cell = "true">`. `Cast.compare` falls back
/// to `String(value)` when a side is not a number, so that one comparison reads a
/// stored boolean and a stored `"true"`/`"false"` alike.
#[test]
fn a_boolean_var_round_trips_through_its_cell() {
    let project = Project::new("bool-var").sprite(
        "A",
        r#"sprite "A" {
            let live: bool = false;
            on flag_clicked {
                live = 1 > 0;
                if live { looks::say("live"); }
                looks::say(f"{live}");
            }
        }"#,
    );
    let asm = project.expand();
    // The declared `false` is the cell's own value.
    assert!(asm.contains("list _vms = [false];"), "{asm}");
    // A write stores the block's value; a read turns it back into a block.
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", operator_gt(1, 0))"),
        "{asm}"
    );
    assert!(
        asm.contains("control_if(operator_equals(data_itemoflist(1, \"_vms\"), \"true\"))"),
        "{asm}"
    );
    let _ = project.build();
}

#[test]
fn a_let_can_hold_a_boolean() {
    let project = Project::new("bool-let").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                let found = xs.contains(2);
                if found { looks::say("found"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vm_index(1, 2,"), "{asm}");
    assert!(
        asm.contains(
            "data_replaceitemoflist(6, \"_vms\", operator_gt(data_itemoflist(5, \"_vms\"), 0))"
        ),
        "the found flag is the index test: {asm}"
    );
    assert!(
        asm.contains("control_if(operator_equals(data_itemoflist(6, \"_vms\"), \"true\"))"),
        "{asm}"
    );
}

#[test]
fn a_list_of_booleans_round_trips() {
    let project = Project::new("bool-list").sprite(
        "A",
        r#"sprite "A" {
            let flags: list<bool> = [];
            on flag_clicked {
                flags.push(true);
                flags.push(2 > 3);
                if flags.at(1) { looks::say("first"); }
                if !flags.last() { looks::say("last"); }
                if flags.contains(true) { looks::say("some"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("list flags ="), "{asm}");
    assert!(asm.contains("__vh_push(1, operator_equals(1, 1))"), "{asm}");
    assert!(asm.contains("__vh_push(1, operator_gt(2, 3))"), "{asm}");
    assert!(
        asm.contains("data_itemoflist(data_itemoflist(1, \"_heap\"), \"_heap\"), \"true\")"),
        "a stored item is turned back into a block: {asm}"
    );
    assert!(
        asm.contains("operator_subtract(data_itemoflist(2, \"_heap\"), 1)), \"_heap\"), \"true\")"),
        "`last` too: {asm}"
    );
    assert!(
        asm.contains("__vh_index(1, operator_equals(1, 1),"),
        "`contains` finds a stored boolean: {asm}"
    );
    let _ = project.build();
}

#[test]
fn a_map_can_hold_booleans() {
    let project = Project::new("bool-map").sprite(
        "A",
        r#"sprite "A" {
            let seen: map<str, bool> = [];
            on flag_clicked {
                seen.set("a", 1 > 0);
                if seen.get("a") { looks::say("yes"); }
                if !seen.has("b") { looks::say("no"); }
                if seen.is_empty() { looks::say("empty"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("list seen ="), "{asm}");
    assert!(
        asm.contains("__vh_push(1, operator_gt(1, 0))"),
        "the value is stored as it is: {asm}"
    );
    assert!(
        asm.contains("data_itemoflist(operator_add(data_itemoflist("),
        "the guarded read: {asm}"
    );
    assert!(asm.contains(", \"true\"))"), "and converted back: {asm}");
    assert!(asm.contains("__vh_index(1, \"b\","), "`has`: {asm}");
    let _ = project.build();
}

#[test]
fn an_fn_can_return_a_boolean() {
    let project = Project::new("bool-proc").sprite(
        "A",
        r#"sprite "A" {
            fn positive(n: num) -> bool {
                if n <= 0 { return false; }
                return true;
            }
            fn is_even(n: num) -> bool {
                return n % 2 == 0;
            }
            on flag_clicked {
                if positive(3) { looks::say("positive"); }
                let even = is_even(4);
                if even && positive(1) { looks::say("both"); }
            }
        }"#,
    );
    let asm = project.expand();
    // The result is a cell of `_vms`, written by `return` ...
    assert!(asm.contains("data_replaceitemoflist("), "{asm}");
    assert!(
        asm.contains("operator_equals(1, 0)"),
        "`return false`: {asm}"
    );
    // ... and read back as a comparison, so it can be a condition.
    assert!(
        asm.contains("control_if(operator_equals(data_itemoflist("),
        "{asm}"
    );
    assert!(
        asm.contains("operator_and(operator_equals(data_itemoflist("),
        "a returned boolean combines with `&&`: {asm}"
    );
    let _ = project.build();
}

#[test]
fn a_struct_can_have_a_boolean_field() {
    let project = Project::new("bool-field").sprite(
        "A",
        r#"sprite "A" {
            struct Mark { at: num, prime: bool }
            let hit: Mark = Mark { at: 7, prime: true };
            on flag_clicked {
                hit.prime = hit.at > 5;
                if hit.prime { looks::say("prime"); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("list _vms = [7, true];"), "{asm}");
    assert!(
        asm.contains(
            "data_replaceitemoflist(2, \"_vms\", operator_gt(data_itemoflist(1, \"_vms\"), 5))"
        ),
        "{asm}"
    );
    assert!(
        asm.contains("control_if(operator_equals(data_itemoflist(2, \"_vms\"), \"true\"))"),
        "{asm}"
    );
    let _ = project.build();
}

#[test]
fn a_project_wide_boolean_lives_in_the_one_arena() {
    let project = Project::new("bool-global")
        .stage("stage { pub let ready: bool = true; }")
        .sprite(
            "A",
            r#"sprite "A" {
                on flag_clicked {
                    ready = 1 < 2;
                    if ready { looks::say("ready"); }
                }
            }"#,
        );
    let asm = project.expand();
    assert!(asm.contains("global list _vms = [true];"), "{asm}");
    assert!(
        asm.contains("data_replaceitemoflist(1, \"_vms\", operator_lt(1, 2))"),
        "{asm}"
    );
    assert!(
        asm.contains("control_if(operator_equals(data_itemoflist(1, \"_vms\"), \"true\"))"),
        "{asm}"
    );
    let _ = project.build();
}

#[test]
fn a_boolean_is_still_a_first_class_expression() {
    let project = Project::new("bool-expr").sprite(
        "A",
        r#"sprite "A" {
            fn note(text: str, condition: bool) {
                if condition { looks::say(text); }
            }
            on flag_clicked {
                note("both", (1 > 0) && (2 > 0));
                note("not", !(1 > 2) || 2 > 1);
                note("plain", sensing::mouse_down());
                note("literal", true);
                if motion::y_position() > 0 { looks::say("up"); }
                while sensing::key_pressed(Key::Space) { control::wait(0.1); }
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("operator_and"), "{asm}");
    assert!(asm.contains("operator_or"), "{asm}");
    assert!(asm.contains("operator_not"), "{asm}");
    assert!(
        asm.contains("argument_reporter_boolean(\"condition\")"),
        "a `bool` parameter is a real boolean block: {asm}"
    );
    let _ = project.build();
}

// ---------------------------------------------------------------------------
// The console, and watches
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The decorators: storage, not syntax
// ---------------------------------------------------------------------------

/// `@scratch_sprite` moves a `var` or a `list` out of the virtual memory system
/// and into a real Scratch variable or list. Nothing else changes: the name, the
/// type, and every statement that reads or writes it are the ones a cell would
/// have lowered to.
/// A Scratch-storage name is a Scratch variable in `project.json`, not just in
/// the raven-asm: the editor's variable pane is where the user goes to see it.
/// A boolean out of a Scratch-storage variable is read back as a block, the same
/// way one out of a cell is: Scratch stores a value, and a condition needs a
/// block.
/// `watch` is about the monitor and the decorator about the storage, so they
/// compose: a watched Scratch-storage name is declared visible, and nothing
/// writes a mirror of the variable onto itself.
/// A list literal is a list of items, not one string. Scratch keeps a list's
/// value as an array, so the declaration has to become one.
#[test]
fn a_list_literal_becomes_one_item_per_value() {
    let project = Project::new("list-literal").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2, 3];
            let words: list<str> = ["a", "b"];

            on flag_clicked { looks::say(f"{xs.len()}"); }
        }"#,
    );
    project.write();
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("the fixture builds");
    let text = std::fs::read_to_string(project.dir.join("dist/project.json"))
        .expect("--debug writes project.json");
    let built: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    let lists = built["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .find(|t| t["isStage"] == true)
        .expect("the stage")["lists"]
        .as_object()
        .expect("lists")
        .clone();
    let items_of = |name: &str| {
        lists
            .values()
            .find(|v| v[0] == name)
            .unwrap_or_else(|| panic!("no list called {name}"))[1]
            .clone()
    };
    // Both lists are runs of the one project arena, which the stage declares: a
    // handle of `base, length, capacity`, then the items themselves. `xs` starts
    // at cell 4 and `words` at cell 10.
    assert_eq!(
        items_of("_vms"),
        serde_json::json!([4, 3, 3, 1, 2, 3, 10, 2, 2, "a", "b"]),
        "the arena holds both runs"
    );
    assert!(
        lists.values().all(|v| v[0] != "xs" && v[0] != "words"),
        "neither list is a Scratch list: {lists:?}"
    );
}

/// A WAV with a canonical header and no samples, which is all the asset loader
/// needs to accept the file and read its format.
fn silence_wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&36u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&22050u32.to_le_bytes());
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&0u32.to_le_bytes());
    wav
}

/// Asset metadata is written as Rust-style attributes before the declaration:
/// a costume carries its rotation centre and bitmap resolution, and a sound
/// carries the format, rate and sample count the source spelled out.
#[test]
fn asset_metadata_reaches_the_project() {
    let project = Project::new("asset-metadata").stage(
        r#"stage {
            #[bitmap_resolution(2)]
            #[center(12.5, -4)]
            costume "hero" = "assets/blank.svg";

            #[format("wav")]
            #[rate(48000)]
            #[sample_count(1234)]
            sound "beep" = "assets/beep.wav";
        }"#,
    );
    project.write();
    std::fs::write(project.dir.join("assets/beep.wav"), silence_wav()).expect("write the wav");
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("asset metadata builds");
    let text =
        std::fs::read_to_string(project.dir.join("dist/project.json")).expect("project.json");
    let built: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    let stage = &built["targets"][0];
    let costume = &stage["costumes"][0];
    assert_eq!(costume["name"], "hero", "{costume}");
    assert_eq!(costume["bitmapResolution"], 2, "{costume}");
    assert_eq!(costume["rotationCenterX"], 12.5, "{costume}");
    assert_eq!(costume["rotationCenterY"], -4.0, "{costume}");
    let sound = &stage["sounds"][0];
    assert_eq!(sound["name"], "beep", "{sound}");
    assert_eq!(sound["format"], "wav", "{sound}");
    assert_eq!(sound["rate"], 48000, "{sound}");
    assert_eq!(sound["sampleCount"], 1234, "{sound}");
}

/// Assets install in a fixed order: the target's own declarations first in
/// source order, then the modules it uses depth-first with dependencies before
/// the module that imports them.
#[test]
fn asset_order_is_own_then_modules_then_dependencies() {
    let project = Project::new("asset-order")
        .stage(
            r#"use lib::a;
use lib::b;

stage {
            costume "own" = "assets/blank.svg";
            sound "own_snd" = "assets/beep.wav";
        }"#,
        )
        .module(
            "lib/c",
            r#"costume "c" = "assets/blank.svg";
sound "c_snd" = "assets/beep.wav";"#,
        )
        .module(
            "lib/a",
            r#"use lib::c;
costume "a" = "assets/blank.svg";
sound "a_snd" = "assets/beep.wav";"#,
        )
        .module(
            "lib/b",
            r#"costume "b" = "assets/blank.svg";
sound "b_snd" = "assets/beep.wav";"#,
        );
    project.write();
    std::fs::write(project.dir.join("assets/beep.wav"), silence_wav()).expect("write the wav");
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("ordered assets build");
    let text =
        std::fs::read_to_string(project.dir.join("dist/project.json")).expect("project.json");
    let built: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    let stage = &built["targets"][0];
    let costumes: Vec<&str> = stage["costumes"]
        .as_array()
        .expect("costumes")
        .iter()
        .filter_map(|costume| costume["name"].as_str())
        .collect();
    let sounds: Vec<&str> = stage["sounds"]
        .as_array()
        .expect("sounds")
        .iter()
        .filter_map(|sound| sound["name"].as_str())
        .collect();
    assert_eq!(costumes, ["own", "c", "a", "b"], "{costumes:?}");
    assert_eq!(sounds, ["own_snd", "c_snd", "a_snd", "b_snd"], "{sounds:?}");
}

/// The retired bulk and brace forms, duplicate asset names and malformed
/// metadata each get a diagnostic that names what to write instead.
#[test]
fn asset_errors_name_the_shape() {
    let bulk = Project::new("bulk-removed").stage(
        r#"stage {
            costume ["one", "two"] = ["assets/blank.svg"];
        }"#,
    );
    let rendered = bulk.expect_error().render();
    assert!(
        rendered.contains("bulk costume declarations are not supported"),
        "{rendered}"
    );
    assert!(rendered.contains("attributes"), "{rendered}");

    let braces = Project::new("brace-removed").stage(
        r#"stage {
            costume "hero" = "assets/blank.svg" { center: [0, 0] };
        }"#,
    );
    let rendered = braces.expect_error().render();
    assert!(
        rendered.contains("costume metadata is written as attributes"),
        "{rendered}"
    );

    let duplicate = Project::new("duplicate-asset").stage(
        r#"stage {
            costume "hero" = "assets/blank.svg";
            costume "hero" = "assets/blank.svg";
        }"#,
    );
    let rendered = duplicate.expect_error().render();
    assert!(
        rendered.contains("declared as a costume more than once"),
        "{rendered}"
    );

    let bad_attribute = Project::new("bad-asset-attribute").stage(
        r#"stage {
            #[sample_count(12)]
            costume "hero" = "assets/blank.svg";
        }"#,
    );
    let rendered = bad_attribute.expect_error().render();
    assert!(
        rendered.contains("`costume` has no attribute `sample_count`"),
        "{rendered}"
    );
    assert!(rendered.contains("bitmap_resolution"), "{rendered}");
}

/// `sound` is a declaration keyword *and* the name of a module, so
/// `sound::play(…)` has to parse as a call rather than as a declaration.
#[test]
fn a_keyword_module_name_still_calls() {
    let project = Project::new("sound-call").sprite(
        "A",
        r#"sprite "A" {
            sound "beep" = "assets/beep.wav";

            on flag_clicked {
                sound::play(Sound::from("beep"));
            }
        }"#,
    );
    project.write();
    std::fs::write(project.dir.join("assets/beep.wav"), silence_wav()).expect("write the wav");
    let asm = project.expand();
    assert!(asm.contains("sound_play(\"beep\")"), "{asm}");
}

/// A menu is written as a variant when raven knows its values, and as the name's
/// A menu is written as a variant when raven knows its values, and as the name's
/// own literal when the project declares them.
#[test]
fn a_declared_name_is_a_literal_and_a_known_value_is_a_variant() {
    let project = Project::new("menu-spelling").sprite(
        "Player",
        r#"sprite "Player" {
            costume "blank" = "assets/blank.svg";
            sound "beep" = "assets/beep.wav";

            on flag_clicked {
                looks::switch_costume_to(Costume::from("blank"));
                sound::play(Sound::from("beep"));
                motion::goto(Goto::MousePointer);
                control::wait_until(sensing::touching_object(TouchingObject::EdgeOfStage));
            }
        }"#,
    );
    let asm = project.expand();
    // A declared name reaches the project as the string it was declared as.
    assert!(asm.contains("looks_switchcostumeto(\"blank\")"), "{asm}");
    assert!(asm.contains("sound_play(\"beep\")"), "{asm}");
    // A value Scratch defines stays a variant, and becomes the Scratch string.
    assert!(asm.contains("motion_goto(\"_mouse_\")"), "{asm}");
    assert!(asm.contains("sensing_touchingobject(\"_edge_\")"), "{asm}");
}

/// The literal is checked, so a typo in a name is still a compile error.
#[test]
fn a_declared_name_that_is_not_declared_is_an_error() {
    let project = Project::new("menu-typo").sprite(
        "Player",
        r#"sprite "Player" {
            costume "blank" = "assets/blank.svg";

            on flag_clicked {
                looks::switch_costume_to(Costume::from("blenk"));
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("no costume called `blenk`"), "{rendered}");
    assert!(rendered.contains("did you mean `blank`?"), "{rendered}");
}

/// A name the project declares is not a variant, which is what makes the two
/// spellings different rather than two ways to write one thing.
#[test]
fn a_declared_name_written_as_a_variant_says_how_to_write_it() {
    let project = Project::new("menu-variant").sprite(
        "Player",
        r#"sprite "Player" {
            costume "blank" = "assets/blank.svg";
            sound "beep" = "assets/beep.wav";

            on flag_clicked {
                sound::play(Sound::BEEP);
            }
        }"#,
    );
    let rendered = project.expect_error().render();
    assert!(rendered.contains("has no variant `BEEP`"), "{rendered}");
    assert!(rendered.contains("Sound::from(\"name\")"), "{rendered}");
}
/// A name Scratch resolves exactly can also be *computed*: the slot takes a
/// reporter, and only a literal is checked. This is what makes `lib/case`
/// possible — a costume name is matched with `===` too, so a sprite that wears
/// the library's costumes can ask for one the project computed.
#[test]
fn a_computed_name_fills_a_menu_that_accepts_a_reporter() {
    let project = Project::new("menu-reporter").sprite(
        "Player",
        r#"sprite "Player" {
            costume "blank" = "assets/blank.svg";
            let who: str = "Player";

            on flag_clicked {
                looks::switch_costume_to(Costume::from(who));
                motion::goto(Sprite::from(who));
                looks::say(sensing::of("costume name", Sprite::from(who)));
            }
        }"#,
    );
    let asm = project.expand();
    assert!(!asm.contains("looks_switchcostumeto(\"Player\")"), "{asm}");
    assert!(!asm.contains("motion_goto(\"Player\")"), "{asm}");
    assert!(
        asm.contains("looks_switchcostumeto(data_itemoflist("),
        "the computed name reaches the reporter menu: {asm}"
    );
    assert!(
        asm.contains("motion_goto(data_itemoflist("),
        "a typed Sprite value may be a reporter: {asm}"
    );
    assert!(
        asm.contains("sensing_of(\"costume name\", data_itemoflist("),
        "{asm}"
    );
}

/// A costume a *module* declares is worn by every target that uses it, which is
/// how `lib/case` brings its 53 and how `use case::engine;` is the whole install.
/// A target's own costumes are its own and are not shared the same way: a module
/// has no target to wear anything.
#[test]
fn a_module_costume_is_worn_by_the_target_that_uses_it() {
    let project = Project::new("module-costume")
        .module(
            "lib/case",
            r#"costume "cs_none" = "assets/blank.svg";
costume "cs_A" = "assets/blank.svg";"#,
        )
        .sprite(
            "A",
            r#"use lib::case;

            sprite "A" {
                costume "idle" = "assets/blank.svg";

                on flag_clicked {
                    looks::switch_costume_to(Costume::from("cs_A"));
                }
            }"#,
        );
    project.write();
    let mut options = project.options();
    options.debug = true;
    driver::build(&options).expect("the module's costume is the target's");
    let text =
        std::fs::read_to_string(project.dir.join("dist/project.json")).expect("--debug writes it");
    let built: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    let sprite = built["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .find(|target| target["name"] == "A")
        .expect("the sprite");
    let costumes: Vec<&str> = sprite["costumes"]
        .as_array()
        .expect("costumes")
        .iter()
        .filter_map(|costume| costume["name"].as_str())
        .collect();
    // Own first, then the module's: `lib/case` counts from `cs_none`, so the
    // order of what it brings is the code it answers with.
    assert_eq!(costumes, ["idle", "cs_none", "cs_A"], "{costumes:?}");
}

/// The `case` library is macros, and a macro has to expand wherever it is called:
/// a `let` is a `_vms` cell inside a `proc` and a `_stackN` cell inside a script,
/// and both are where an answer lands. This compiles the shipped module rather
/// than a copy of its shape.
#[test]
fn the_case_library_expands_inside_a_proc_and_a_script() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/case/engine.rav");
    let library = std::fs::read_to_string(&path).expect("lib/case/engine.rav");
    let project = Project::new("case-macros")
        .module("case/engine", &library)
        .sprite(
            "A",
            r#"use case::engine;

            sprite "A" {
                let n: num = 0;

                fn scan(t: str) -> num {
                    let code = 0;
                    let key = "";
                    let at = 0;
                    cs_code!("A", code);
                    cs_fold!(t, key);
                    cs_find!(t, "a", at);
                    return code + at + operators::length(key);
                }

                on flag_clicked {
                    let same = false;
                    cs_same!("a", "A", same);
                    cs_eq!("a", "A", same);
                    n = scan("Raven");
                }
            }"#,
        );
    let asm = project.expand();
    assert!(asm.contains("looks_switchcostumeto(\"cs_none\")"), "{asm}");
    assert!(asm.contains("looks_costumenumbername(\"number\")"), "{asm}");
    assert!(asm.contains("operator_join(\"cs_\", "), "{asm}");
}

/// A condition that needs statements of its own — a value-returning `proc` call
/// — has to run again for every test of the loop, not once before it.
#[test]
fn a_loop_condition_calling_an_fn_is_re_evaluated() {
    let project = Project::new("loop-condition").sprite(
        "A",
        r#"sprite "A" {
            let n: num = 0;

            fn ready() -> bool {
                return n > 3;
            }

            on flag_clicked {
                repeat_until ready() {
                    n += 1;
                }
            }
        }"#,
    );
    let asm = project.expand();
    assert_eq!(
        asm.matches("ready;").count(),
        2,
        "the call must appear before the loop and at the end of its body:\n{asm}"
    );
}

/// An error raised while compiling the generated raven-asm is reported against
/// the raven that generated it, not against the staging `.rasm` the user never
/// wrote — and it says where the generated line was.
#[test]
fn a_build_error_inside_generated_code_points_at_the_rav() {
    let project = Project::new("staged-error").sprite(
        "A",
        r#"sprite "A" {
            sound "beep" = "assets/missing.wav";
        }"#,
    );
    project.write();
    let error = match driver::build(&project.options()) {
        Ok(_) => panic!("a missing asset must fail the build"),
        Err(error) => error,
    };
    let rendered = error.render();
    assert!(rendered.contains("src/sprites/A.rav"), "{rendered}");
    assert!(rendered.contains("assets/missing.wav"), "{rendered}");
    assert!(rendered.contains("generated raven-asm:"), "{rendered}");
}

/// A `proc`'s frame is a cell of the arena, and the arena is declared with one
/// item for every cell the program can reach — a procedure's included, because
/// the size is not known until every body has been lowered.
#[test]
fn a_fn_frame_is_a_cell_the_arena_already_has() {
    let project = Project::new("reserve-order").sprite(
        "A",
        r#"sprite "A" {
            fn add(n: num) -> num { return n + 1; }
            on flag_clicked {
                let r = add(10);
                looks::say(r);
            }
        }"#,
    );
    let asm = project.expand();
    let script = asm
        .lines()
        .skip_while(|line| !line.contains("event_whenflagclicked"))
        .take(8)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        asm.contains("list _vms = [") && !asm.contains("list _vms = [];"),
        "the arena is sized before any script runs: {asm}"
    );
    assert!(
        !asm.contains("__vms_reserve"),
        "and needs no grow pass: {asm}"
    );
    assert!(
        script.contains("_vms"),
        "the call uses the one arena: {asm}"
    );
    assert!(!asm.contains("_console"), "no console list: {asm}");
    let _ = project.build();
}

/// A watch is project-wide even when it is declared on the stage: a sprite
/// writing that cell has to keep the mirror in step too.
/// `xs[i] = v` on a list that is shorter than `i` must not vanish: Scratch's
/// `replace item` does nothing at all when there is no such item, so the write
/// grows the run to reach it.
#[test]
fn a_write_past_the_end_of_a_list_grows_it() {
    let project = Project::new("grow").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [];
            on flag_clicked {
                xs[3] = 7;
                xs[1] += 5;
            }
        }"#,
    );
    let asm = project.expand();
    assert!(
        asm.contains("__vm_ensure(1, 3)"),
        "the run grows to the index: {asm}"
    );
    assert!(
        asm.contains(
            "data_replaceitemoflist(operator_add(data_itemoflist(1, \"_vms\"), 2), \"_vms\", 7)"
        ),
        "and the write lands: {asm}"
    );
    assert!(
        asm.contains(
            "data_replaceitemoflist(data_itemoflist(1, \"_vms\"), \"_vms\", operator_add("
        ),
        "`+=` at an index grows it too: {asm}"
    );
    let _ = project.build();
}

/// Nothing a program does not use is emitted: no arena without state, no stack
/// without block-scoped cells, no console without a log.
#[test]
fn unused_machinery_is_not_emitted() {
    let bare = Project::new("bare").sprite(
        "A",
        r#"sprite "A" { on flag_clicked { looks::say("hi"); } }"#,
    );
    let asm = bare.expand();
    for absent in ["_vms", "_heap", "_stack", "_console", "__vms_reserve"] {
        assert!(
            !asm.contains(absent),
            "{absent} is emitted but unused: {asm}"
        );
    }
    let _ = bare.build();

    // A script with one let gets only the VMS arena it needs.
    let scoped = Project::new("scoped").sprite(
        "A",
        r#"sprite "A" { on flag_clicked { let n = 1; looks::say(n); } }"#,
    );
    let asm = scoped.expand();
    assert!(asm.contains("global list _vms = [\"\"]"), "{asm}");
    assert!(
        asm.contains("looks_say(data_itemoflist(1, \"_vms\"))"),
        "{asm}"
    );
    assert!(!asm.contains("_stack"), "{asm}");
    assert!(!asm.contains("_console"), "{asm}");
}

/// Scratch has two kinds of custom block, and the mutation has to say which.
#[test]
fn a_proc_is_warp_or_not_by_its_declaration() {
    let project = Project::new("warp").sprite(
        "A",
        r#"sprite "A" {
            fn fast(n: num) warp {
                repeat n { motion::move_steps(1); }
            }
            fn slow(n: num) {
                repeat n { motion::move_steps(1); }
            }
            on flag_clicked { fast(3); slow(3); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc fast(n: num) warp"), "{asm}");
    assert!(
        asm.contains("proc slow(n: num) {"),
        "a plain `proc` stays un-warped: {asm}"
    );
    let built = project.build();
    let _ = built;
    let json = std::fs::read_to_string(project.dir.join("dist/test.sb3")).unwrap_or_default();
    let _ = json;
}

#[test]
fn an_fn_returns_a_nested_struct_and_tail_expressions_compile() {
    let project = Project::new("fn-struct").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            struct Segment { a: Point, b: Point }
            let origin: Point = Point { x: 0, y: 0 };

            fn point(x: num, y: num) -> Point warp {
                Point { x: x, y: y }
            }

            fn segment(dx: num) -> Segment warp {
                let p = point(1, 2);
                let b = Point { x: p.x + dx, y: p.y };
                Segment { a: p, b: b }
            }

            on flag_clicked {
                let s = segment(4);
                looks::say(s.b.x);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc point(x: num, y: num) warp"), "{asm}");
    assert!(asm.contains("proc segment(dx: num) warp"), "{asm}");
    assert!(asm.contains("segment(4);"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_block_local_struct_moves_into_its_new_owner() {
    let project = Project::new("struct-move").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            on flag_clicked {
                let a: Point = Point { x: 1, y: 2 };
                let b: Point = a;
                looks::say(b.x);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_say"), "{asm}");
    let _ = project.build();

    let moved = Project::new("struct-moved-away").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            on flag_clicked {
                let a: Point = Point { x: 1, y: 2 };
                let b: Point = a;
                looks::say(a.x);
            }
        }"#,
    );
    expect_error_contains(&moved, "`a` is used after it was moved");

    let twice = Project::new("struct-moved-twice").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            on flag_clicked {
                let a: Point = Point { x: 1, y: 2 };
                let b: Point = a;
                let c: Point = a;
                looks::say(b.x + c.x);
            }
        }"#,
    );
    expect_error_contains(&twice, "`a` is used after it was moved");
}

#[test]
fn ownership_is_per_block_and_shadowing_starts_fresh() {
    let project = Project::new("struct-ownership-scopes").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            let shared: Point = Point { x: 9, y: 8 };
            on flag_clicked {
                let a = Point { x: 1, y: 2 };
                let a = a;
                let b: Point = a;
                looks::say(b.x);
                let c: Point = shared;
                let d: Point = shared;
                looks::say(c.x + d.x);
                if b.x > 0 {
                    let e: Point = b.clone();
                    looks::say(e.x);
                }
                looks::say(b.x);
                let i = 0;
                while_loop!(i < 1) {
                    let f: Point = shared;
                    looks::say(f.x);
                    i = i + 1;
                }
                looks::say(shared.x);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("looks_say"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_struct_parameter_is_passed_by_value_and_moves_the_argument() {
    let project = Project::new("struct-param-value").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn get_x(p: Point) -> num { p.x }
            on flag_clicked {
                let a = Point { x: 4, y: 5 };
                looks::say(get_x(a));
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc get_x()"), "{asm}");
    assert!(asm.contains("get_x;"), "{asm}");
    let _ = project.build();

    let moved = Project::new("struct-param-moved").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn get_x(p: Point) -> num { p.x }
            on flag_clicked {
                let a = Point { x: 4, y: 5 };
                looks::say(get_x(a));
                looks::say(a.x);
            }
        }"#,
    );
    expect_error_contains(&moved, "`a` is used after it was moved");
}

#[test]
fn shared_and_mutable_struct_parameters_borrow_places() {
    let project = Project::new("struct-borrow").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn total(p: &Point) -> num { p.x + p.y }
            fn bump(p: &mut Point) { p.x = p.x + 1; }
            on flag_clicked {
                let a = Point { x: 1, y: 2 };
                bump(a);
                bump(a);
                looks::say(total(a));
                looks::say(total(a));
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc total()"), "{asm}");
    assert!(asm.contains("proc bump()"), "{asm}");
    let _ = project.build();

    let shared_write = Project::new("struct-shared-write").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn bad(p: &Point) { p.x = 3; }
            on flag_clicked {
                let a = Point { x: 1, y: 2 };
                bad(a);
            }
        }"#,
    );
    expect_error_contains(&shared_write, "behind a shared `&` reference");

    let shared_to_mutable = Project::new("struct-shared-to-mutable").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn bump(p: &mut Point) { p.x = p.x + 1; }
            fn relay(p: &Point) { bump(p); }
            on flag_clicked {
                let a = Point { x: 1, y: 2 };
                relay(a);
            }
        }"#,
    );
    expect_error_contains(
        &shared_to_mutable,
        "cannot borrow `p` as mutable because it is behind a shared `&` reference",
    );
}

#[test]
fn call_arguments_are_borrow_checked_across_the_whole_call() {
    let show = |name: &str, source: &str| {
        Project::new(name).sprite(
            "A",
            &format!(
                r#"sprite "A" {{
                    struct Point {{ x: num, y: num }}
                    struct Pair {{ left: Point, right: Point }}
                    fn read_twice(a: &Point, b: &Point) -> num {{ a.x + b.x }}
                    fn move_then_borrow(a: Point, b: &Point) -> num {{ a.x + b.x }}
                    fn borrow_then_move(a: &Point, b: Point) -> num {{ a.x + b.x }}
                    fn two_mutable(a: &mut Point, b: &mut Point) {{ a.x = b.x; }}
                    fn read_write(a: &Point, b: &mut Point) {{ b.x = a.x; }}
                    on flag_clicked {{
                        let p = Point {{ x: 1, y: 2 }};
                        let pair = Pair {{
                            left: Point {{ x: 0, y: 0 }},
                            right: Point {{ x: 0, y: 0 }},
                        }};
                        {source}
                    }}
                }}"#,
                source = source
            ),
        )
    };
    let shared_twice = show("borrow-shared-twice", "looks::say(read_twice(p, p));");
    assert!(
        shared_twice.expand().contains("read_twice"),
        "shared reads are allowed"
    );

    let mutable_twice = show("borrow-mut-twice", "two_mutable(p, p);");
    expect_error_contains(
        &mutable_twice,
        "cannot borrow `p` as mutable more than once at a time",
    );

    let shared_then_mutable = show("borrow-shared-mut", "read_write(p, p);");
    expect_error_contains(
        &shared_then_mutable,
        "cannot borrow `p` as mutable because it is also borrowed as immutable",
    );

    let moved_then_borrowed = show("borrow-move-first", "looks::say(move_then_borrow(p, p));");
    expect_error_contains(
        &moved_then_borrowed,
        "cannot borrow `p` because it was moved",
    );

    let borrowed_then_moved = show("borrow-move-second", "looks::say(borrow_then_move(p, p));");
    expect_error_contains(
        &borrowed_then_moved,
        "cannot move `p` because it is borrowed",
    );

    let same_field = show("borrow-field-root", "read_write(pair.left, pair.right);");
    expect_error_contains(
        &same_field,
        "as mutable because it is also borrowed as immutable",
    );
}

#[test]
fn clone_copies_a_struct_without_moving_it() {
    let project = Project::new("struct-clone").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn get_x(p: Point) -> num { p.x }
            on flag_clicked {
                let a = Point { x: 1, y: 2 };
                let b = a.clone();
                looks::say(b.x);
                looks::say(a.x);
                looks::say(get_x(a.clone()));
                looks::say(a.y);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc get_x()"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_function_parameter_can_be_a_typed_menu_value() {
    let project = Project::new("menu-param").sprite(
        "A",
        r#"sprite "A" {
            costume "idle" = "assets/blank.svg";
            fn show(c: Costume) { looks::switch_costume_to(c); }
            on flag_clicked {
                show(Costume::from("idle"));
                let c = Costume::from("idle");
                show(c);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc show(c: str)"), "{asm}");
    assert!(
        asm.contains("looks_switchcostumeto(argument_reporter_string_number(\"c\"))"),
        "{asm}"
    );
    let _ = project.build();

    let bad = Project::new("menu-param-raw").sprite(
        "A",
        r#"sprite "A" {
            costume "idle" = "assets/blank.svg";
            fn show(c: Costume) { looks::switch_costume_to(c); }
            on flag_clicked { show("idle"); }
        }"#,
    );
    expect_error_contains(&bad, "`c` must be `Costume`, found `str`");
}

#[test]
fn an_fn_that_returns_a_struct_is_a_place_in_a_let_and_an_error_as_a_value() {
    let project = Project::new("fn-struct-let").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn point() -> Point { Point { x: 1, y: 2 } }
            on flag_clicked {
                let p = point();
                looks::say(p.x);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("point;"), "{asm}");
    let _ = project.build();

    let bad = Project::new("fn-struct-value").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn point() -> Point { Point { x: 1, y: 2 } }
            on flag_clicked { looks::say(point()); }
        }"#,
    );
    expect_error_contains(&bad, "returns a `Point` place, not a value");
}

#[test]
fn an_fn_without_a_return_type_is_void_and_cannot_be_read() {
    let project = Project::new("fn-void").sprite(
        "A",
        r#"sprite "A" {
            fn ping() { looks::say("x"); }
            on flag_clicked { ping(); looks::say(ping()); }
        }"#,
    );
    expect_error_contains(&project, "is an `fn` that returns no value");
}

#[test]
fn an_fn_can_finish_with_a_return_statement_on_every_path() {
    let project = Project::new("fn-if-return").sprite(
        "A",
        r#"sprite "A" {
            fn sign(n: num) -> num warp {
                if n < 0 { return -1; }
                if n > 0 { return 1; }
                return 0;
            }
            on flag_clicked { looks::say(sign(-3)); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("proc sign(n: num) warp"), "{asm}");
    let _ = project.build();

    let missing = Project::new("fn-missing-return").sprite(
        "A",
        r#"sprite "A" {
            fn half(n: num) -> num {
                if n > 0 { return n / 2; }
            }
            on flag_clicked { looks::say(half(4)); }
        }"#,
    );
    expect_error_contains(
        &missing,
        "declares a return type, but its body can finish without returning a value",
    );
}

#[test]
fn an_fn_parameter_and_return_can_be_a_container() {
    let param = Project::new("fn-list-param").sprite(
        "A",
        r#"sprite "A" {
            let values: list<num> = [1, 2, 3];
            fn total(xs: &list<num>) -> num { xs.len() }
            on flag_clicked { looks::say(total(values)); }
        }"#,
    );
    let asm = param.expand();
    assert!(asm.contains("__vh_alloc"), "{asm}");
    assert!(asm.contains("proc total()"), "{asm}");
    let _ = param.build();

    let ret = Project::new("fn-list-ret").sprite(
        "A",
        r#"sprite "A" {
            fn make() -> list<num> { return [1, 2]; }
            on flag_clicked {
                let made: list<num> = make();
                looks::say(made[2]);
            }
        }"#,
    );
    let _ = ret.build();
}

#[test]
fn a_discarded_owned_result_is_released() {
    let project = Project::new("discard-owned-result").sprite(
        "A",
        r#"sprite "A" {
            fn make() -> list<num> { return [1, 2]; }
            on flag_clicked {
                make();
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_free("), "{asm}");
    let _ = project.build();
}

#[test]
fn a_temporary_container_cannot_receive_a_method_call() {
    let call = Project::new("temporary-container-call").sprite(
        "A",
        r#"sprite "A" {
            fn make() -> list<num> { return [1, 2]; }
            on flag_clicked { looks::say(make().len()); }
        }"#,
    );
    expect_error_contains(&call, "is a temporary list or map");

    let clone = Project::new("temporary-container-clone").sprite(
        "A",
        r#"sprite "A" {
            let xs: list<num> = [1, 2];
            on flag_clicked { looks::say(xs.clone().len()); }
        }"#,
    );
    expect_error_contains(&clone, "is a temporary list or map");
}

#[test]
fn a_container_type_cannot_hold_a_struct() {
    let list = Project::new("list-of-struct").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            on flag_clicked {
                let points: list<Point> = [];
            }
        }"#,
    );
    expect_error_contains(&list, "a `list` cannot hold structs");

    let map = Project::new("map-of-struct").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            on flag_clicked {
                let points: map<str, Point> = [];
            }
        }"#,
    );
    expect_error_contains(&map, "a `map` cannot hold structs");

    let field = Project::new("field-list-of-struct").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            struct Shape { points: list<Point> }
        }"#,
    );
    expect_error_contains(&field, "a `list` cannot hold structs");
}

/// One project has one green-flag event: the generated bootstrap. Every
/// user-written `on flag_clicked` is moved behind the bootstrap broadcast.
#[test]
fn top_level_lets_take_over_the_ordinary_green_flag() {
    let project = Project::new("boot-one")
        .stage(
            r#"stage {
                let counter: num = 5;
                on flag_clicked { looks::say(counter); }
            }"#,
        )
        .sprite(
            "A",
            r#"sprite "A" {
                pub let shared: num = 7;
                on flag_clicked { looks::say("sprite"); }
            }"#,
        );
    let asm = project.expand();
    assert_eq!(asm.matches("event_whenflagclicked").count(), 1, "{asm}");
    assert_eq!(
        asm.matches("event_broadcast(\"__raven_boot\")").count(),
        1,
        "{asm}"
    );
    assert_eq!(
        asm.matches("event_whenbroadcastreceived(\"__raven_boot\")")
            .count(),
        2,
        "{asm}"
    );
}

#[test]
fn a_project_without_top_level_lets_keeps_its_flag_hats() {
    let project = Project::new("boot-none")
        .stage(
            r#"stage {
                on flag_clicked { looks::say("stage"); }
            }"#,
        )
        .sprite(
            "A",
            r#"sprite "A" {
                on flag_clicked { looks::say("sprite"); }
            }"#,
        );
    let asm = project.expand();
    assert_eq!(asm.matches("event_whenflagclicked").count(), 2, "{asm}");
    assert!(!asm.contains("__raven_boot"), "{asm}");
}

#[test]
fn the_bootstrap_broadcast_gets_a_name_the_program_does_not_use() {
    let project = Project::new("boot-collision").stage(
        r#"stage {
            broadcast "__raven_boot";
            let counter: num = 1;
            on flag_clicked { looks::say(counter); }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("event_broadcast(\"__raven_boot_\")"), "{asm}");
    assert!(
        asm.contains("event_whenbroadcastreceived(\"__raven_boot_\")"),
        "{asm}"
    );
}

#[test]
fn the_bootstrap_resets_written_lists_but_not_read_only_tables() {
    let project = Project::new("boot-lists").stage(
        r#"stage {
            let xs: list<num> = [1, 2];
            let table: list<num> = [1, 2, 3, 4, 5];
            on flag_clicked {
                xs.push(3);
                looks::say(table[2]);
            }
        }"#,
    );
    let asm = project.expand();
    let start = asm
        .find("event_whenflagclicked")
        .expect("a bootstrap script");
    let rest = &asm[start..];
    let open = rest.find('{').expect("bootstrap body");
    let mut depth = 0usize;
    let mut end = open;
    for (offset, ch) in rest[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + offset + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let bootstrap = &rest[..end];
    // `xs`: three handle cells plus its two written initial items. `table`:
    // three handle cells, none of its five items because nothing writes it.
    assert_eq!(
        bootstrap.matches("data_replaceitemoflist").count(),
        8,
        "{bootstrap}"
    );
}

#[test]
fn a_top_level_let_starts_from_a_literal_and_pub_stays_at_the_top() {
    let computed = Project::new("top-let-computed").stage(
        r#"stage {
            let counter: num = 1 + 2;
            on flag_clicked { looks::say(counter); }
        }"#,
    );
    expect_error_contains(&computed, "a top-level `let` starts from a literal");

    let block_pub = Project::new("block-pub").stage(
        r#"stage {
            on flag_clicked {
                pub let hidden: num = 1;
                looks::say(hidden);
            }
        }"#,
    );
    expect_error_contains(&block_pub, "only allowed on a top-level item");

    let fn_pub = Project::new("fn-pub").sprite(
        "A",
        r#"sprite "A" {
            fn hidden() {
                pub let value: num = 1;
                looks::say(value);
            }
            on flag_clicked { hidden(); }
        }"#,
    );
    expect_error_contains(&fn_pub, "only allowed on a top-level item");
}

#[test]
fn nested_lists_are_allocated_cloned_and_indexed_through_handles() {
    let project = Project::new("nested-lists").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let grid: list<list<num>> = [[1, 2], [3, 4]];
                let copy: list<list<num>> = grid.clone();
                grid[2].push(5);
                looks::say(f"{grid[2][3]}{copy[2].len()}");
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("data_addtolist"), "{asm}");
    let _ = project.build();
}

#[test]
fn nested_maps_and_container_fields_are_handles() {
    let project = Project::new("nested-maps").sprite(
        "A",
        r#"sprite "A" {
            struct Bag { items: list<num>, counts: map<str, list<num>> }
            fn add_all(xs: &mut list<num>) -> num {
                xs.push(7);
                return xs.len();
            }
            on flag_clicked {
                let bag: Bag = Bag { items: [1, 2], counts: map { "a": [3] } };
                let n = add_all(bag.items);
                bag.counts.get("a").push(n);
                looks::say(f"{bag.items[3]}{bag.counts.get("a")[2]}");
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_push"), "{asm}");
    let _ = project.build();
}

#[test]
fn top_level_nested_literals_are_built_at_startup() {
    let project = Project::new("top-nested").sprite(
        "A",
        r#"sprite "A" {
            let grid: list<list<num>> = [[1, 2], [3, 4]];
            let table: map<str, list<num>> = map { "a": [5, 6] };
            on flag_clicked {
                grid[2].push(5);
                table.get("a").push(7);
                looks::say(f"{grid[2][3]}{table.get("a")[3]}");
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_push"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_shared_container_reference_cannot_change_nested_children() {
    let project = Project::new("shared-nested").sprite(
        "A",
        r#"sprite "A" {
            fn touch(xs: &list<list<num>>) {
                xs[1].push(9);
            }
            on flag_clicked {
                let grid: list<list<num>> = [[1, 2]];
                touch(grid);
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "`xs` is behind a shared `&` reference, so it cannot be changed",
    );
}

#[test]
fn a_loop_cannot_change_a_nested_child_of_the_list_it_walks() {
    let project = Project::new("loop-nested").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let grid: list<list<num>> = [[1, 2], [3, 4]];
                for row in grid {
                    grid[1].push(5);
                }
            }
        }"#,
    );
    expect_error_contains(&project, "while this `for` loop is walking it");
}

#[test]
fn a_shared_container_reference_cannot_change_a_method_result() {
    let project = Project::new("shared-nested-method").sprite(
        "A",
        r#"sprite "A" {
            fn touch(bag: &map<str, list<num>>) {
                bag.get("a").push(9);
            }
            on flag_clicked {
                let bag: map<str, list<num>> = map { "a": [1] };
                touch(bag);
            }
        }"#,
    );
    expect_error_contains(
        &project,
        "`bag` is behind a shared `&` reference, so it cannot be changed",
    );
}

#[test]
fn a_loop_cannot_change_a_child_reached_through_a_method() {
    let project = Project::new("loop-nested-method").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let table: map<str, list<num>> = map { "a": [1] };
                for key, value in table {
                    table.get("a").push(5);
                }
            }
        }"#,
    );
    expect_error_contains(&project, "while this `for` loop is walking it");
}

#[test]
fn a_top_level_nested_map_can_start_empty() {
    let project = Project::new("top-nested-empty-map").sprite(
        "A",
        r#"sprite "A" {
            let table: map<str, list<num>> = [];
            on flag_clicked {
                table.set("a", [1]);
                table.get("a").push(2);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_push"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_top_level_struct_field_can_hold_a_container() {
    let project = Project::new("top-struct-container").sprite(
        "A",
        r#"sprite "A" {
            struct Bag { items: list<num>, counts: map<str, list<num>> }
            let bag: Bag = Bag { items: [1, 2], counts: map { "a": [3] } };
            on flag_clicked {
                bag.items.push(4);
                bag.counts.get("a").push(5);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_push"), "{asm}");
    let _ = project.build();
}

#[test]
fn a_block_local_container_moves_and_clones() {
    let moved = Project::new("container-move").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let first: list<num> = [1, 2];
                let second: list<num> = first;
                looks::say(first.len());
                looks::say(second.len());
            }
        }"#,
    );
    expect_error_contains(&moved, "used after it was moved");

    let cloned = Project::new("container-clone").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let first: list<num> = [1, 2];
                let second: list<num> = first.clone();
                second.push(3);
                looks::say(first.len());
            }
        }"#,
    );
    let _ = cloned.build();
}

#[test]
fn container_parameters_borrow_and_mutate_places() {
    let project = Project::new("container-borrows").sprite(
        "A",
        r#"sprite "A" {
            fn add_one(xs: &mut list<num>) { xs.push(1); }
            fn read_it(xs: &list<num>) -> num { xs.len() }
            on flag_clicked {
                let values: list<num> = [1, 2];
                add_one(values);
                looks::say(read_it(values));
            }
        }"#,
    );
    let _ = project.build();

    let conflict = Project::new("container-borrow-conflict").sprite(
        "A",
        r#"sprite "A" {
            fn read_two(a: &list<num>, b: &mut list<num>) -> num { a.len() + b.len() }
            on flag_clicked {
                let values: list<num> = [1, 2];
                looks::say(read_two(values, values));
            }
        }"#,
    );
    expect_error_contains(&conflict, "also borrowed as immutable");

    let shared_write = Project::new("container-shared-write").sprite(
        "A",
        r#"sprite "A" {
            fn touch(xs: &list<num>) { xs.push(1); }
            on flag_clicked {
                let values: list<num> = [1, 2];
                touch(values);
            }
        }"#,
    );
    expect_error_contains(
        &shared_write,
        "`xs` is behind a shared `&` reference, so it cannot be changed",
    );
}

#[test]
fn nested_literals_use_expected_types_and_structs_clone_containers() {
    let project = Project::new("nested-literal-clone").sprite(
        "A",
        r#"sprite "A" {
            struct Bag { items: list<num>, counts: map<str, list<num>> }
            fn make_bag(n: num) -> Bag {
                let bag: Bag = Bag { items: [n], counts: map { "a": [n, n + 1] } };
                return bag;
            }
            on flag_clicked {
                let bag: Bag = make_bag(1);
                let copy: Bag = bag.clone();
                copy.items.push(5);
                let grid: list<list<num>> = [[1], [2, 3]];
                grid[1].push(4);
                looks::say(f"{bag.items.len()}{bag.counts.get("a")[2]}{copy.items.len()}");
            }
        }"#,
    );
    let _ = project.build();
}

#[test]
fn a_move_in_a_branch_that_finishes_does_not_poison_the_other_branch() {
    let rejected = Project::new("conditional-move").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn maybe(flag: bool) -> num {
                let p = Point { x: 1, y: 2 };
                if flag {
                    let q: Point = p;
                    looks::say(q.x);
                }
                return p.x;
            }
            on flag_clicked { looks::say(maybe(true)); }
        }"#,
    );
    expect_error_contains(&rejected, "used after it was moved");

    let accepted = Project::new("returning-branch-move").sprite(
        "A",
        r#"sprite "A" {
            struct Point { x: num, y: num }
            fn pick(flag: bool) -> num {
                let p = Point { x: 1, y: 2 };
                if flag {
                    let q: Point = p;
                    return q.x;
                }
                return p.x;
            }
            fn both(flag: bool) -> num {
                let p = Point { x: 1, y: 2 };
                if flag {
                    let q: Point = p;
                    return q.x;
                } else {
                    let q: Point = p;
                    return q.y;
                }
            }
            on flag_clicked { looks::say(pick(true) + both(false)); }
        }"#,
    );
    let _ = accepted.build();
}

#[test]
fn a_container_reassignment_releases_the_old_handle() {
    let project = Project::new("container-reassign-drop").sprite(
        "A",
        r#"sprite "A" {
            on flag_clicked {
                let xs: list<num> = [1, 2];
                xs = [3];
                looks::say(xs[1]);
            }
        }"#,
    );
    let asm = project.expand();
    assert!(asm.contains("__vh_free("), "{asm}");
    let _ = project.build();
}
