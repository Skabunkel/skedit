//! Recently opened workspaces: one `<name> <path> <epoch>` per line.

use crate::dirs;
use crate::ops::write_atomic;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub struct Recent {
    pub name: String,
    pub path: PathBuf,
    /// Seconds since 1970.
    pub opened: u64,
}

const KEEP: usize = 30;

// Spaces separate fields, so spaces inside them are written as %20.
fn escape(s: &str) -> String {
    s.replace('%', "%25").replace(' ', "%20").replace('\n', "%0A")
}

fn unescape(s: &str) -> String {
    s.replace("%0A", "\n").replace("%20", " ").replace("%25", "%")
}

fn parse(text: &str) -> Vec<Recent> {
    let line = |l: &str| {
        let mut f = l.split(' ');
        let (name, path, opened) = (f.next()?, f.next()?, f.next()?);
        Some(Recent {
            name: unescape(name),
            // Older versions wrote them down the long way.
            path: dirs::plain(unescape(path).as_ref()),
            opened: opened.trim().parse().ok()?,
        })
    };
    let mut out: Vec<Recent> = text.lines().filter_map(line).collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.opened));
    out
}

fn print(all: &[Recent]) -> String {
    let line = |r: &Recent| {
        format!("{} {} {}\n", escape(&r.name), escape(&r.path.to_string_lossy()), r.opened)
    };
    all.iter().map(line).collect()
}

/// Most recent first.
pub fn list() -> Vec<Recent> {
    parse(&fs::read_to_string(dirs::recent_file()).unwrap_or_default())
}

/// Puts `path` at the top.
pub fn remember(path: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let name = path.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
    let mut all = list();
    all.retain(|r| r.path != path);
    all.insert(0, Recent { name, path: path.into(), opened: now });
    all.truncate(KEEP);
    // Losing this list is not worth bothering anyone about.
    let _ = write_atomic(&dirs::recent_file(), print(&all).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let all = vec![
            Recent { name: "my app".into(), path: "/a b/100%20".into(), opened: 9 },
            Recent { name: "x".into(), path: "/x".into(), opened: 5 },
        ];
        assert_eq!(parse(&print(&all)), all);
        assert_eq!(print(&all[1..]), "x /x 5\n");
        assert!(parse("junk\n\nalso junk x").is_empty());
        assert_eq!(parse(r"a \\?\C:\a 1")[0].path, Path::new(r"C:\a"));
    }
}
