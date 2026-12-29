//! Packages from elsewhere, with a shell script playing cargo and reindeer.
#![cfg(unix)]

use skedit_core::engine::Engine;
use skedit_core::export;
use skedit_core::info;
use skedit_core::json::Json;
use skedit_core::ops;
use skedit_core::packages::{self, Change};
use skedit_core::template::{Kind, Packages, Templates};
use skedit_core::workspace::{Label, Workspace};
use skedit_core::{builtin, dirs};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Once};

/// Adds, removes, describes and writes rules like the real ones do. The package
/// `noisy` has a build script, and `broken` is more than the last step can take.
const TOOL: &str = r##"
case $1 in
add) echo "Adding $2" >&2; echo "$2 = \"1\"" >> Cargo.toml; echo "$3 $4" > last-features ;;
info)
    [ "$2" = nothing ] && { echo 'error: could not find it' >&2; exit 101; }
    printf 'one #tag\nDoes one thing.\nversion: 1.2.3 (latest 2.0.0)\nlicense: MIT\nrepository: https://example.org/one\n'
    printf 'features:\n +default = [std]\n  libc    = [dep:libc]\n  std     = []\n' ;;
remove) grep -v "^$2 = " Cargo.toml > new; mv new Cargo.toml ;;
metadata)
    names=$(sed -nE 's/^([a-z]+) = ("1"|\{ v.*)$/\1/p' Cargo.toml)
    w=''; n=''; d=''
    for i in $names; do
        f=$(sed -n "s/^$i = .*features = \\[\\(.*\\)\\].*/\\1/p" Cargo.toml)
        w="$w,{\"name\":\"$i\",\"features\":[$f]}"
    done
    p="{\"id\":\"top\",\"name\":\"third-party\",\"version\":\"0.0.0\",\"targets\":[],\"dependencies\":[${w#,}]}"
    for i in $names; do
        s=''; [ $i = noisy ] && s=',{"kind":["custom-build"],"name":"build","src_path":"/r/build.rs"}'
        p="$p,{\"id\":\"$i\",\"name\":\"$i\",\"version\":\"1.2.3\",\"repository\":\"https://example.org/$i\",\"manifest_path\":\"/r/$i/Cargo.toml\",\"targets\":[{\"kind\":[\"lib\"],\"name\":\"$i\",\"src_path\":\"/r/$i/lib.rs\",\"edition\":\"2021\"}$s]}"
        n="$n,{\"id\":\"$i\",\"features\":[],\"deps\":[]}"
        d="$d,{\"name\":\"$i\",\"pkg\":\"$i\",\"dep_kinds\":[{\"kind\":null}]}"
    done
    echo "{\"packages\":[$p],\"resolve\":{\"root\":\"top\",\"nodes\":[{\"id\":\"top\",\"deps\":[${d#,}]}$n]}}" ;;
sync)
    echo 'load("@prelude//rust:cargo_package.bzl", "cargo")' > BUCK
    grep -q '^broken' Cargo.toml && { echo 'error: cannot do broken' >&2; exit 1; }
    for i in $(sed -nE 's/^([a-z]+) = ("1"|\{ v.*)$/\1/p' Cargo.toml); do
        printf 'alias(\n    name = "%s",\n    actual = ":%s-1",\n    visibility = ["PUBLIC"],\n)\n' $i $i >> BUCK
        printf 'cargo.rust_library(\n    name = "%s-1",\n    srcs = [":%s-1.crate"],\n    visibility = [],\n)\n' $i $i >> BUCK
    done ;;
slow) sleep 30 ;;
esac
"##;

