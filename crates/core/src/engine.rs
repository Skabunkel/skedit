//! The differences between buck2, Bazel and Cargo, all in one spot.

use crate::cargo;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Buck2,
    Bazel,
    /// Plain Rust, where the build files are for Cargo.
    Cargo,
}

impl Engine {
    /// Looks only at `dir` itself.
    pub fn at(dir: &Path) -> Option<Engine> {
        let has = |names: &[&str]| names.iter().any(|n| dir.join(n).is_file());
        if has(&[".buckconfig", ".buckroot"]) {
            Some(Engine::Buck2)
        } else if has(&["MODULE.bazel", "WORKSPACE.bazel", "WORKSPACE"]) {
            Some(Engine::Bazel)
        } else if has(&[cargo::MANIFEST]) {
            Some(Engine::Cargo)
        } else {
            None
        }
    }

    pub fn is_installed(self) -> bool {
        on_path(self.name())
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::Buck2 => "buck2",
            Engine::Bazel => "bazel",
            Engine::Cargo => "cargo",
        }
    }

    pub fn from_name(name: &str) -> Option<Engine> {
        match name {
            "buck2" | "buck" => Some(Engine::Buck2),
            "bazel" => Some(Engine::Bazel),
            "cargo" => Some(Engine::Cargo),
            _ => None,
        }
    }

    pub fn default_build_files(self) -> Vec<String> {
        let names: &[&str] = match self {
            Engine::Buck2 => &["BUCK.v2", "BUCK", "TARGETS.v2", "TARGETS"],
            Engine::Bazel => &["BUILD.bazel", "BUILD"],
            Engine::Cargo => &[cargo::MANIFEST],
        };
        names.iter().map(|s| s.to_string()).collect()
    }

    /// What to call a build file we create.
    pub fn new_build_file(self) -> &'static str {
        match self {
            Engine::Buck2 => "BUCK",
            Engine::Bazel => "BUILD.bazel",
            Engine::Cargo => cargo::MANIFEST,
        }
    }

    pub fn public(self) -> &'static str {
        match self {
            // Cargo lets everyone in a workspace use everything.
            Engine::Buck2 | Engine::Cargo => "PUBLIC",
            Engine::Bazel => "//visibility:public",
        }
    }

    /// The visibility entry that lets one package in.
    pub fn visible_to(self, package: &str) -> String {
        match self {
            Engine::Buck2 | Engine::Cargo => format!("//{package}:"),
            Engine::Bazel => format!("//{package}:__pkg__"),
        }
    }

    /// Does visibility entry `v` let `package` in?
    pub fn lets_in(self, v: &str, package: &str) -> bool {
        if v == self.public() {
            return true;
        }
        let Some((_, rest)) = v.split_once("//") else { return false };
        let below = |base: &str| {
            let base = base.trim_end_matches('/');
            base.is_empty()
                || package == base
                || package.strip_prefix(base).is_some_and(|r| r.starts_with('/'))
        };
        if let Some(base) = rest.strip_suffix("...") {
            return below(base);
        }
        match rest.split_once(':') {
            Some((base, "__subpackages__")) => below(base),
            Some((base, "" | "__pkg__")) => package == base,
            _ => false,
        }
    }
}

/// The parts of `.buckconfig` we need: `[section]` and `key = value`.
#[derive(Clone, Debug, Default)]
pub struct BuckConfig(BTreeMap<(String, String), String>);

impl BuckConfig {
    pub fn load(root: &Path) -> Self {
        fs::read_to_string(root.join(".buckconfig")).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn parse(text: &str) -> Self {
        let mut map = BTreeMap::new();
        let mut section = String::new();
        let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
        for line in joined.lines() {
            let line = line.trim();
            if line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = s.trim().to_string();
            } else if let Some((k, v)) = line.split_once('=') {
                map.insert((section.clone(), k.trim().to_string()), v.trim().to_string());
            }
        }
        BuckConfig(map)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.0.get(&(section.to_string(), key.to_string())).map(String::as_str)
    }

    fn list(&self, section: &str, key: &str) -> Vec<String> {
        let split = self.get(section, key).unwrap_or("").split(',');
        split.map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
    }

    pub fn build_files(&self) -> Option<Vec<String>> {
        let mut names = self.list("buildfile", "name_v2");
        for name in self.list("buildfile", "name") {
            names.push(format!("{name}.v2"));
            names.push(name);
        }
        (!names.is_empty()).then_some(names)
    }

    pub fn ignored(&self) -> Vec<String> {
        self.list("project", "ignore")
    }

    /// Cell name to directory, relative to the root.
    pub fn cells(&self) -> Vec<(String, String)> {
        let of = |section: &str| {
            let hits = self.0.iter().filter(|((s, _), _)| s == section);
            hits.map(|((_, k), v)| (k.clone(), v.trim_start_matches("./").to_string()))
                .collect::<Vec<_>>()
        };
        let cells = of("cells");
        if cells.is_empty() { of("repositories") } else { cells }
    }
}

/// The nearest folder, going up from `dir`, that is the root of a build.
///
/// Where a workspace works with both, Cargo steps in on computers that do not
/// have the other one.
pub fn find_root(dir: &Path) -> Option<(PathBuf, Engine)> {
    let mut all = dir.ancestors().filter_map(|d| Engine::at(d).map(|e| (d.to_path_buf(), e)));
    let main = all.find(|(_, e)| *e != Engine::Cargo);
    let plain = || cargo::root(dir).map(|d| (d, Engine::Cargo));
    match main {
        Some((_, e)) if !e.is_installed() => plain().or(main),
        Some(_) => main,
        None => plain(),
    }
}

pub(crate) fn on_path(program: &str) -> bool {
    let names = [program.to_string(), format!("{program}{}", env::consts::EXE_SUFFIX)];
    let dirs = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&dirs).any(|d| names.iter().any(|n| d.join(n).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility() {
        let b = Engine::Buck2;
        assert!(b.lets_in("PUBLIC", "x"));
        assert!(b.lets_in("//apps/...", "apps/a"));
        assert!(b.lets_in("//...", "apps/a"));
        assert!(b.lets_in("//apps/a:", "apps/a"));
        assert!(!b.lets_in("//apps/a:", "apps/ab"));
        assert!(!b.lets_in("//apps/...", "apps2"));
        assert!(Engine::Bazel.lets_in("//apps:__subpackages__", "apps/a"));
        assert!(!Engine::Bazel.lets_in("//apps:__pkg__", "apps/a"));
    }

    #[test]
    fn buckconfig() {
        let c = BuckConfig::parse(
            "[cells]\n root = .\n tc = ./tools\n[project]\nignore = a, \\\n  b\n",
        );
        assert_eq!(c.cells(), [("root".into(), ".".into()), ("tc".into(), "tools".into())]);
        assert_eq!(c.ignored(), ["a", "b"]);
        assert_eq!(c.build_files(), None);
    }
}
