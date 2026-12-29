//! Plain Cargo projects: reading them, changing them, and building them.

use skedit_core::build::{Job, Output, Verb, command, failed_target};
use skedit_core::engine::Engine;
use skedit_core::ops::{self, Plan};
use skedit_core::template::{Kind, Templates};
use skedit_core::workspace::{Label, Workspace};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

struct World {
    root: PathBuf,
    ws: Workspace,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn templates() -> Arc<Templates> {
    let mut t = Templates::default();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
    t.load_dir(format!("{dir}/proj_templates").as_ref());
    t.load_dir(format!("{dir}/lang_templates").as_ref());
    Arc::new(t)
}

fn folder() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("skedit-cargo-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

fn world(files: &[(&str, &str)]) -> World {
    let root = folder();
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let ws = Workspace::open(&root, templates());
    World { root: ws.root.clone(), ws }
}

fn label(s: &str) -> Label {
    Label::parse(s, &Label { cell: "".into(), package: "".into(), name: "".into() })
}

impl World {
    fn run(&mut self, f: impl FnOnce(&Workspace) -> Result<Plan, String>) -> Plan {
        let plan = f(&self.ws).unwrap();
        plan.apply().unwrap();
        self.ws.reload();
        plan
    }
    fn read(&self, p: &str) -> String {
        fs::read_to_string(self.root.join(p)).unwrap()
    }
    fn targets(&self) -> Vec<String> {
        self.ws.targets().map(|(_, t)| format!("{} {}", t.label, t.call)).collect()
    }
    fn sources(&self, target: &str) -> Vec<&str> {
        let (_, t) = self.ws.target(&label(target)).unwrap();
        t.sources.iter().map(|s| s.path.as_str()).collect()
    }
    fn deps(&self, target: &str) -> Vec<String> {
        let (_, t) = self.ws.target(&label(target)).unwrap();
        t.deps.iter().map(|d| d.label.to_string()).collect()
    }
    /// Cargo itself has the last word on whether a manifest is right.
    fn cargo(&self, args: &[&str]) {
        let out = Command::new("cargo").args(args).current_dir(&self.root).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    fn program(&self, target: &str) -> Vec<String> {
        let job = Job::program(&self.ws, label(target), || ()).unwrap();
        let mut said = Vec::new();
        loop {
            match job.output.recv().unwrap() {
                Output::Program(p) => return p,
                Output::Line(l) => said.push(l),
                Output::End => panic!("{}", said.join("\n")),
            }
        }
    }
}

const TOP: &str = "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"libs/*\"]\nexclude = [\"libs/old\"]\n\n\
                   [workspace.package]\nedition = \"2021\"\n\n\
                   [workspace.dependencies]\nutil = { path = \"libs/util\" }\n";

fn several() -> World {
    world(&[
        ("Cargo.toml", TOP),
        (
            "Cargo.lock",
            "[[package]]\nname = \"serde\"\nversion = \"1.0.7\"\n\n[[package]]\nname = \"serde\"\nversion = \"2.0.0\"\n",
        ),
        (
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition.workspace = true\n\n\
             [dependencies]\nutil.workspace = true\nserde = \"1\"\n\n\
             [dev-dependencies]\nhelp = { path = \"../libs/help\" }\n\n\
             [[bin]]\nname = \"extra\"\npath = \"tools/extra.rs\"\n",
        ),
        ("app/src/main.rs", "mod own;\nfn main() {}\n"),
        ("app/src/own.rs", ""),
        ("app/src/lib.rs", "pub mod net;\n"),
        ("app/src/net/mod.rs", "mod tcp;\n"),
        ("app/src/net/tcp.rs", ""),
        ("app/src/nobody.rs", ""),
        ("app/src/bin/more.rs", "fn main() {}\n"),
        ("app/tools/extra.rs", "fn main() {}\n"),
        ("app/tests/app.rs", "mod common;\n"),
        ("app/tests/common/mod.rs", ""),
        ("app/examples/show/main.rs", "fn main() {}\n"),
        ("app/build.rs", "fn main() {}\n"),
        ("libs/util/Cargo.toml", "[package]\nname = \"util\"\nversion = \"0.1.0\"\n"),
        ("libs/util/src/lib.rs", "pub fn two() -> i32 { 2 }\n"),
        ("libs/help/Cargo.toml", "[package]\nname = \"help\"\nversion = \"0.1.0\"\n"),
        ("libs/help/src/lib.rs", ""),
        ("libs/old/Cargo.toml", "[package]\nname = \"old\"\nversion = \"0.1.0\"\n"),
        ("libs/old/src/lib.rs", ""),
        ("libs/util/fixtures/x/Cargo.toml", "[package]\nname = \"x\"\n"),
    ])
}

#[test]
fn a_workspace_is_read_like_cargo_does() {
    let w = several();
    assert_eq!(w.ws.engine, Engine::Cargo);
    assert!(w.ws.buildable);
    assert_eq!(
        w.targets(),
        [
            "//app:app cargo_binary",
            "//app:extra cargo_binary",
            "//app:more cargo_binary",
            "//app:lib cargo_library",
            "//app:show cargo_example",
            "//app:test-app cargo_test",
            "crates.io//:serde crate",
            "//libs/help:help cargo_library",
            "//libs/util:util cargo_library",
        ]
    );
    assert_eq!(w.sources("//app:app"), ["src/main.rs", "src/own.rs"]);
    assert_eq!(
        w.sources("//app:lib"),
        ["src/lib.rs", "src/net/mod.rs", "src/net/tcp.rs", "build.rs"]
    );
    assert_eq!(w.sources("//app:test-app"), ["tests/app.rs", "tests/common/mod.rs"]);
    assert_eq!(w.deps("//app:lib"), ["//libs/util:util", "crates.io//:serde"]);
    assert_eq!(w.deps("//app:app"), ["//app:lib", "//libs/util:util", "crates.io//:serde"]);
    assert!(w.deps("//app:show").contains(&"//libs/help:help".to_string()));
    let serde = w.ws.known.iter().find(|(l, _)| l.name == "serde").unwrap();
    assert_eq!(serde.1.version, "1.0.7");
    let (_, t) = w.ws.target(&label("//app:app")).unwrap();
    assert_eq!((t.kind, t.attrs["edition"][0].as_str()), (Kind::Binary, "2021"));
    assert_eq!(w.ws.language(&w.root.join("app/src/own.rs")).unwrap().name, "Rust");
    // Cargo agrees about who is in it.
    let ours = w.ws.projects.iter().filter(|p| p.packages.is_none()).count();
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .current_dir(&w.root)
        .output()
        .unwrap();
    let all = skedit_core::json::Json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(all.get("packages").arr().len(), ours);
}

#[test]
fn one_package_is_a_workspace_too() {
    let w = world(&[
        ("Cargo.toml", "[package]\nname = \"solo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/main.rs", "fn main() {}\n"),
    ]);
    assert_eq!(w.targets(), ["//:solo cargo_binary"]);
    let inside = Workspace::open(&w.root.join("src"), templates());
    assert_eq!(inside.root, w.root);
}

#[test]
fn an_empty_buck2_workspace_leaves_it_to_cargo() {
    let mut w = world(&[
        (
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\n\n[workspace]\nmembers = [\"\"]\n",
        ),
        ("src/main.rs", "fn main() {}\n"),
        (".buckconfig", "[cells]\n  root = .\n"),
        ("toolchains/BUCK", "load(\"x.bzl\", \"all\")\nall()\n"),
    ]);
    assert_eq!(w.ws.engine, Engine::Cargo);
    assert_eq!(w.targets(), ["//:solo cargo_binary"]);
    fs::write(w.root.join("BUCK"), "rust_binary(name = \"solo\", srcs = [\"src/main.rs\"])\n")
        .unwrap();
    w.ws = Workspace::open(&w.root, templates());
    // On a computer without buck2, Cargo still is the one that works.
    let want = if Engine::Buck2.is_installed() { Engine::Buck2 } else { Engine::Cargo };
    assert_eq!(w.ws.engine, want);
}

#[test]
fn a_mistake_is_shown_and_not_fatal() {
    let w = world(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
        ("a/Cargo.toml", "[package]\nname = \"a\"\nversion\n"),
        ("b/Cargo.toml", "[package]\nname = \"b\"\n"),
        ("b/src/lib.rs", ""),
    ]);
    let a = w.ws.projects.iter().find(|p| p.dir == "a").unwrap();
    assert!(a.error.as_ref().unwrap().starts_with("3:"), "{:?}", a.error);
    assert_eq!(w.targets(), ["//b:b cargo_library"]);
}

#[test]
fn files_come_and_go() {
    let mut w = several();
    let at = |w: &World, p: &str| w.root.join(p);
    let (new, lib) = (at(&w, "app/src/more_net.rs"), label("//app:lib"));
    w.run(|ws| ops::add_file(ws, &lib, &new, None));
    assert_eq!(w.read("app/src/lib.rs"), "pub mod net;\nmod more_net;\n");
    assert!(w.sources("//app:lib").contains(&"src/more_net.rs"));
    // Without a target, the library gets it and not the program.
    let best = ops::best_target(&w.ws, &at(&w, "app/src/x.rs")).unwrap();
    assert_eq!(best.label, lib);

    let (from, to) = (at(&w, "app/src/more_net.rs"), at(&w, "app/src/less.rs"));
    w.run(|ws| ops::rename(ws, &from, &to));
    assert_eq!(w.read("app/src/lib.rs"), "pub mod net;\nmod less;\n");
    w.run(|ws| ops::remove(ws, &to, None, false));
    assert_eq!(w.read("app/src/lib.rs"), "pub mod net;\n");
    assert!(to.exists());

    let test = at(&w, "app/tests/second.rs");
    let plan = w.run(|ws| ops::add_file(ws, &label("//app:test-app"), &test, None));
    assert!(plan.notes.iter().any(|n| n.contains("a target of its own")), "{:?}", plan.notes);
    assert!(w.targets().contains(&"//app:second cargo_test".to_string()));
    let e = ops::remove(&w.ws, &test, None, false).unwrap_err();
    assert!(e.contains("because of where it is"), "{e}");
    w.run(|ws| ops::remove(ws, &test, None, true));
    assert!(!test.exists());

    // The manifest names this one.
    let (from, to) = (at(&w, "app/tools/extra.rs"), at(&w, "app/tools/other.rs"));
    w.run(|ws| ops::rename(ws, &from, &to));
    assert!(w.read("app/Cargo.toml").contains("path = \"tools/other.rs\""));
    assert_eq!(w.sources("//app:extra"), ["tools/other.rs"]);
}

#[test]
fn packages_depend_and_move() {
    let mut w = several();
    let (util, help) = (label("//libs/util:util"), label("//libs/help:help"));
    w.run(|ws| ops::add_dep(ws, &help, &util));
    let toml = "[package]\nname = \"help\"\nversion = \"0.1.0\"\n\n[dependencies]\nutil.workspace = true\n";
    assert_eq!(w.read("libs/help/Cargo.toml"), toml);
    let e = ops::add_dep(&w.ws, &util, &help).unwrap_err();
    assert!(e.contains("in a circle"), "{e}");
    w.run(|ws| ops::remove_dep(ws, &help, &util));
    assert_eq!(w.deps("//libs/help:help"), [""; 0]);
    w.run(|ws| ops::add_dep(ws, &label("//app:lib"), &help));
    assert!(
        w.read("app/Cargo.toml").contains("serde = \"1\"\nhelp = { path = \"../libs/help\" }\n")
    );

    let (from, to) = (w.root.join("libs"), w.root.join("deep/libs"));
    w.run(|ws| ops::rename(ws, &from, &to));
    assert!(w.read("Cargo.toml").contains("util = { path = \"deep/libs/util\" }"));
    assert!(w.read("app/Cargo.toml").contains("path = \"../deep/libs/help\""));
    assert_eq!(w.ws.projects.iter().filter(|p| p.packages.is_none()).count(), 3);
    assert_eq!(w.deps("//app:lib").len(), 3);

    let e = ops::remove_target(&w.ws, &label("//deep/libs/help:help"), false, true).unwrap_err();
    assert!(e.contains("still used by"), "{e}");
    w.run(|ws| ops::remove_target(ws, &label("//deep/libs/help:help"), true, true));
    assert!(!w.root.join("deep/libs/help").exists());
    assert!(!w.read("app/Cargo.toml").contains("help"));
}

/// With a stand-in for `cargo add`, because the real one asks the internet.
#[cfg(unix)]
#[test]
fn crates_go_on_the_list_of_a_project() {
    use skedit_core::packages::{self, Change};
    use std::sync::atomic::AtomicBool;

    let mut w = several();
    let ws = &w.ws;
    let mut from = ws.registry(ws.target(&label("//app:lib")).unwrap().1).unwrap().clone();
    let tool = "[ \"$1\" = bad ] && { echo 'error: no such thing' >&2; exit 1; }; \
                echo \"[dependencies]\" >> Cargo.toml; echo \"$1 = \\\"3\\\" # $2 $3\" >> Cargo.toml";
    from.add = ["sh", "-c", tool, "sh", "{{package}}", "--{{sort}}", "--features={{features}}"]
        .map(String::from)
        .to_vec();
    let change = |w: &mut World, what: Change| {
        packages::change(&mut w.ws, &from, &what, &AtomicBool::new(false), &mut |_| {})
    };
    let add = |name: &str, to: Option<&str>, without: &[&str]| Change::Add {
        name: name.into(),
        version: String::new(),
        features: if without.is_empty() { "x".into() } else { String::new() },
        without: without.iter().map(|s| s.to_string()).collect(),
        defaults: None,
        to: to.map(label),
    };
    let said = change(&mut w, add("one", Some("//libs/util:util"), &[])).unwrap();
    assert_eq!(said, "//libs/util:util now depends on one 3");
    assert!(w.read("libs/util/Cargo.toml").ends_with("one = \"3\" # --features=x \n"));
    change(&mut w, add("two", Some("//app:test-app"), &[])).unwrap();
    assert!(w.read("app/Cargo.toml").ends_with("two = \"3\" # --dev --features=x\n"));

    // Everyone who has it is asked to let go of a feature.
    let toml = "[package]\nname = \"help\"\nversion = \"0.1.0\"\n[dependencies]\n\
                one = { version = \"3\", features = [\"a\", \"b\"] }\n";
    fs::write(w.root.join("libs/help/Cargo.toml"), toml).unwrap();
    w.ws.reload();
    let one = label("crates.io//:one");
    assert_eq!(w.ws.known[&one].asked, ["a", "b", "default"]);
    change(&mut w, add("one", None, &["a"])).unwrap();
    assert!(w.read("libs/help/Cargo.toml").contains("features = [\"b\"]"));

    let before = w.read("libs/help/Cargo.toml");
    let e = change(&mut w, add("bad", Some("//libs/help:help"), &[])).unwrap_err();
    assert!(e.contains("no such thing"), "{e}");
    assert_eq!(w.read("libs/help/Cargo.toml"), before);

    change(&mut w, Change::Remove { name: "one".into() }).unwrap();
    assert!(w.ws.target(&one).is_none());
    assert!(!w.read("libs/util/Cargo.toml").contains("one"));
}

#[test]
fn a_new_workspace_builds_and_runs() {
    let root = folder();
    let first = Some(("apps/hello", "rust:binary"));
    let (ws, _) = ops::new_workspace(&root, Engine::Cargo, templates(), first).unwrap();
    let mut w = World { root: ws.root.clone(), ws };
    w.run(|ws| ops::new_project(ws, "libs/greet", "rust:library", None, &[]));
    let greet = label("//libs/greet:greet");
    let to = std::slice::from_ref(&greet);
    w.run(|ws| ops::new_project(ws, "apps/bye", "rust:binary", None, to));
    // More targets for a package that is there already.
    w.run(|ws| ops::new_project(ws, "apps/bye", "rust:test", None, &[]));
    w.run(|ws| ops::new_project(ws, "apps/bye", "rust:binary", Some("again"), &[]));
    let e = ops::new_project(&w.ws, "apps/x", "rust:test", None, &[]).unwrap_err();
    assert!(e.contains("there already"), "{e}");
    assert_eq!(
        w.targets(),
        [
            "//apps/bye:bye cargo_binary",
            "//apps/bye:again cargo_binary",
            "//apps/bye:bye_test cargo_test",
            "//apps/hello:hello cargo_binary",
            "//libs/greet:greet cargo_library",
        ]
    );
    w.cargo(&["check", "--offline", "--quiet", "--workspace", "--all-targets"]);

    let program = w.program("//apps/hello:hello");
    let out = Command::new(&program[0]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "Hello from hello\n");
    let test = w.program("//apps/bye:bye_test");
    // Cargo builds the programs next to it as well, and it has to be the right one.
    let said = Command::new(&test[0]).output().unwrap().stdout;
    assert!(String::from_utf8_lossy(&said).contains("test it_works ... ok"));
    let bye = Command::new(&w.program("//apps/bye:bye")[0]).output().unwrap().stdout;
    assert_eq!(String::from_utf8_lossy(&bye), "Hello from bye\n");
    let ok = command(&w.ws, Verb::Test, &[label("//apps/bye:bye_test")], &[]).output().unwrap();
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
}

#[test]
fn failures_have_a_target() {
    let w = several();
    let of = |line: &str| failed_target(Some(&w.ws), line).map(|l| l.to_string());
    let s = |t: &str| Some(t.to_string());
    let said = "error: could not compile `app` (lib) due to 1 previous error";
    assert_eq!(of(said), s("//app:lib"));
    let said = "error: could not compile `app` (bin \"more\" test) due to 2 previous errors";
    assert_eq!(of(said), s("//app:more"));
    let said = "error: test failed, to rerun pass `-p app --test app`";
    assert_eq!(of(said), s("//app:test-app"));
    assert_eq!(of("error: test failed, to rerun pass `-p util --lib`"), s("//libs/util:util"));
    assert_eq!(of("error: something else"), None);
}

#[test]
fn commands_pick_what_was_meant() {
    let w = several();
    let args = |verb, l: &[&str]| {
        let l: Vec<Label> = l.iter().map(|l| label(l)).collect();
        let c = command(&w.ws, verb, &l, &[]);
        let all: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(c.get_current_dir(), Some(Path::new(&w.root)));
        all.join(" ")
    };
    assert_eq!(args(Verb::Build, &[]), "build --workspace --all-targets");
    assert_eq!(args(Verb::Test, &[]), "test --workspace");
    assert_eq!(args(Verb::Run, &["//app:app"]), "run -p app --bin app");
    assert_eq!(args(Verb::Test, &["//app:test-app"]), "test -p app --test app");
    assert_eq!(args(Verb::Build, &["//app:lib"]), "build -p app --lib");
    let two = args(Verb::Build, &["//app:lib", "//libs/util:util", "//app:app"]);
    assert_eq!(two, "build -p app -p util --all-targets");
}