struct World {
    root: PathBuf,
    ws: Workspace,
    from: Packages,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A folder of our own, also for what skedit keeps per user.
fn place() -> PathBuf {
    static ONCE: Once = Once::new();
    static N: AtomicU32 = AtomicU32::new(0);
    let base = std::env::temp_dir().join(format!("skedit-packages-{}", std::process::id()));
    // SAFETY: every test starts here, so nobody reads the environment yet.
    ONCE.call_once(|| unsafe { std::env::set_var("SKEDIT_CONFIG_DIR", base.join("config")) });
    base.join(N.fetch_add(1, Ordering::Relaxed).to_string())
}

fn world() -> World {
    let root = place();
    fs::create_dir_all(&root).unwrap();
    let tool = root.join("tool.sh");
    fs::write(&tool, TOOL).unwrap();
    let mut t = Templates::default();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
    t.load_dir(format!("{dir}/proj_templates").as_ref());
    let rust = t.all.iter_mut().find(|t| t.name == "rust").unwrap();
    let p = rust.packages.iter_mut().find(|p| p.engine == Some(Engine::Buck2)).unwrap();
    let cmd = |args: &[&str]| {
        let tool = tool.display().to_string();
        ["sh", &tool].iter().chain(args).map(|s| s.to_string()).collect::<Vec<_>>()
    };
    p.add = cmd(&["add", "{{name}}", "{{features}}", "{{defaults}}"]);
    p.info = cmd(&["info", "{{package}}"]);
    let source = root.join("source/registry/{{name}}-{{version}}");
    p.described_in =
        vec![source.join("Cargo.toml.orig").display().to_string().replace("registry", "*")];
    p.remove = cmd(&["remove", "{{name}}"]);
    p.metadata = cmd(&["metadata"]);
    p.sync = cmd(&["sync"]);
    let from = p.clone();
    let (mut ws, _) = ops::new_workspace(
        &root.join("ws"),
        Engine::Buck2,
        Arc::new(t),
        Some(("apps/app", "rust:binary")),
    )
    .unwrap();
    ops::new_project(&ws, "libs/util", "rust:library", None, &[]).unwrap().apply().unwrap();
    ws.reload();
    World { root, ws, from }
}

fn label(s: &str) -> Label {
    Label::parse(s, &Label { cell: "".into(), package: "".into(), name: "".into() })
}

fn add(name: &str, to: Option<&str>) -> Change {
    Change::Add {
        name: name.into(),
        version: String::new(),
        features: String::new(),
        without: vec![],
        defaults: None,
        to: to.map(label),
    }
}

impl World {
    fn change(&mut self, what: Change) -> Result<String, String> {
        packages::change(&mut self.ws, &self.from, &what, &AtomicBool::new(false), &mut |_| {})
    }
    fn deps(&self, of: &str) -> Vec<String> {
        let (_, t) = self.ws.target(&label(of)).unwrap();
        t.deps.iter().map(|d| d.label.to_string()).collect()
    }
    /// Every file in the workspace.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn go(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    // An empty folder left behind counts too.
                    out.insert(p.clone(), vec![]);
                    go(&p, out);
                } else {
                    out.insert(p.clone(), fs::read(&p).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        go(&self.ws.root, &mut out);
        out
    }
}

const APP: &str = "//apps/app:app";
const UTIL: &str = "//libs/util:util";

#[test]
fn a_package_is_added_used_and_removed() {
    let mut w = world();
    assert_eq!(w.change(add("one", Some(APP))).unwrap(), format!("{APP} can now use one 1.2.3"));
    w.change(add("two", None)).unwrap();
    // The second time there is nothing left to download.
    w.change(add("one", Some(UTIL))).unwrap();
    assert_eq!(w.deps(APP), ["//third-party/rust:one"]);
    assert_eq!(w.deps(UTIL), ["//third-party/rust:one"]);
    let all: Vec<_> = packages::list(&w.ws, &w.from).map(|l| l.name.clone()).collect();
    assert_eq!(all, ["one", "two"]);
    assert_eq!(packages::version(&w.ws, &label("//third-party/rust:two")), "1.2.3");
    let done = w.change(Change::Remove { name: "one".into() }).unwrap();
    assert_eq!(done, "Removed one, also from 2 targets");
    assert!(w.deps(APP).is_empty() && w.deps(UTIL).is_empty());
}

#[test]
fn build_scripts_are_allowed_once() {
    let mut w = world();
    w.change(add("quiet", None)).unwrap();
    let fixups = w.ws.root.join("third-party/rust/fixups");
    assert!(!fixups.exists());
    w.change(add("noisy", None)).unwrap();
    let file = fixups.join("noisy/fixups.toml");
    assert_eq!(fs::read_to_string(&file).unwrap(), "buildscript.run = true\n");
    // What people decide for themselves stays.
    fs::write(&file, "buildscript.run = false\n").unwrap();
    w.change(Change::Sync).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "buildscript.run = false\n");
}

