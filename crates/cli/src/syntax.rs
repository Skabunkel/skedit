//! `ske syntax`: for people who write syntax files.

use crate::{Ctx, Res};
use skedit_core::highlight::{By, Highlighter, State};
use skedit_core::links::Shelf;
use skedit_core::names::{self, Id, Names};
use skedit_core::syntax::Syntax;
use skedit_core::template::Language;
use skedit_core::workspace::Workspace;
use skedit_core::{dirs, examples};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

fn read(path: &Path) -> Res<String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text.replace("\r\n", "\n"))
}

/// Every file below a folder, or the file itself.
fn files(path: &Path, out: &mut Vec<PathBuf>) {
    if !path.is_dir() {
        return out.push(path.to_path_buf());
    }
    let mut all: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().collect();
    all.sort_by_key(|e| e.path());
    all.iter().for_each(|e| files(&e.path(), out));
}

fn who(s: &Syntax, by: By) -> String {
    let rule = |n: u16| {
        let r = &s.rules[n as usize];
        match r.line {
            0 => r.name.clone(),
            line => format!("{}, line {line}", r.name),
        }
    };
    match by {
        By::Rule(n) => rule(n),
        By::Region(n) => format!("in {}", rule(n)),
        By::Words => "words".into(),
        By::Identifier => "identifier".into(),
        By::Nothing => String::new(),
    }
}

impl Ctx {
    fn language(&self, path: &Path) -> Res<Language> {
        let ws = Workspace::open(path.parent().unwrap_or(path), self.templates.clone());
        let l = ws.language(path).cloned();
        l.ok_or_else(|| format!("no template knows files like {}", path.display()))
    }

    pub fn syntax(&self, words: &[&str]) -> Res {
        match words {
            ["show", file] => self.show_tokens(&self.path(file)),
            ["test", paths @ ..] if !paths.is_empty() => self.examples(paths),
            ["names", file] => self.names(&self.path(file)),
            ["graph", name] => self.name_graph(name),
            _ => Err("see ske --help for what syntax can do".into()),
        }
    }

    fn show_tokens(&self, path: &Path) -> Res {
        let (text, l) = (read(path)?, self.language(path)?);
        say!("{}, by {}", l.name, l.syntax_file.as_deref().unwrap_or("switches in template.star"));
        let h = Highlighter::new(&l.syntax).with(&self.templates);
        let mut state = State::default();
        for (n, line) in text.lines().enumerate() {
            let mut all = Vec::new();
            state = h.tokens(state, line, &mut all);
            for t in all {
                let what = &line[t.range.clone()];
                if what.trim().is_empty() {
                    continue;
                }
                let place = format!("{}:{}", n + 1, t.range.start + 1);
                // The rules of another language have other numbers.
                let by = if t.foreign { "another language".into() } else { who(h.syntax(), t.by) };
                let row = format!("{place:<8} {:<9} {what:<24} {by}", t.class.name());
                say!("{}", row.trim_end());
            }
        }
        match h.gave_up() {
            true => Err("the rules take too long on this file, so skedit gives up on it".into()),
            false => Ok(()),
        }
    }

    fn examples(&self, paths: &[&str]) -> Res {
        let mut all = Vec::new();
        paths.iter().for_each(|p| files(&self.path(p), &mut all));
        let (mut good, mut bad) = (0, 0);
        for path in all {
            let Ok(l) = self.language(&path) else { continue };
            let Ok(text) = read(&path) else { continue };
            let h = Highlighter::new(&l.syntax).with(&self.templates);
            let (right, wrong) = examples::check(&h, &text);
            good += right;
            bad += wrong.len();
            wrong.iter().for_each(|(n, e)| say!("{}:{n}: {e}", dirs::shorten(&path)));
        }
        match (good, bad) {
            (0, 0) => Err("no expectations there. They look like `//  ^^^ keyword`".into()),
            (_, 0) => {
                say!("{good} right");
                Ok(())
            }
            _ => Err(format!("{bad} wrong, {good} right")),
        }
    }

    fn names(&self, path: &Path) -> Res {
        let l = self.language(path)?;
        let o = names::read(&read(path)?, &l, &self.templates);
        if !l.syntax.has_names() {
            return Err(format!("the syntax of {} says nothing about names", l.name));
        }
        let mut order: Vec<_> = o.defs.iter().collect();
        order.sort_by_key(|d| d.at.start);
        for d in order {
            let deep = std::iter::successors(d.parent, |p| o.defs[*p as usize].parent).count();
            let private = if d.public { "" } else { "  (private)" };
            say!("{:>5}  {}{} {}{private}", d.line + 1, "  ".repeat(deep), d.kind, o.name(d));
        }
        if o.links.is_empty() {
            return Ok(());
        }
        let ws = Workspace::open(path.parent().unwrap_or(path), self.templates.clone());
        let shelf = Shelf::of(&ws);
        say!("\nLinks to");
        for x in &o.links {
            let file = shelf.file(&ws, path, &l, &o, x).map(|p| ws.relative(&p));
            let of: Vec<_> =
                shelf.targets(&ws, path, &l, &o, x).iter().map(|l| l.to_string()).collect();
            let of = if of.is_empty() { String::new() } else { format!("  ({})", of.join(", ")) };
            let to = match (file, of.is_empty()) {
                (Some(f), _) => format!("  {f}"),
                (None, true) => "  nothing here".into(),
                (None, false) => String::new(),
            };
            say!("{:>5}  {}{to}{of}", x.line + 1, x.text);
        }
        Ok(())
    }

    fn name_graph(&self, name: &str) -> Res {
        let ws = self.workspace()?;
        let all = Names::of(&ws, &Names::default());
        let place = |id: Id| {
            let (e, d) = all.def(id);
            format!("{} {}  {}:{}", d.kind, e.outline.name(d), ws.relative(&e.path), d.line + 1)
        };
        let ids = all.called(name);
        if ids.is_empty() {
            let n: usize = all.files.iter().map(|f| f.outline.defs.len()).sum();
            return Err(format!("none of the {n} names in {} files is {name}", all.files.len()));
        }
        for id in ids {
            say!("{}", place(*id));
            for to in all.uses(Some(&ws), *id) {
                say!("  uses     {}", place(to));
            }
            // Many uses in one definition are one line here.
            let mut by: BTreeMap<String, usize> = BTreeMap::new();
            for (f, u) in all.users(Some(&ws), *id) {
                let from = match u.within {
                    Some(def) => place(Id { file: f, def }),
                    None => format!("{}:{}", ws.relative(&all.files[f as usize].path), u.line + 1),
                };
                *by.entry(from).or_default() += 1;
            }
            for (from, n) in by {
                let times = if n > 1 { format!("  ({n} times)") } else { String::new() };
                say!("  used by  {from}{times}");
            }
        }
        Ok(())
    }
}
