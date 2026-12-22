//! The templates skedit ships with, baked into the binary.
//!
//! They are copied to the user's config folder on first run, where they can be
//! read and changed like any other template.

use crate::dirs;
use std::{fs, io};

macro_rules! bundle {
    ($($path:literal,)*) => {
        &[$(($path, include_str!(concat!("../../../templates/", $path))),)*]
    };
}

const FILES: &[(&str, &str)] = bundle![
    "lang_templates/common/template.star",
    "proj_templates/c/files/header.h",
    "proj_templates/c/projects/binary/BUCK",
    "proj_templates/c/projects/binary/src/main.c",
    "proj_templates/c/projects/library/BUCK",
    "proj_templates/c/projects/library/include/{{name}}/{{ident}}.h",
    "proj_templates/c/projects/library/src/{{ident}}.c",
    "proj_templates/c/projects/test/BUCK",
    "proj_templates/c/projects/test/tests/{{ident}}.c",
    "proj_templates/c/template.star",
    "proj_templates/cpp/files/header.hpp",
    "proj_templates/cpp/projects/binary/BUCK",
    "proj_templates/cpp/projects/binary/src/main.cpp",
    "proj_templates/cpp/projects/library/BUCK",
    "proj_templates/cpp/projects/library/include/{{name}}/{{ident}}.hpp",
    "proj_templates/cpp/projects/library/src/{{ident}}.cpp",
    "proj_templates/cpp/projects/test/BUCK",
    "proj_templates/cpp/projects/test/tests/{{ident}}.cpp",
    "proj_templates/cpp/template.star",
    "proj_templates/rust/projects/binary/BUCK",
    "proj_templates/rust/projects/binary/src/main.rs",
    "proj_templates/rust/projects/library/BUCK",
    "proj_templates/rust/projects/library/src/lib.rs",
    "proj_templates/rust/projects/test/BUCK",
    "proj_templates/rust/projects/test/tests/{{ident}}.rs",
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
    Ok(names)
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