#[test]
fn a_failure_leaves_no_trace() {
    let mut w = world();
    let before = w.files();
    let e = w.change(add("broken", Some(APP))).unwrap_err();
    assert_eq!(e, "sh: cannot do broken");
    assert_eq!(w.files(), before, "the first time, the whole folder goes");
    w.change(add("one", Some(APP))).unwrap();
    let before = w.files();
    // Gets as far as writing settings for a build script.
    w.from.sync = vec!["false".into()];
    w.change(add("noisy", Some(APP))).unwrap_err();
    assert_eq!(w.files(), before);
    assert_eq!(w.deps(APP), ["//third-party/rust:one"]);
}

#[test]
fn stopping_goes_back_too() {
    let mut w = world();
    let before = w.files();
    w.from.sync = w.from.sync.iter().map(|a| a.replace("sync", "slow")).collect();
    let stop = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let mut say = |l: String| {
        if l.contains("slow") {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let r = packages::change(&mut w.ws, &w.from, &add("one", Some(APP)), &stop, &mut say);
    assert_eq!(r.unwrap_err(), "Stopped");
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(w.files(), before);
}

#[test]
fn names_are_not_options() {
    let mut w = world();
    let before = w.files();
    for bad in ["--config=x", "a b"] {
        assert!(w.change(add(bad, None)).unwrap_err().contains("will not do"));
    }
    w.from.sync = vec!["no-such-program-here".into()];
    w.from.install = vec![("no-such-program-here".into(), "get it".into())];
    let e = w.change(add("one", None)).unwrap_err();
    assert_eq!(e, "no-such-program-here is not installed. Install it with: get it");
    assert_eq!(w.files(), before);
}

#[test]
fn a_build_file_made_by_hand_is_safe() {
    let mut w = world();
    let file = w.ws.root.join("third-party/rust/BUCK");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "alias(name = \"mine\", actual = \"//libs/util:util\")\n").unwrap();
    w.ws.reload();
    let before = w.files();
    let e = w.change(add("one", None)).unwrap_err();
    assert!(e.contains("third-party/rust/BUCK is in the way"), "{e}");
    assert_eq!(w.files(), before);
}

#[test]
fn what_packages_need_themselves_stays_out_of_sight() {
    let mut w = world();
    w.change(add("one", Some(APP))).unwrap();
    let shown: Vec<_> = w.ws.shown().map(|(_, t)| t.label.to_string()).collect();
    assert!(shown.contains(&"//third-party/rust:one".to_string()));
    assert!(!shown.contains(&"//third-party/rust:one-1".to_string()));
    // And nobody edits a file that is about to be written over.
    let hidden = label("//third-party/rust:one-1");
    let e = ops::add_dep(&w.ws, &label(UTIL), &hidden).err().unwrap();
    assert!(e.contains("not by hand"), "{e}");
    assert!(w.ws.is_package(&hidden) && !w.ws.is_package(&label(UTIL)));
}

#[test]
fn rust_analyzer_hears_about_them() {
    let mut w = world();
    w.change(add("one", Some(APP))).unwrap();
    let t = w.ws.templates.get("rust").unwrap().clone();
    export::write(&w.ws, &t.languages[0]).unwrap();
    let read = |w: &World| {
        let text = fs::read_to_string(export::dir(&w.ws).join("rust-project.json")).unwrap();
        Json::parse(&text).unwrap()
    };
    let json = read(&w);
    let crates = json.get("crates").arr();
    let app = crates.iter().find(|c| c.get("display_name").str() == Some("app")).unwrap();
    let dep = &app.get("deps").arr()[0];
    assert_eq!(dep.get("name").str(), Some("one"));
    let one = &crates[dep.get("crate").num().unwrap() as usize];
    assert_eq!(one.get("root_module").str(), Some("/r/one/lib.rs"));
    // Someone else changes the list: we notice, once.
    assert_eq!(packages::unknown(&w.ws, &w.from), None);
    let list = w.ws.root.join("third-party/rust/Cargo.toml");
    let text = fs::read_to_string(&list).unwrap();
    fs::write(&list, format!("{text}two = \"1\"\n")).unwrap();
    assert!(packages::unknown(&w.ws, &w.from).is_some());
    packages::learn(&w.ws, &w.from).unwrap();
    assert_eq!(packages::unknown(&w.ws, &w.from), None);
}

#[test]
fn installed_templates_follow_unless_changed() {
    place();
    // Not one that other tests here look at.
    let (kind, name) = ("proj_templates", "c");
    let dir = dirs::config().join(kind).join(name);
    builtin::install(kind, Some(name)).unwrap();
    let file = dir.join("template.star");
    let new = fs::read_to_string(&file).unwrap();
    // As if an older version had put something else there.
    fs::write(&file, "template(name = \"c\")\n").unwrap();
    builtin::refresh(kind).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "template(name = \"c\")\n", "edited: kept");
    builtin::install(kind, Some(name)).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), new);
    builtin::refresh(kind).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), new);
}

