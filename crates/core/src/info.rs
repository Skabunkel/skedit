//! What a package from elsewhere has to offer: where it lives, and its features.
//!
//! The registry knows the names of features and nothing else. What they are for
//! is in comments in the package's own list, if its authors were kind.

use crate::packages::Runner;
use crate::template::{Packages, fill};
use crate::{dirs, glob};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::{env, fs};

type Res<T> = Result<T, String>;

/// The feature that is on unless someone says it should not be.
pub const DEFAULT: &str = "default";

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Feature {
    pub name: String,
    /// What its authors say about it. Often nothing.
    pub about: String,
    /// What it turns on: other features, `dep:name` and `name/feature`.
    pub needs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub version: String,
    pub about: String,
    pub license: String,
    pub links: Vec<Link>,
    pub features: Vec<Feature>,
}

/// Asks about a package. Without a version, the newest. Takes as long as the
/// network does.
pub fn ask(from: &Packages, root: &Path, name: &str, version: &str) -> Res<Info> {
    for part in [name, version] {
        if part.starts_with('-') || part.contains(char::is_whitespace) {
            return Err(format!("\"{part}\" will not do here"));
        }
    }
    let package = if version.is_empty() { name.to_string() } else { format!("{name}@{version}") };
    // The folder is not there before the first package is.
    let dir = Some(root.join(&from.dir)).filter(|d| d.is_dir());
    let stop = AtomicBool::new(false);
    let mut runner = Runner { dir: dir.as_deref().unwrap_or(root), stop: &stop, say: &mut |_| {} };
    let vars = [("package", package.as_str()), ("name", name), ("version", version)];
    let mut info = read(&runner.run(&from.info, &vars, true)?);
    if info.name.is_empty() {
        info.name = name.into();
    }
    let file = source(from, &info.name, &info.version);
    let said = file.and_then(|f| fs::read_to_string(f).ok()).map(|t| comments(&t));
    for f in &mut info.features {
        if let Some(about) = said.as_ref().and_then(|s| s.get(&f.name)) {
            f.about.clone_from(about);
        }
    }
    info.features.sort_by_key(Feature::is_plumbing);
    Ok(info)
}

/// The manifest of a package, as its author wrote it. Only when it is here already.
pub fn source(from: &Packages, name: &str, version: &str) -> Option<PathBuf> {
    let vars = [("name", name), ("version", version)];
    from.described_in.iter().find_map(|p| find(&fill(p, &vars)))
}

/// Makes a link out of what a package says about itself. Only for the web: what
/// is in there is not ours.
pub(crate) fn link(key: &str, url: &str) -> Option<Link> {
    let web = url.starts_with("https://") || url.starts_with("http://");
    let label = match key {
        "repository" => "Repository",
        "documentation" => "Documentation",
        "homepage" => "Homepage",
        other => other,
    };
    (web && !url.contains(char::is_whitespace))
        .then(|| Link { label: label.into(), url: url.into() })
}

/// Reads what `cargo info` prints.
fn read(text: &str) -> Info {
    let mut info = Info::default();
    let mut lines = text.lines();
    // The name, and `#words` after it.
    info.name = lines.next().and_then(|l| l.split(' ').next()).unwrap_or_default().into();
    let (mut about, mut section) = (Vec::new(), "");
    for l in lines {
        let entry = l.split_once(':').filter(|(k, _)| !k.contains(' '));
        match entry {
            // Before the version comes the description, colons and all.
            Some(("version", v)) if section.is_empty() => {
                section = "facts";
                info.version = v.split_whitespace().next().unwrap_or_default().into();
            }
            _ if section.is_empty() => about.push(l.trim()),
            Some((k, "")) if !l.starts_with(' ') => section = k,
            Some(("license", v)) if section == "facts" => info.license = v.trim().into(),
            Some((k, v)) if section == "facts" => info.links.extend(link(k, v.trim())),
            _ if section == "features" => info.features.extend(feature(l)),
            _ => {}
        }
    }
    info.about = about.join(" ").trim().into();
    info.features.sort_by_key(|f| f.name != DEFAULT);
    // The code first. That is what people look for.
    info.links.sort_by_key(|l| l.label != "Repository");
    info
}

/// ` +default      = [std, dep:libc]`
fn feature(line: &str) -> Option<Feature> {
    let (name, needs) = line.split_once(" = [")?;
    let name = name.trim_start_matches([' ', '+']).trim_end();
    // Not for people outside the package, by agreement.
    if name.is_empty() || name.starts_with('_') {
        return None;
    }
    let needs = needs.trim_end().trim_end_matches(']').split(", ");
    let needs = needs.filter(|n| !n.is_empty()).map(String::from).collect();
    Some(Feature { name: name.into(), about: String::new(), needs })
}

