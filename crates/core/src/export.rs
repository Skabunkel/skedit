//! Tells language servers what the build looks like, in formats they know.
//!
//! clangd and rust-analyzer do not read build files. We do, so we write
//! `compile_commands.json` and `rust-project.json` for them.

use crate::cargo;
use crate::dirs;
use crate::engine::Engine;
use crate::json::{Json, obj};
use crate::ops::write_atomic;
use crate::packages;
use crate::template::{Kind, Language, ident};
use crate::workspace::{Label, Project, Target, Workspace, join, reach};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

/// FNV-1a. Only has to be stable and unlikely to collide on one machine.
pub(crate) fn hash(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

/// Where generated files for a workspace live. Outside the workspace, so they
/// never end up in anyone's commit.
pub fn dir(ws: &Workspace) -> PathBuf {
    let hash = hash(ws.root.to_string_lossy().bytes());
    let name = ws.root.file_name().unwrap_or_default().to_string_lossy();
    dirs::generated().join(format!("{name}-{hash:016x}"))
}

/// The description of a workspace that servers get to read. Cargo has its own.
pub fn project_file(ws: &Workspace, lang: &Language) -> PathBuf {
    match lang.lsp_project.as_deref() {
        Some("compile_commands") => dir(ws).join("compile_commands.json"),
        Some("rust-project") if ws.engine == Engine::Cargo => ws.root.join(cargo::MANIFEST),
        _ => dir(ws).join("rust-project.json"),
    }
}

/// Writes what `lang` asks for. Returns whether anything changed.
pub fn write(ws: &Workspace, lang: &Language) -> io::Result<bool> {
    if ws.engine == Engine::Cargo && lang.lsp_project.as_deref() == Some("rust-project") {
        return Ok(false);
    }
    let (name, json) = match lang.lsp_project.as_deref() {
        Some("compile_commands") => ("compile_commands.json", compile_commands(ws)),
        Some("rust-project") => ("rust-project.json", rust_project(ws)),
        _ => return Ok(false),
    };
    let path = dir(ws).join(name);
    let text = json.to_string();
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    write_atomic(&path, text.as_bytes())?;
    Ok(true)
}

fn attr<'a>(t: &'a Target, name: &str) -> &'a [String] {
    t.attrs.get(name).map_or(&[], Vec::as_slice)
}

/// The folders, from the root, where a target looks for headers. The `public` ones
/// are for whoever uses it as well.
pub(crate) fn include_dirs(p: &Project, t: &Target, public: bool) -> Vec<String> {
    let names: &[&str] = match public {
        true => &["public_include_directories", "public_system_include_directories", "includes"],
        false => &["include_directories", "includes"],
    };
    let listed =
        names.iter().flat_map(|a| attr(t, a)).filter_map(|d| cargo::tidy(&join(&p.dir, d)));
    let mut out: Vec<String> = listed.collect();
    if public {
        // `header_namespace = ""` means headers go by their path in the package.
        if attr(t, "header_namespace").iter().any(String::is_empty) {
            out.push(p.dir.clone());
        }
        // From the package, or from the root with a `/` in front.
        out.extend(attr(t, "strip_include_prefix").iter().filter_map(
            |s| match s.strip_prefix('/') {
                Some(s) => cargo::tidy(s),
                None => cargo::tidy(&join(&p.dir, s)),
            },
        ));
    }
    out
}

/// One entry per C or C++ file, with the include paths its target would get.
pub fn compile_commands(ws: &Workspace) -> Json {
    let all: HashMap<&Label, &Target> = ws.targets().map(|(_, t)| (&t.label, t)).collect();
    let projects: HashMap<&Label, &Project> = ws.targets().map(|(p, t)| (&t.label, p)).collect();
    let mut out = Vec::new();
    for (p, t) in ws.targets() {
        let Some(lang) = ws.template(t).and_then(|t| {
            t.languages.iter().find(|l| l.lsp_project.as_deref() == Some("compile_commands"))
        }) else {
            continue;
        };
        let compiler = if lang.name == "C" { "cc" } else { "c++" };
        let mut args: Vec<String> = vec![compiler.into()];
        args.extend(lang.lsp_flags.iter().cloned());
        let mut include = |dir: &str| {
            let flag = format!("-I{}", ws.root.join(dir).display());
            if !args.contains(&flag) {
                args.push(flag);
            }
        };
        include_dirs(p, t, false).iter().for_each(|d| include(d));
        for l in reach(&all, &t.label) {
            if let (Some(p), Some(d)) = (projects.get(&l), all.get(&l)) {
                include_dirs(p, d, true).iter().for_each(|d| include(d));
            }
        }
        // Both build systems let you include by path from the root.
        include("");
        for a in ["compiler_flags", "copts", "preprocessor_flags"] {
            args.extend(attr(t, a).iter().filter(|f| !f.contains("$(")).cloned());
        }
        for s in t.sources.iter().filter(|s| !s.missing) {
            let file = ws.root.join(&p.dir).join(&s.path).display().to_string();
            let mut args = args.clone();
            args.extend(["-c".into(), file.clone()]);
            out.push(obj([
                ("directory", ws.root.display().to_string().into()),
                ("file", file.into()),
                ("arguments", args.into_iter().map(Json::Str).collect::<Vec<_>>().into()),
            ]));
        }
    }
    Json::Arr(out)
}