#[test]
fn only_rust_has_packages() {
    let w = world();
    let (_, app) = w.ws.target(&label(APP)).unwrap();
    assert_eq!(app.kind, Kind::Binary);
    assert_eq!(w.ws.registry(app).unwrap().name, "crates.io");
    assert_eq!(w.ws.registries().count(), 1);
}

#[test]
fn features_and_links_are_known() {
    let mut w = world();
    let source = w.root.join("source/registry/one-1.2.3");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("Cargo.toml.orig"), "[features]\n# Use the system.\nstd = []\n").unwrap();
    let ask = |w: &World, name: &str| info::ask(&w.from, &w.ws.root, name, "");
    let i = ask(&w, "one").unwrap();
    assert_eq!((&*i.version, &*i.links[0].url), ("1.2.3", "https://example.org/one"));
    let all: Vec<_> = i.features.iter().map(|f| (&*f.name, &*f.about)).collect();
    assert_eq!(all, [("default", ""), ("std", "Use the system."), ("libc", "")]);
    assert_eq!(ask(&w, "nothing").unwrap_err(), "sh: could not find it");
    assert!(ask(&w, "--help").is_err());

    // Once it is here, nobody has to ask for the links.
    let mut what = add("one", Some("//apps/app:app"));
    if let Change::Add { features, defaults, .. } = &mut what {
        *features = "std".into();
        *defaults = Some(false);
    }
    w.change(what).unwrap();
    let last = fs::read_to_string(w.ws.root.join("third-party/rust/last-features")).unwrap();
    assert_eq!(last.trim(), "std no-default");
    let known = &w.ws.known[&label("//third-party/rust:one")];
    assert_eq!(known.links[0].url, "https://example.org/one");
}

#[test]
fn features_can_be_turned_off() {
    let mut w = world();
    w.change(add("one", Some("//apps/app:app"))).unwrap();
    let list = w.ws.root.join("third-party/rust/Cargo.toml");
    let write = |features: &str| {
        let text = fs::read_to_string(&list).unwrap();
        let old = text.lines().find(|l| l.starts_with("one = ")).unwrap();
        fs::write(&list, text.replace(old, &format!("one = {{ version = \"1\"{features} }}")))
            .unwrap();
        fs::read_to_string(&list).unwrap()
    };
    let without = |gone: &[&str]| {
        let mut what = add("one", Some("//apps/app:app"));
        if let Change::Add { without, .. } = &mut what {
            *without = gone.iter().map(|g| g.to_string()).collect();
        }
        what
    };
    let wanted = write(", features = [\"b\"]");
    write(", features = [\"a\", \"b\"]");
    w.change(Change::Sync).unwrap();
    let it = label("//third-party/rust:one");
    assert_eq!(w.ws.known[&it].asked, ["a", "b", "default"]);

    assert_eq!(w.change(without(&["a"])).unwrap(), "Changed the features of one 1.2.3");
    assert_eq!(fs::read_to_string(&list).unwrap(), wanted);
    assert_eq!(w.ws.known[&it].asked, ["b", "default"]);
    assert_eq!(w.deps("//apps/app:app"), ["//third-party/rust:one"]);

    // Nothing is half done when it cannot be.
    let before = w.files();
    let e = w.change(without(&["b", "zzz"])).unwrap_err();
    assert_eq!(e, "zzz is not on in one");
    assert!(w.files() == before);

    // Written in a way only cargo understands.
    let text = fs::read_to_string(&list).unwrap();
    fs::write(&list, text.replace("[dependencies]", "[ 'dependencies' ]\n[unclosed")).unwrap();
    let before = w.files();
    let e = w.change(without(&["b"])).unwrap_err();
    assert!(e.contains("third-party/rust/Cargo.toml"), "{e}");
    assert!(w.files() == before);
}