/// The comments on features in a `Cargo.toml`: those right above one, or behind it.
fn comments(toml: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let (mut inside, mut open) = (false, false);
    let mut above: Vec<&str> = Vec::new();
    for l in toml.lines().map(str::trim) {
        if open {
            // Further down in a list of what it turns on.
            open = !l.split('#').next().unwrap_or_default().contains(']');
            continue;
        }
        if l.starts_with('[') {
            inside = l.split('#').next().unwrap_or_default().trim() == "[features]";
            above.clear();
        } else if !inside || l.is_empty() {
            above.clear();
        } else if let Some(c) = l.strip_prefix('#') {
            // `#!` is a heading for the ones that follow, not about one of them.
            match c.strip_prefix('!') {
                Some(_) => above.clear(),
                None => above.push(c.trim_start_matches('#').trim()),
            }
        } else if let Some((key, value)) = l.split_once('=') {
            let (list, behind) = value.split_once('#').unwrap_or((value, ""));
            open = list.contains('[') && !list.contains(']');
            let name = key.trim().trim_matches(['"', '\'']).to_string();
            let mut said = prose(&above);
            if said.is_empty() && !open {
                said = prose(&[behind.trim()]);
            }
            if !said.is_empty() {
                out.insert(name, said);
            }
            above.clear();
        }
    }
    out
}

/// Comment lines as text. Empty when they are something else.
fn prose(lines: &[&str]) -> String {
    // A feature that was taken out, or a heading.
    let code = |l: &&str| l.split_once('=').is_some_and(|(_, v)| v.trim().starts_with('['));
    if lines.iter().any(code) || matches!(lines, [one] if one.ends_with(':')) {
        return String::new();
    }
    let mut out = String::new();
    for l in lines {
        match l.is_empty() {
            true if !out.is_empty() && !out.ends_with('\n') => out.push('\n'),
            true => {}
            false => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str(l);
            }
        }
    }
    // Lines of only dashes or the like say nothing.
    if out.contains(char::is_alphanumeric) { out.trim().into() } else { String::new() }
}

