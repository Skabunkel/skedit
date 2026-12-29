//! Command line arguments: flags anywhere, everything after `--` untouched.

pub struct Args {
    pub words: Vec<String>,
    flags: Vec<(String, Option<String>)>,
    /// After `--`.
    pub rest: Vec<String>,
}

/// Flags that take a value, by short and long name.
const VALUED: [(&str, &str); 7] = [
    ("-t", "--template"),
    ("-p", "--project"),
    ("-c", "--category"),
    ("-N", "--name"),
    ("-d", "--dep"),
    ("-F", "--features"),
    ("-E", "--engine"),
];
const SWITCHES: [(&str, &str); 11] = [
    ("-n", "--dry-run"),
    ("-f", "--force"),
    ("-h", "--help"),
    ("-y", "--yes"),
    ("-V", "--version"),
    ("", "--delete"),
    ("", "--check"),
    ("", "--fix"),
    ("", "--all"),
    ("", "--empty"),
    ("", "--no-default-features"),
];

impl Args {
    pub fn parse(mut raw: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut out = Args { words: vec![], flags: vec![], rest: vec![] };
        while let Some(a) = raw.next() {
            if a == "--" {
                out.rest.extend(raw);
                break;
            }
            if !a.starts_with('-') || a == "-" {
                out.words.push(a);
                continue;
            }
            let (name, inline) = match a.split_once('=') {
                Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
                _ => (a.clone(), None),
            };
            let long = |list: &[(&str, &str)]| {
                list.iter().find(|(s, l)| *l == name || *s == name).map(|(_, l)| l.to_string())
            };
            if let Some(l) = long(&VALUED) {
                let value = inline.or_else(|| raw.next());
                out.flags.push((l, Some(value.ok_or(format!("{name} needs a value"))?)));
            } else if let Some(l) = long(&SWITCHES).filter(|_| inline.is_none()) {
                out.flags.push((l, None));
            } else {
                return Err(format!("unknown option {a}. See ske --help"));
            }
        }
        Ok(out)
    }

    pub fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.flags.iter().rev().find(|(n, _)| n == name)?.1.as_deref()
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.flags.iter().filter(move |(n, _)| n == name).filter_map(|(_, v)| v.as_deref())
    }
}
