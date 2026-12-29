//! Whole operations on real folders, using the bundled templates.

use skedit_core::engine::Engine;
use skedit_core::names::Names;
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
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    Arc::new(t)
}

fn world(project: Option<(&str, &str)>) -> World {
    world_for(Engine::Buck2, project)
}

fn world_for(engine: Engine, project: Option<(&str, &str)>) -> World {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("skedit-test-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (ws, _) = ops::new_workspace(&root, engine, templates(), project).unwrap();
    World { root: ws.root.clone(), ws }
}

impl World {
    fn run(&mut self, f: impl FnOnce(&Workspace) -> Result<Plan, String>) -> Plan {
        let plan = f(&self.ws).unwrap();
        plan.apply().unwrap();
        self.ws.reload();
        plan
    }
    fn project(&mut self, dir: &str, spec: &str) {
        self.run(|ws| ops::new_project(ws, dir, spec, None, &[]));
    }
    fn read(&self, p: &str) -> String {
        fs::read_to_string(self.root.join(p)).unwrap()
    }
    fn write(&mut self, p: &str, text: &str) {
        let path = self.root.join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self.ws.reload();
    }
    fn add(&mut self, target: &str, path: &str) {
        self.run(|ws| ops::add_file(ws, &label(target), &ws.root.join(path), None));
    }
    fn sources(&self, target: &str) -> Vec<String> {
        let (_, t) = self.ws.target(&label(target)).unwrap();
        t.sources.iter().map(|s| format!("{}:{}", s.category, s.path)).collect()
    }
}

fn label(s: &str) -> Label {
    Label::parse(s, &Label { cell: "".into(), package: "".into(), name: "".into() })
}

#[test]
fn c_files_land_in_the_right_attribute() {
    let mut w = world(Some(("libs/greet", "c:library")));
    w.add("//libs/greet", "libs/greet/src/util.c");
    w.run(|ws| {
        ops::add_file(
            ws,
            &label("//libs/greet"),
            &ws.root.join("libs/greet/include/greet/extra"),
            Some("header"),
        )
    });
    assert_eq!(
        w.read("libs/greet/BUCK"),
        "cxx_library(\n    name = \"greet\",\n    srcs = [\"src/greet.c\", \"src/util.c\"],\n    raw_headers = [\"include/greet/greet.h\", \"include/greet/extra.h\"],\n    public_include_directories = [\"include\"],\n)\n"
    );
    assert!(w.read("libs/greet/include/greet/extra.h").contains("#ifndef GREET_EXTRA_H"));
    assert_eq!(
        w.sources("//libs/greet"),
        [
            "code:src/greet.c",
            "code:src/util.c",
            "header:include/greet/greet.h",
            "header:include/greet/extra.h"
        ]
    );
    let err = ops::add_file(&w.ws, &label("//libs/greet"), &w.root.join("libs/greet/a.py"), None);
    assert_eq!(err.unwrap_err(), "//libs/greet:greet does not take a.py. It takes: .c, .h");
}

#[test]
fn c_and_cpp_share_rules_but_not_templates() {
    let mut w = world(None);
    w.project("a", "c:library");
    w.project("b", "cpp:library");
    let lang = |p: &str| w.ws.language(&w.root.join(p)).unwrap().name.clone();
    assert_eq!(lang("a/include/a/a.h"), "C");
    assert_eq!(lang("b/include/b/b.hpp"), "C++");
    w.add("//b", "b/include/b/more.h");
    assert_eq!(w.ws.language(&w.root.join("b/include/b/more.h")).unwrap().name, "C++");
}

#[test]
fn rust_files_are_declared_by_their_parent() {
    let mut w = world(Some(("core", "rust:library")));
    w.add("//core", "core/src/net/mod.rs");
    w.add("//core", "core/src/net/tcp.rs");
    w.add("//core", "core/src/zip.rs");
    assert!(
        w.read("core/src/lib.rs").starts_with("mod net;\nmod zip;\n\npub fn"),
        "{}",
        w.read("core/src/lib.rs")
    );
    assert_eq!(w.read("core/src/net/mod.rs"), "mod tcp;\n");

    // A rename keeps visibility, attributes and position.
    let lib = w.read("core/src/lib.rs").replace("mod net;", "/// Networking.\npub mod net;");
    w.write("core/src/lib.rs", &lib);
    w.run(|ws| ops::rename(ws, &ws.root.join("core/src/net"), &ws.root.join("core/src/wire")));
    assert!(
        w.read("core/src/lib.rs").starts_with("/// Networking.\npub mod wire;\nmod zip;\n"),
        "{}",
        w.read("core/src/lib.rs")
    );
    assert_eq!(w.read("core/src/wire/mod.rs"), "mod tcp;\n");
    assert_eq!(
        w.sources("//core"),
        [
            "module:src/lib.rs",
            "module:src/wire/mod.rs",
            "module:src/wire/tcp.rs",
            "module:src/zip.rs"
        ]
    );

    let zip = w.root.join("core/src/zip.rs");
    w.run(|ws| ops::remove(ws, &zip, None, true));
    assert!(!zip.exists());
    w.run(|ws| ops::remove(ws, &ws.root.join("core/src/wire"), None, true));
    assert!(w.read("core/src/lib.rs").starts_with("pub fn"), "{}", w.read("core/src/lib.rs"));
    assert_eq!(w.sources("//core"), ["module:src/lib.rs"]);
}

#[test]
fn a_server_may_have_changed_the_names_before_the_file_moves() {
    let mut w = world(Some(("core", "rust:library")));
    w.add("//core", "core/src/net.rs");
    let lib = w.read("core/src/lib.rs").replace("mod net;", "pub mod wire;");
    w.write("core/src/lib.rs", &lib);
    let (old, new) = (w.root.join("core/src/net.rs"), w.root.join("core/src/wire.rs"));
    w.run(|ws| ops::rename(ws, &old, &new));
    assert_eq!(w.read("core/src/lib.rs"), lib);
    assert_eq!(w.sources("//core"), ["module:src/lib.rs", "module:src/wire.rs"]);
    // And back, which is how it is undone.
    let lib = lib.replace("wire", "net");
    w.write("core/src/lib.rs", &lib);
    w.run(|ws| ops::rename(ws, &new, &old));
    assert_eq!(w.read("core/src/lib.rs"), lib);
    assert_eq!(w.sources("//core"), ["module:src/lib.rs", "module:src/net.rs"]);
}

#[test]
fn test_helpers_are_declared_in_the_crate_root() {
    let mut w = world(Some(("core", "rust:library")));
    w.project("core", "rust:test");
    w.add("//core:core-test", "core/tests/util.rs");
    assert!(w.read("core/tests/core_test.rs").starts_with("mod util;\n"));
    assert!(!w.read("core/src/lib.rs").contains("util"));
    let to = w.root.join("core/tests/suite.rs");
    w.run(|ws| ops::rename(ws, &ws.root.join("core/tests/core_test.rs"), &to));
    assert!(w.read("core/BUCK").contains("crate_root = \"tests/suite.rs\""));
}

#[test]
fn globs_need_no_edit_until_they_do() {
    let mut w = world(None);
    w.write("g/BUCK", "rust_library(\n    name = \"g\",\n    srcs = glob([\"src/**/*.rs\"]),\n)\n");
    w.write("g/src/lib.rs", "");
    let before = w.read("g/BUCK");
    w.add("//g", "g/src/a.rs");
    assert_eq!(w.read("g/BUCK"), before);
    assert_eq!(w.read("g/src/lib.rs"), "mod a;\n");
    let a = w.root.join("g/src/a.rs");
    w.run(|ws| ops::remove(ws, &a, None, false));
    assert!(w.read("g/BUCK").contains("exclude = [\"src/a.rs\"]"));
    assert_eq!(w.sources("//g"), ["module:src/lib.rs"]);
    w.add("//g", "g/src/a.rs");
    assert_eq!(w.read("g/BUCK"), before);
}

#[test]
fn dependencies_open_doors_and_never_go_in_circles() {
    let mut w = world(None);
    w.project("libs/a", "c:library");
    w.project("libs/b", "c:library");
    w.project("app", "c:binary");
    w.run(|ws| ops::add_dep(ws, &label("//app"), &label("//libs/a")));
    w.run(|ws| ops::add_dep(ws, &label("//libs/a"), &label("//libs/b")));
    assert!(w.read("app/BUCK").contains("deps = [\"//libs/a:a\"]"));
    assert!(w.read("libs/a/BUCK").contains("visibility = [\"//app:\"]"));
    let fails = |a: &str, b: &str| ops::add_dep(&w.ws, &label(a), &label(b)).unwrap_err();
    assert!(fails("//libs/b", "//libs/a").contains("circle"));
    assert!(fails("//libs/b", "//app").contains("is a binary"));
    assert!(fails("//app", "//libs/a").contains("already"));
    let err = ops::remove_target(&w.ws, &label("//libs/b"), false, false).unwrap_err();
    assert!(err.contains("still used by //libs/a:a"));
    w.run(|ws| ops::remove_target(ws, &label("//libs/b"), true, true));
    assert!(w.read("libs/a/BUCK").contains("deps = []"));
    assert!(!w.root.join("libs/b/BUCK").exists());
}

#[test]
fn inherited_visibility_is_not_narrowed() {
    let mut w = world(None);
    w.project("lib", "c:library");
    w.project("app", "c:binary");
    w.write("lib/PACKAGE", "package(visibility = [\"//other/...\"])\n");
    w.run(|ws| ops::add_dep(ws, &label("//app"), &label("//lib")));
    assert!(
        w.read("lib/BUCK").contains("visibility = [\"//other/...\", \"//app:\"]"),
        "{}",
        w.read("lib/BUCK")
    );
}

#[test]
fn moving_a_project_updates_everyone_who_uses_it() {
    let mut w = world(None);
    w.project("libs/a", "c:library");
    w.project("app", "c:binary");
    w.project("app/tool", "c:binary");
    for user in ["//app", "//app/tool"] {
        w.run(|ws| ops::add_dep(ws, &label(user), &label("//libs/a")));
    }
    w.run(|ws| ops::rename(ws, &ws.root.join("libs"), &ws.root.join("shared/libs")));
    w.run(|ws| ops::rename(ws, &ws.root.join("app"), &ws.root.join("program")));
    assert!(w.read("program/BUCK").contains("\"//shared/libs/a:a\""));
    assert!(w.read("program/tool/BUCK").contains("\"//shared/libs/a:a\""));
    assert!(
        w.read("shared/libs/a/BUCK").contains("visibility = [\"//program:\", \"//program/tool:\"]")
    );
    w.run(|ws| ops::rename_target(ws, &label("//shared/libs/a"), "base"));
    assert!(w.read("program/BUCK").contains("\"//shared/libs/a:base\""));
}

#[test]
fn a_failed_plan_changes_nothing() {
    let w = world(Some(("a", "c:library")));
    let before = w.read("a/BUCK");
    let mut plan = Plan::default();
    plan.writes.insert(w.root.join("a/BUCK"), "gone".into());
    plan.writes.insert(w.root.join("a/BUCK/impossible"), "x".into());
    let err = plan.apply().unwrap_err();
    assert!(err.contains("Nothing was changed"), "{err}");
    assert_eq!(w.read("a/BUCK"), before);
}

#[test]
fn mistakes_get_useful_answers() {
    let mut w = world(Some(("a", "c:library")));
    let dup = ops::new_project(&w.ws, "a", "c:library", None, &[]).unwrap_err();
    assert!(dup.contains("already exists"), "{dup}");
    let what = ops::new_project(&w.ws, "b", "c:nope", None, &[]).unwrap_err();
    assert_eq!(what, "no project \"c:nope\". There is: c:binary, c:library, c:test");
    assert!(ops::new_project(&w.ws, "../b", "c", None, &[]).is_err());
    assert!(w.ws.find("//a:b", &w.root).unwrap_err().contains("Did you mean //a:a"));
    w.write("bad/BUCK", "cxx_library(\n    name = \"bad\"\n    srcs = [],\n)\n");
    let p = w.ws.projects.iter().find(|p| p.dir == "bad").unwrap();
    assert!(p.error.as_ref().unwrap().starts_with("3:5: expected"));
    assert_eq!(w.ws.find("a", &w.root).unwrap().1.kind, Kind::Library);
}

/// The real thing. Slow, and needs buck2: `cargo test -- --ignored`
#[test]
#[ignore = "runs buck2"]
fn everything_we_generate_builds() {
    let mut w = world(None);
    for lang in ["c", "cpp", "rust"] {
        let lib = format!("{lang}/my-lib");
        w.project(&lib, &format!("{lang}:library"));
        w.project(&lib, &format!("{lang}:test"));
        w.project(&format!("{lang}/app"), &format!("{lang}:binary"));
        let lib = format!("//{lang}/my-lib");
        w.run(|ws| ops::add_dep(ws, &label(&format!("//{lang}/app")), &label(&lib)));
        w.run(|ws| ops::add_dep(ws, &label(&format!("{lib}:my-lib-test")), &label(&lib)));
    }
    w.add("//c/my-lib", "c/my-lib/src/more.c");
    w.add("//cpp/my-lib", "cpp/my-lib/include/my-lib/more.hpp");
    w.add("//rust/my-lib", "rust/my-lib/src/more.rs");
    w.write("rust/app/src/main.rs", "fn main() { println!(\"{}\", my_lib::name()); }\n");
    let c = "#include <my-lib/my_lib.h>\n#include <stdio.h>\nint main(void) { return puts(my_lib_name()) < 0; }\n";
    w.write("c/app/src/main.c", c);
    let buck = |args: &[&str]| {
        let out = Command::new("buck2").args(args).current_dir(&w.root).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    buck(&["build", "//..."]);
    buck(&["test", "//..."]);
    assert_eq!(buck(&["run", "//rust/app:app"]), "my-lib");
    assert_eq!(buck(&["run", "//c/app:app"]), "my-lib");
    buck(&["kill"]);
}

#[test]
fn a_workspace_inside_another_is_left_alone() {
    let mut w = world(None);
    w.write(".buckconfig", "[cells]\n  root = .\n  toolchains = toolchains\n  mine = cells/mine\n");
    w.write("a/BUCK", "cxx_library(name = \"a\")\n");
    w.write("vendor/other/.buckconfig", "");
    w.write("vendor/other/b/BUCK", "cxx_library(name = \"b\")\n");
    w.write("cells/mine/.buckconfig", "");
    w.write("cells/mine/c/BUCK", "cxx_library(name = \"c\")\n");
    w.write("templates/t/template.star", "template(name = \"t\")\n");
    w.write("templates/t/projects/lib/BUCK", "cxx_library(name = \"{{name}}\")\n");
    let dirs: Vec<_> = w.ws.projects.iter().map(|p| p.dir.as_str()).collect();
    assert_eq!(dirs, ["a", "cells/mine/c"]);
}

#[test]
fn the_first_project_is_named_after_the_workspace() {
    let named = |p: &str| ops::first_project(Path::new(p));
    assert_eq!(named("/x/hello"), "apps/hello");
    assert_eq!(named("/x/my game"), "apps/my-game");
    assert_eq!(named(""), "apps/hello");
}

#[test]
fn names_follow_the_build_graph() {
    let mut w = world(Some(("libs/near", "c:library")));
    w.project("libs/far", "c:library");
    w.project("app", "c:binary");
    w.run(|ws| ops::add_dep(ws, &label("//app"), &label("//libs/near")));
    // Both have one, but only one of them is something the app can use.
    w.write("libs/far/src/far.c", "int greet(void) { return 1; }\n");
    w.write("libs/near/src/near.c", "int near_help(void);\nint greet(void) { return 2; }\n");
    w.write("app/src/main.c", "int main(void) {\n  int x = greet();\n  return x + greet();\n}\n");
    let ws = w.ws.clone();
    let all = Names::of(&ws, &Names::default());
    let id = |name: &str, path: &str| {
        let path = ws.root.join(path);
        *all.called(name).iter().find(|i| all.def(**i).0.path == path).unwrap()
    };
    let (near, far) = (id("greet", "libs/near/src/near.c"), id("greet", "libs/far/src/far.c"));
    let main = id("main", "app/src/main.c");
    assert_eq!(all.uses(Some(&ws), main), [near]);
    assert_eq!(all.users(Some(&ws), near).len(), 2);
    assert!(all.users(Some(&ws), near).iter().all(|(_, u)| u.within.is_some()));
    assert!(all.users(Some(&ws), far).is_empty());

    // Only what changed is read again.
    w.write("libs/far/src/far.c", "int other_name(void) { return 1; }\n");
    let next = Names::of(&ws, &all);
    let main_c = ws.root.join("app/src/main.c");
    assert!(Arc::ptr_eq(next.file(&main_c).unwrap(), all.file(&main_c).unwrap()));
    assert_eq!((next.called("greet").len(), next.called("other_name").len()), (1, 1));
}