/// The first file at a path that can start with `~` or `$VARIABLE`, and have `*`
/// for the name of a folder.
fn find(pattern: &str) -> Option<PathBuf> {
    let (first, rest) = pattern.split_once('/')?;
    let start = match (first, first.strip_prefix('$')) {
        ("~", _) => dirs::home()?,
        (_, Some(name)) => env::var_os(name).filter(|v| !v.is_empty())?.into(),
        _ => PathBuf::from(format!("{first}/")),
    };
    fn go(at: PathBuf, rest: &[&str]) -> Option<PathBuf> {
        let Some((part, rest)) = rest.split_first() else { return at.is_file().then_some(at) };
        if !part.contains('*') {
            return go(at.join(part), rest);
        }
        let all = fs::read_dir(at).ok()?.flatten();
        let mut fits: Vec<PathBuf> = all
            .filter(|e| glob::matches(part, &e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        fits.sort();
        fits.into_iter().find_map(|p| go(p, rest))
    }
    go(start, &rest.split('/').collect::<Vec<_>>())
}

impl Info {
    pub fn feature(&self, name: &str) -> Option<&Feature> {
        self.features.iter().find(|f| f.name == name)
    }

    /// Everything that is on when these are, and which of them did that.
    pub fn turned_on<'a>(&'a self, by: &'a [String]) -> HashMap<&'a str, &'a str> {
        let known: HashMap<&str, &Feature> =
            self.features.iter().map(|f| (f.name.as_str(), f)).collect();
        let mut out: HashMap<&str, &str> = HashMap::new();
        for first in by {
            let mut left = vec![first.as_str()];
            let mut seen = HashSet::new();
            while let Some(n) = left.pop() {
                let Some(f) = known.get(n).filter(|_| seen.insert(n)) else { continue };
                if n != first {
                    out.entry(n).or_insert(first);
                }
                left.extend(f.needs.iter().map(String::as_str));
            }
        }
        for name in by {
            out.insert(name, name);
        }
        out
    }
}

impl Feature {
    /// Only there because a package it can use became a feature by itself. Few
    /// people want these, and there are many.
    pub fn is_plumbing(&self) -> bool {
        self.about.is_empty()
            && self.needs.iter().any(|n| n.strip_prefix("dep:") == Some(&self.name))
    }

    /// What it does as far as anyone can tell without asking its authors.
    pub fn effect(&self, info: &Info) -> String {
        let (own, others): (Vec<&str>, Vec<&str>) =
            self.needs.iter().map(String::as_str).partition(|n| info.feature(n).is_some());
        let mut uses: Vec<&str> = Vec::new();
        for o in others {
            // `dep:x`, `x/feature` and `x?/feature`, which waits for something else to need x.
            let (name, sure) = match (o.strip_prefix("dep:"), o.split_once('/')) {
                (Some(n), _) => (n, true),
                (_, Some((n, _))) => (n.trim_end_matches('?'), !n.ends_with('?')),
                _ => (o, true),
            };
            if sure && !uses.contains(&name) && !name.starts_with('_') {
                uses.push(name);
            }
        }
        let part = |verb: &str, all: &[&str]| match all {
            [] => None,
            all => Some(format!("{verb} {}", all.join(", "))),
        };
        [part("turns on", &own), part("uses", &uses)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINTED: &str = "\
tokio #io #async
An event-driven platform: for writing
applications.
version: 1.40.0 (latest 1.55.0)
license: MIT
rust-version: 1.85
documentation: https://docs.rs/tokio/1.40.0
homepage: javascript:alert(1)
repository: https://github.com/tokio-rs/tokio
crates.io: https://crates.io/crates/tokio/1.40.0
features:
 +default = [rt]
  full    = [fs, rt, net]
  fs      = []
  rt      = []
  net     = [dep:libc, mio/net, mio/os-ext, log?/std]
  __priv  = []
  1725 deactivated features
dependencies:
 +bytes = [1]
";

    fn sample() -> Info {
        read(PRINTED)
    }

    #[test]
    fn what_cargo_prints_is_read() {
        let i = sample();
        assert_eq!((&*i.name, &*i.version, &*i.license), ("tokio", "1.40.0", "MIT"));
        assert_eq!(i.about, "An event-driven platform: for writing applications.");
        let links: Vec<&str> = i.links.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(links, ["Repository", "Documentation", "crates.io"]);
        let names: Vec<&str> = i.features.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["default", "full", "fs", "rt", "net"]);
        assert_eq!(i.features[1].needs, ["fs", "rt", "net"]);
        assert_eq!(read(""), Info::default());
    }

    #[test]
    fn features_turn_on_others() {
        let i = sample();
        let by = ["default".to_string(), "full".into()];
        let on = i.turned_on(&by);
        assert_eq!(on["rt"], "default");
        assert_eq!((on["net"], on["full"], on.len()), ("full", "full", 5));
        assert_eq!(i.features[4].effect(&i), "uses libc, mio");
        assert_eq!(i.features[1].effect(&i), "turns on fs, rt, net");
        assert_eq!(i.features[2].effect(&i), "");
        assert!(!i.features[4].is_plumbing());
        let libc = Feature {
            name: "libc".into(),
            needs: vec!["dep:libc".into()],
            ..i.features[2].clone()
        };
        assert!(libc.is_plumbing());
        // Circles are allowed.
        let round = read("a\nversion: 1\nfeatures:\n x = [y]\n y = [x]\n");
        assert_eq!(round.turned_on(&["x".into()]).len(), 2);
    }

    #[test]
    fn comments_say_what_features_do() {
        let c = comments(
            r##"
# about = the package
[package]
name = "x"

[features]
# Meta-features:
default = ["std"]

#! ### Sources
## Everything, except `y`.
## See
##
##   https://x.org
full = [
  "std", # not this
  "net",
]
net = [] # sockets
# old = ["net"]
std = []

# Far away.

rt = []
"quoted" = []
[dependencies]
# Not a feature
serde = "1"
"##,
        );
        assert_eq!(c["full"], "Everything, except `y`. See\nhttps://x.org");
        assert_eq!(c["net"], "sockets");
        assert_eq!(c.len(), 2, "{c:?}");
    }

    #[test]
    fn files_are_found_through_stars() {
        let dir = env::temp_dir().join(format!("skedit-info-{}", std::process::id()));
        fs::create_dir_all(dir.join("src/b/x-1")).unwrap();
        fs::create_dir_all(dir.join("src/a")).unwrap();
        fs::write(dir.join("src/b/x-1/list"), "").unwrap();
        let at = |p: &str| find(&format!("{}/{p}", dir.display()));
        assert_eq!(at("src/*/x-1/list"), Some(dir.join("src/b/x-1/list")));
        assert_eq!(at("src/*/x-2/list"), None);
        assert_eq!(find("$SKEDIT_NO_SUCH_VARIABLE/x"), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
