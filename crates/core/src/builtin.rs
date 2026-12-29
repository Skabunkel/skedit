//! The templates skedit ships with, baked into the binary.
//!
//! They are copied to the user's config folder on first run, where they can be
//! read and changed like any other template.

use crate::share::SOURCE;
use crate::workspace::slashed;
use crate::{dirs, export};
use std::path::{Path, PathBuf};
use std::{fs, io};

macro_rules! bundle {
    ($($path:literal,)*) => {
        &[$(($path, include_str!(concat!("../../../templates/", $path))),)*]
    };
}

const FILES: &[(&str, &str)] = bundle![
    "lang_templates/common/markdown.syntax.star",
    "lang_templates/common/python.syntax.star",
    "lang_templates/common/shell.syntax.star",
    "lang_templates/common/starlark.syntax.star",
    "lang_templates/common/template.star",
    "proj_templates/c/c.syntax.star",
    "proj_templates/c/files/header.h",
    "proj_templates/c/projects/binary/BUCK",
    "proj_templates/c/projects/binary/src/main.c",
    "proj_templates/c/projects/library/BUCK",
    "proj_templates/c/projects/library/include/{{name}}/{{ident}}.h",
    "proj_templates/c/projects/library/src/{{ident}}.c",
    "proj_templates/c/projects/test/BUCK",
    "proj_templates/c/projects/test/tests/{{ident}}.c",
    "proj_templates/c/template.star",
    "proj_templates/cpp/cpp.syntax.star",
    "proj_templates/cpp/files/header.hpp",
    "proj_templates/cpp/projects/binary/BUCK",
    "proj_templates/cpp/projects/binary/src/main.cpp",
    "proj_templates/cpp/projects/library/BUCK",
    "proj_templates/cpp/projects/library/include/{{name}}/{{ident}}.hpp",
    "proj_templates/cpp/projects/library/src/{{ident}}.cpp",
    "proj_templates/cpp/projects/test/BUCK",
    "proj_templates/cpp/projects/test/tests/{{ident}}.cpp",
    "proj_templates/cpp/template.star",
    "proj_templates/rust/packages/.gitignore",
    "proj_templates/rust/packages/Cargo.toml",
    "proj_templates/rust/packages/reindeer.toml",
    "proj_templates/rust/packages/top/main.rs",
    "proj_templates/rust/projects/binary/BUCK",
    "proj_templates/rust/projects/binary/src/main.rs",
    "proj_templates/rust/projects/cargo-binary/Cargo.toml",
    "proj_templates/rust/projects/cargo-binary/src/main.rs",
    "proj_templates/rust/projects/cargo-library/Cargo.toml",
    "proj_templates/rust/projects/cargo-library/src/lib.rs",
    "proj_templates/rust/projects/cargo-test/tests/{{ident}}.rs",
    "proj_templates/rust/projects/library/BUCK",
    "proj_templates/rust/projects/library/src/lib.rs",
    "proj_templates/rust/projects/test/BUCK",
    "proj_templates/rust/projects/test/tests/{{ident}}.rs",
    "proj_templates/rust/rust.syntax.star",
    "proj_templates/rust/template.star",
];

/// Writes bundled templates of one kind (`proj_templates` or `lang_templates`)
/// to disk, or just the one called `only`. Returns the names written.
pub fn install(kind: &str, only: Option<&str>) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for (path, text) in FILES {
        let mut parts = path.splitn(3, '/');
        let (Some(k), Some(name)) = (parts.next(), parts.next()) else { continue };
        if k != kind || only.is_some_and(|o| o != name) {
            continue;
        }
        let to = dirs::config().join(path);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(to, text)?;
        if names.last().is_none_or(|n| n != name) {
            names.push(name.to_string());
        }
    }
    for name in &names {
        let dir = dirs::config().join(kind).join(name);
        fs::write(dir.join(MARK), format!("{:016x}\n", print_of(&dir)))?;
    }
    Ok(names)
}

/// Says what a template looked like when we put it there.
pub const MARK: &str = ".installed";

/// What was put there before there were marks: Rust, C, C++ and the common languages.
const UNMARKED: [&str; 4] =
    ["e9b061386ad0de21", "be8363a34c4c6877", "8ebddac365056ee4", "3dd878e509378e85"];

/// A fingerprint of everything in a template.
pub fn print_of(dir: &Path) -> u64 {
    fn go(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { go(&p, out) } else { out.push(p) }
        }
    }
    let mut files = Vec::new();
    go(dir, &mut files);
    files.retain(|f| *f != dir.join(MARK) && *f != dir.join(SOURCE));
    files.sort();
    let bytes = files.iter().flat_map(|f| {
        let mut b = slashed(f.strip_prefix(dir).unwrap_or(f)).into_bytes();
        b.push(0);
        b.extend(fs::read(f).unwrap_or_default());
        b
    });
    export::hash(bytes)
}

/// Whether a template is still the way it came with skedit.
pub fn is_untouched(dir: &Path) -> bool {
    fs::read_to_string(dir.join(MARK)).is_ok_and(|m| m.trim() == format!("{:016x}", print_of(dir)))
}

/// Brings installed templates up to date with this version of skedit. Ones that
/// were changed since we put them there are left alone.
pub fn refresh(kind: &str) -> io::Result<()> {
    let mut names: Vec<&str> = FILES
        .iter()
        .filter_map(|(p, _)| p.strip_prefix(kind)?.strip_prefix('/')?.split('/').next())
        .collect();
    names.dedup();
    for name in names {
        let dir = dirs::config().join(kind).join(name);
        let ours = |f: &&(&str, &str)| f.0.starts_with(&format!("{kind}/{name}/"));
        let same = FILES.iter().filter(ours).all(|(path, text)| {
            fs::read(dirs::config().join(path)).is_ok_and(|b| b == text.as_bytes())
        });
        if same || !dir.is_dir() {
            continue;
        }
        let now = format!("{:016x}", print_of(&dir));
        let untouched = match fs::read_to_string(dir.join(MARK)) {
            Ok(mark) => mark.trim() == now,
            Err(_) => UNMARKED.contains(&now.as_str()),
        };
        if untouched {
            fs::remove_dir_all(&dir)?;
            install(kind, Some(name))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::Template;

    #[test]
    fn bundled_manifests_are_clean() {
        for (path, text) in FILES.iter().filter(|(p, _)| p.ends_with("template.star")) {
            let t = Template::parse(text).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(t.warnings.is_empty(), "{path}: {:?}", t.warnings);
        }
    }

    #[test]
    fn nothing_was_left_out() {
        fn count(dir: &std::path::Path) -> usize {
            let entries = fs::read_dir(dir).unwrap().flatten();
            entries.map(|e| if e.path().is_dir() { count(&e.path()) } else { 1 }).sum()
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
        assert_eq!(count(dir.as_ref()), FILES.len(), "templates/ and FILES disagree");
    }
}
