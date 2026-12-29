//! Checkers from the bundled templates, run for real where Cargo has them.

use skedit_core::check::{self, Trouble};
use skedit_core::engine::Engine;
use skedit_core::findings::{self, Severity};
use skedit_core::ops;
use skedit_core::template::{Scope, Template, Templates};
use skedit_core::workspace::Workspace;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

struct World {
    root: PathBuf,
    ws: Workspace,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn world(more: &str) -> World {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("skedit-check-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut t = Templates::default();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
    t.load_dir(format!("{dir}/proj_templates").as_ref());
    t.load_dir(format!("{dir}/lang_templates").as_ref());
    if !more.is_empty() {
        t.all.push(Template::parse(&format!("template(name = \"more\")\n{more}")).unwrap());
    }
    let first = Some(("app", "rust:binary"));
    let (ws, _) = ops::new_workspace(&root, Engine::Cargo, Arc::new(t), first).unwrap();
    World { root: ws.root.clone(), ws }
}

static NEVER: AtomicBool = AtomicBool::new(false);

#[test]
fn clippy_through_cargo() {
    let mut w = world("");
    let main = w.root.join("app/src/main.rs");
    let text =
        "fn one() -> i32 {\n    return 1;\n}\n\nfn main() {\n    println!(\"{}\", one());\n}\n";
    fs::write(&main, text).unwrap();
    w.ws.reload();
    let checks = check::for_file(&w.ws, &main);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].name(), "clippy //app");
    assert_eq!(checks[0].checker.scope(), Scope::Project);
    assert_eq!(check::for_project(&w.ws, None), checks);
    let found = checks[0].run(&NEVER).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let f = &found[0];
    assert_eq!((f.path.clone(), f.line, f.rule()), (main.clone(), 1, "needless_return"));
    assert!(f.link.contains("needless_return"), "{}", f.link);
    let (new, _) = findings::apply(text, findings::sure(&found));
    assert_eq!(new, text.replace("return 1;", "1"));

    // It can be told to leave it be, on the function.
    let e = check::ignore(&w.ws, text, f, Some(0)).unwrap();
    assert_eq!((e.at.start, e.text.as_str()), (0, "#[allow(clippy::needless_return)]\n"));
    fs::write(&main, format!("{}{text}", e.text)).unwrap();
    assert_eq!(checks[0].run(&NEVER), Ok(vec![]));

    // Code that does not compile is not a failure of clippy.
    fs::write(&main, "fn main() { nope(); }\n").unwrap();
    let found = checks[0].run(&NEVER).unwrap();
    assert_eq!((found[0].severity, found[0].code.as_str()), (Severity::Error, "E0425"));
    assert_eq!(check::ignore(&w.ws, "", &found[0], None), None);

    // This is.
    fs::write(w.root.join("app/Cargo.toml"), "[package]\nname = 1\n").unwrap();
    let Err(Trouble::Failed(why)) = checks[0].run(&NEVER) else { panic!() };
    assert!(why.contains("Cargo.toml"), "{why}");
}

#[cfg(unix)]
#[test]
fn checkers_that_print_lines() {
    let checker = "checker(name = \"words\", language = \"Markdown\", format = \"lines\", \
                   command = [\"sh\", \"-c\", \"grep -no teh $0 | sed \\\"s|^\\\\([0-9]*\\\\):|$0:\\\\1: typo |\\\"; exit 1\", \"{{file}}\"], \
                   match = \"<file>:<line>: <message>\", ignore = {\"text\": \"<!-- fine -->\", \"place\": \"end\"})\n\
                   checker(name = \"gone\", language = \"Markdown\", format = \"sarif\", \
                   command = [\"skedit-no-such-thing\", \"{{file}}\"], install = \"magic\")";
    let w = world(checker);
    let file = w.root.join("notes.md");
    fs::write(&file, "one\nit was teh one\r\n").unwrap();
    let checks = check::for_file(&w.ws, &file);
    assert_eq!(
        checks.iter().map(|c| c.name()).collect::<Vec<_>>(),
        ["words notes.md", "gone notes.md"]
    );
    let found = checks[0].run(&NEVER).unwrap();
    assert_eq!((found[0].line, found[0].message.as_str()), (1, "typo teh"));
    let missing = Trouble::Missing("skedit-no-such-thing".into(), "magic".into());
    assert_eq!(checks[1].run(&NEVER), Err(missing));
    assert_eq!(checks[0].run(&AtomicBool::new(true)), Err(Trouble::Stopped));

    let mut f = found[0].clone();
    f.code = "x".into();
    let text = fs::read_to_string(&file).unwrap();
    let e = check::ignore(&w.ws, &text, &f, None).unwrap();
    assert_eq!(&text[e.at.start as usize..], "\r\n");
}

#[test]
fn mistakes_in_a_checker() {
    let why = |rest: &str| {
        let t = format!("template(name = \"x\")\nchecker(name = \"c\", language = \"L\", {rest})");
        Template::parse(&t).err().unwrap_or_default()
    };
    assert!(why("format = \"lines\", command = [\"x\"]").contains("need `match`"));
    assert!(why("format = \"odd\", command = [\"x\"]").contains("`format` is"));
    assert!(why("format = \"rustc\"").contains("either `build` or `command`"));
    assert!(why("format = \"rustc\", build = \"{{target}}[x]\"").contains("buck2"));
    assert!(
        why("format = \"rustc\", command = [\"x\"], ignore = {\"place\": \"up\"}")
            .contains("`place`")
    );
    assert_eq!(why("format = \"rustc\", command = [\"x\"]"), "");
}
