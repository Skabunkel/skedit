//! What files link to, against what their targets depend on.

use skedit_core::findings::{Finding, Severity, Way};
use skedit_core::json::Json;
use skedit_core::links::{self, Shelf};
use skedit_core::names::Names;
use skedit_core::template::Templates;
use skedit_core::workspace::Workspace;
use std::fs;
use std::path::PathBuf;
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

fn world(files: &[(&str, &str)]) -> World {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("skedit-links-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut t = Templates::default();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
    t.load_dir(format!("{dir}/proj_templates").as_ref());
    t.load_dir(format!("{dir}/lang_templates").as_ref());
    // Whatever this machine has downloaded is not part of the test.
    for p in t.all.iter_mut().flat_map(|t| &mut t.packages) {
        p.described_in = vec![format!("{}/crates/{{{{name}}}}/Cargo.toml", root.display())];
    }
    let ws = Workspace::open(&root, Arc::new(t));
    World { root: ws.root.clone(), ws }
}

impl World {
    fn check(&self) -> Vec<Finding> {
        let names = Names::of(&self.ws, &Names::default());
        links::check(&self.ws, &Shelf::of(&self.ws), &names)
    }

    /// `file:line message`, one for each finding.
    fn said(&self) -> Vec<String> {
        let one =
            |f: &Finding| format!("{}:{} {}", self.ws.relative(&f.path), f.line + 1, f.title());
        self.check().iter().map(one).collect()
    }

    /// Does the first thing on offer for every finding with this code.
    fn settle(&mut self, code: &str) {
        while let Some(f) = self.check().into_iter().find(|f| f.code == code) {
            f.ways[0].plan(&self.ws).unwrap().unwrap().apply().unwrap();
            self.ws.reload();
        }
    }

    fn write(&mut self, path: &str, text: &str) {
        fs::write(self.root.join(path), text).unwrap();
        self.ws.reload();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Where the link in a file goes, by what it says.
    fn goes(&self, path: &str, text: &str) -> Option<String> {
        let path = self.root.join(path);
        let l = self.ws.language(&path).unwrap();
        let o =
            skedit_core::names::read(&fs::read_to_string(&path).unwrap(), l, &self.ws.templates);
        let link = o.links.iter().find(|x| *x.text == *text).unwrap();
        let to = Shelf::of(&self.ws).file(&self.ws, &path, l, &o, link)?;
        Some(self.ws.relative(&to))
    }
}

const LIBRARY: &str = "cxx_library(
    name = \"NAME\",
    srcs = [\"src/NAME.c\"],
    raw_headers = [\"include/NAME/NAME.h\"],
    public_include_directories = [\"include\"],
    visibility = [\"PUBLIC\"],
)
";

/// `app` and the libraries `a` and `b`, for buck2.
fn c_world(app: &str, app_deps: &str, a_header: &str, a_deps: &str) -> World {
    let lib = |n: &str| LIBRARY.replace("NAME", n);
    let build =
        format!("cxx_binary(\n    name = \"app\",\n    srcs = [\"src/main.c\"],\n{app_deps})\n");
    let a = lib("a").replace("    visibility", &format!("{a_deps}    visibility"));
    world(&[
        (".buckconfig", "[cells]\n  root = .\n"),
        ("app/BUCK", &build),
        ("app/src/main.c", app),
        ("libs/a/BUCK", &a),
        ("libs/a/include/a/a.h", a_header),
        ("libs/a/src/a.c", "#include \"a/a.h\"\n"),
        ("libs/b/BUCK", &lib("b")),
        ("libs/b/include/b/b.h", "int b(void);\n"),
        ("libs/b/src/b.c", "#include <b/b.h>\n#include <stdio.h>\n"),
    ])
}

#[test]
fn a_header_of_somebody_else() {
    let main = "#include <stdio.h>\n#  include <a/a.h>  // here\nint main(void) { return 0; }\n";
    let mut w = c_world(main, "", "int a(void);\n", "");
    let found = w.check();
    assert_eq!(w.said(), ["app/src/main.c:2 //app:app does not depend on //libs/a:a"]);
    assert_eq!((found[0].severity, found[0].col), (Severity::Warning, 12));
    assert_eq!(&main[found[0].at.start as usize..found[0].at.end as usize], "a/a.h");
    assert_eq!(w.goes("app/src/main.c", "a/a.h").unwrap(), "libs/a/include/a/a.h");
    assert_eq!(w.goes("app/src/main.c", "stdio.h"), None);
    w.settle(links::MISSING);
    assert!(w.said().is_empty(), "{:?}", w.said());
    assert!(w.read("app/BUCK").contains("deps = [\"//libs/a:a\"]"));
}

#[test]
fn what_is_passed_on_depends_on_the_rule() {
    let main = "#include <a/a.h>\n#include <b/b.h>\n";
    let deps = "    deps = [\"//libs/a:a\"],\n";
    let on_b = "    deps = [\"//libs/b:b\"],\n";
    let header = "#include <b/b.h>\n";
    // What clangd hears is what the build does.
    let args = |w: &World| {
        let all = skedit_core::export::compile_commands(&w.ws);
        let main = |j: &&Json| j.get("file").str().unwrap().ends_with("main.c");
        all.arr().iter().find(main).unwrap().get("arguments").to_string()
    };
    // buck2 keeps `deps` to itself.
    let w = c_world(main, deps, header, on_b);
    assert_eq!(w.said(), ["app/src/main.c:2 //app:app does not depend on //libs/b:b"]);
    assert!(args(&w).contains("libs/a/include") && !args(&w).contains("libs/b/include"));
    let w = c_world(main, deps, header, &on_b.replace("deps", "exported_deps"));
    assert!(w.said().is_empty(), "{:?}", w.said());
    assert!(args(&w).contains("libs/b/include"));
    // Whoever includes a header includes what that includes.
    let mut w = c_world(main, deps, header, "");
    assert_eq!(w.said().len(), 2);
    let f = &w.check()[1];
    assert!(matches!(&f.ways[..], [Way::Depend { users: true, .. }]), "{f:?}");
    f.ways[0].plan(&w.ws).unwrap().unwrap().apply().unwrap();
    w.ws.reload();
    assert!(w.read("libs/a/BUCK").contains("exported_deps = [\"//libs/b:b\"]"));
    assert!(w.said().is_empty(), "{:?}", w.said());
}

#[test]
fn bazel_passes_everything_on() {
    let lib = |n: &str, deps: &str| {
        format!(
            "cc_library(\n    name = \"{n}\",\n    srcs = [\"{n}.c\"],\n    hdrs = [\"{n}.h\"],\n\
             {deps}    visibility = [\"//visibility:public\"],\n)\n"
        )
    };
    let mut w = world(&[
        ("MODULE.bazel", "module(name = \"x\")\n"),
        ("app/BUILD", "cc_binary(\n    name = \"app\",\n    srcs = [\"main.c\"],\n)\n"),
        ("app/main.c", "#include \"a/a.h\"\n#include \"b/b.h\"\n"),
        ("a/BUILD", &lib("a", "    deps = [\"//b:b\"],\n")),
        ("a/a.h", "#include \"b/b.h\"\n"),
        ("a/a.c", "#include \"a/a.h\"\n"),
        ("b/BUILD", &lib("b", "")),
        ("b/b.h", ""),
        ("b/b.c", "#include \"b.h\"\n"),
    ]);
    let all = [
        "app/main.c:1 //app:app does not depend on //a:a",
        "app/main.c:2 //app:app does not depend on //b:b",
    ];
    assert_eq!(w.said(), all);
    let to_a = &w.check()[0];
    to_a.ways[0].plan(&w.ws).unwrap().unwrap().apply().unwrap();
    w.ws.reload();
    assert!(w.said().is_empty(), "{:?}", w.said());
}

#[test]
fn a_dependency_nobody_uses() {
    let deps = "    deps = [\n        \"//libs/a:a\",\n        \"//libs/b:b\",\n    ],\n";
    let mut w = c_world("#include <a/a.h>\n", deps, "", "");
    let found = w.check();
    assert_eq!(w.said(), ["app/BUCK:6 Nothing in //app:app seems to use //libs/b:b"]);
    assert_eq!(found[0].severity, Severity::Hint);
    // Told to leave it.
    let build = w.read("app/BUCK");
    let (kept, _) = skedit_core::findings::apply(&build, &found[0].fixes);
    assert!(kept.contains("\"//libs/b:b\",  # keep\n"), "{kept}");
    w.write("app/BUCK", &kept);
    assert!(w.said().is_empty());
    w.write("app/BUCK", &build);
    w.settle(links::UNUSED);
    assert!(!w.read("app/BUCK").contains("libs/b"));
    assert!(w.read("app/BUCK").contains("libs/a"));

    // It has what `b` has because of `a`.
    let through = "    exported_deps = [\"//libs/b:b\"],\n";
    let on_a = "    deps = [\"//libs/a:a\"],\n";
    let w = c_world("#include <b/b.h>\n", on_a, "", through);
    assert!(w.said().is_empty(), "{:?}", w.said());
    // It does its work by being linked in.
    let w = c_world("int x;\n", on_a, "", "    link_whole = True,\n");
    assert!(w.said().is_empty(), "{:?}", w.said());
    // A file nobody can read could use anything.
    let mut w = c_world("int x;\n", on_a, "", "");
    assert_eq!(w.said().len(), 1);
    let odd = w.read("app/BUCK").replace("\"src/main.c\"", "\"src/main.c\", \"src/fast.asm\"");
    fs::write(w.root.join("app/src/fast.asm"), "").unwrap();
    w.write("app/BUCK", &odd);
    assert!(w.said().is_empty(), "{:?}", w.said());
}

#[test]
fn a_header_that_is_not_there() {
    let mut w = c_world("#include \"extra.h\"\n#include <missing.h>\n", "", "", "");
    assert_eq!(w.said(), ["app/src/main.c:1 There is no extra.h here"]);
    w.settle(links::NOT_FOUND);
    assert!(w.root.join("app/src/extra.h").is_file());
    assert!(w.read("app/BUCK").contains("src/extra.h"), "{}", w.read("app/BUCK"));
    assert!(w.said().is_empty(), "{:?}", w.said());

    // Next to its brothers.
    w.write("libs/a/src/a.c", "#include \"a/more.h\"\n");
    w.settle(links::NOT_FOUND);
    assert!(w.root.join("libs/a/include/a/more.h").is_file());
    // `-I` can lead anywhere.
    let flags = "    compiler_flags = [\"-I/opt/x\"],\n";
    let w = c_world("#include \"extra.h\"\n", flags, "", "");
    assert!(w.said().is_empty(), "{:?}", w.said());
}

#[test]
fn crates_in_a_cargo_workspace() {
    let lib = "pub fn hello() {}\n";
    let mut w = world(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nedition = \"2024\"\n\n[dependencies]\n\
             far-off = { path = \"../../elsewhere/far\" }\n",
        ),
        ("elsewhere/Cargo.toml", "[workspace]\nmembers = [\"far\"]\n"),
        (
            "crates/app/src/main.rs",
            "mod util;\nmod greet_more;\nuse std::fs;\nuse util::x;\nuse greet_it::hello;\nuse nosuch::y;\nuse far_off::z;\n\
             fn main() { greet_it::hello(); fs::read(\"\"); Vec::<u8>::new(); }\n",
        ),
        ("crates/app/src/util.rs", "use crate::greet_more;\npub fn x() { greet_more::z() }\n"),
        ("crates/app/src/greet_more.rs", "pub fn z() {}\n"),
        ("crates/greet-it/Cargo.toml", "[package]\nname = \"greet-it\"\nedition = \"2024\"\n"),
        ("crates/greet-it/src/lib.rs", lib),
        ("crates/more/Cargo.toml", "[package]\nname = \"greet_more\"\nedition = \"2024\"\n"),
        ("crates/more/src/lib.rs", lib),
        ("crates/other/Cargo.toml", "[package]\nname = \"other\"\nedition = \"2024\"\n"),
        (
            "crates/other/src/lib.rs",
            "mod a;\nmod b;\nuse a::{c, greet_it::x};\npub fn y() { greet_it::x(); greet_more::hello() }\n",
        ),
        ("crates/other/src/a.rs", "pub mod c {}\npub mod greet_it { pub fn x() {} }\n"),
        ("crates/other/src/b.rs", "use super::*;\npub fn y() { greet_more::hello() }\n"),
    ]);
    let said = w.said();
    assert_eq!(
        said,
        [
            "crates/app/src/main.rs:5 //crates/app:app does not depend on //crates/greet-it:greet-it",
            "crates/app/src/main.rs:6 There is no crate called nosuch here",
            "crates/other/src/lib.rs:4 //crates/other:other does not depend on //crates/more:greet_more",
        ]
    );
    assert_eq!(w.goes("crates/app/src/main.rs", "util").unwrap(), "crates/app/src/util.rs");
    let greet = w.goes("crates/app/src/main.rs", "greet_it").unwrap();
    assert_eq!(greet, "crates/greet-it/src/lib.rs");
    let package = &w.check()[1].ways[0];
    assert!(matches!(package, Way::Package { name, .. } if name == "nosuch"));
    w.settle(links::MISSING);
    let toml = w.read("crates/app/Cargo.toml");
    assert!(toml.contains("greet-it = { path = \"../greet-it\" }"), "{toml}");
    assert_eq!(w.said().len(), 1);
}

#[test]
fn crates_from_the_registry() {
    let toml = "[package]\nname = \"app\"\nedition = \"2024\"\n\n[dependencies]\nserde = \"1\"\n\
                odd-name = \"1\"\nunseen = \"1\"\nother = { package = \"serde_json\", version = \"1\" }\n\
                old = \"1\"\nx-sys = \"1\"\ntuned = \"1\"\nfeatured = \"1\"\n\n[features]\n\
                fast = [\"featured/fast\"]\n\n[dev-dependencies]\nchecks = \"1\"\n";
    let mut w = world(&[
        ("Cargo.toml", toml),
        (
            "src/main.rs",
            "use serde::Serialize;\nuse real::x;\n/// `tuned::x()`\nfn main() { other::to_string() }\n\
             #[cfg(test)]\nmod tests { use checks::y; }\n",
        ),
        ("crates/serde/Cargo.toml", "[package]\nname = \"serde\"\n"),
        ("crates/odd-name/Cargo.toml", "[package]\nname = \"odd-name\"\n[lib]\nname = \"real\"\n"),
        ("crates/serde_json/Cargo.toml", "[package]\nname = \"serde_json\"\n"),
        ("crates/old/Cargo.toml", "[package]\nname = \"old\"\n"),
        ("crates/x-sys/Cargo.toml", "[package]\nname = \"x-sys\"\n"),
        ("crates/tuned/Cargo.toml", "[package]\nname = \"tuned\"\n"),
        ("crates/featured/Cargo.toml", "[package]\nname = \"featured\"\n"),
    ]);
    let said = w.said();
    // `unseen` is not on this machine, so nobody knows what code would call it.
    assert!(
        said.contains(&"Cargo.toml:10 Nothing in app seems to use crates.io//:old".to_string()),
        "{said:?}"
    );
    let about = |code: &str| w.check().iter().filter(|f| f.code == code).count();
    assert_eq!((about(links::UNUSED), about(links::MISSING)), (1, 0), "{said:?}");
    w.settle(links::UNUSED);
    assert!(!w.read("Cargo.toml").contains("old"));
}

#[test]
fn build_files_that_load_others() {
    let w = world(&[
        (".buckconfig", "[cells]\n  root = .\n"),
        ("rules/BUCK", ""),
        ("rules/defs.bzl", "load(\":more.bzl\", \"x\")\n"),
        ("rules/more.bzl", "x = 1\n"),
        ("app/BUCK", "load(\"//rules:defs.bzl\", \"y\")\n"),
    ]);
    assert_eq!(w.goes("app/BUCK", "//rules:defs.bzl").unwrap(), "rules/defs.bzl");
    assert_eq!(w.goes("rules/defs.bzl", ":more.bzl").unwrap(), "rules/more.bzl");
}