/// The file a Rust crate starts from, by the same rules buck2 uses.
pub(crate) fn crate_root(t: &Target) -> Option<String> {
    if let [root] = attr(t, "crate_root") {
        return Some(root.clone());
    }
    let usual = if t.kind == Kind::Library { "lib.rs" } else { "main.rs" };
    let named = format!("{}.rs", ident(&t.label.name));
    let find = |n: &str| t.sources.iter().find(|s| s.path.rsplit('/').next() == Some(n));
    let only = || if let [s] = &t.sources[..] { Some(s) } else { None };
    find(usual)
        .or_else(|| find("lib.rs"))
        .or_else(|| find(&named))
        .or_else(only)
        .map(|s| s.path.clone())
}

/// What code calls a library, where that is not up to whoever uses it.
pub(crate) fn crate_name(t: &Target) -> String {
    match attr(t, "crate") {
        [name] => name.replace('-', "_"),
        _ => ident(&t.label.name),
    }
}

pub fn rust_project(ws: &Workspace) -> Json {
    let is_rust = |t: &Target| {
        let langs = ws.template(t).map_or(&[][..], |t| &t.languages);
        langs.iter().any(|l| l.lsp_project.as_deref() == Some("rust-project"))
    };
    let crates: Vec<(&str, &Target, String)> = ws
        .targets()
        .filter(|(_, t)| is_rust(t))
        .filter_map(|(p, t)| Some((p.dir.as_str(), t, crate_root(t)?)))
        .collect();
    let ids: HashMap<String, usize> =
        crates.iter().enumerate().map(|(i, (_, t, _))| (t.label.to_string(), i)).collect();
    // Ours come first, then everything from crates.io.
    let (mut others, mut packages) = (Vec::new(), HashMap::new());
    for from in ws.registries() {
        let (entries, found) = packages::crates(ws, from, crates.len() + others.len());
        others.extend(entries);
        packages.extend(found);
    }
    let entries = crates.iter().map(|(dir, t, root)| {
        let deps = t.deps.iter().filter_map(|d| {
            let label = d.label.to_string();
            let (i, name) = match (ids.get(&label), packages.get(&label)) {
                (Some(i), _) => (*i, crate_name(crates[*i].1).into()),
                (_, Some(i)) => (*i, others[*i - crates.len()].get("display_name").clone()),
                _ => return None,
            };
            Some(obj([("crate", i.into()), ("name", name)]))
        });
        let mut cfg: Vec<Json> =
            attr(t, "features").iter().map(|f| format!("feature=\"{f}\"").into()).collect();
        cfg.push("debug_assertions".into());
        if t.kind == Kind::Test {
            cfg.push("test".into());
        }
        let edition = attr(t, "edition").first().map_or("2021", String::as_str);
        obj([
            ("display_name", t.label.name.clone().into()),
            ("root_module", ws.root.join(join(dir, root)).display().to_string().into()),
            ("edition", edition.into()),
            ("deps", deps.collect::<Vec<_>>().into()),
            ("cfg", cfg.into()),
            ("is_workspace_member", true.into()),
        ])
    });
    let mut project =
        vec![("crates".to_string(), Json::Arr(entries.chain(others.clone()).collect()))];
    if let Some(root) = sysroot(&ws.root) {
        let src = root.join("lib/rustlib/src/rust/library");
        project.push(("sysroot".into(), root.display().to_string().into()));
        if src.is_dir() {
            project.push(("sysroot_src".into(), src.display().to_string().into()));
        }
    }
    Json::Obj(project)
}

fn sysroot(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("rustc").args(["--print", "sysroot"]).current_dir(cwd).output().ok()?;
    let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    path.is_dir().then_some(path)
}
