//! The project view: what gets built, not what is on disk.

use crate::app::{Act, App, Built, View};
use crate::commands::Cmd;
use crate::debug::How;
use crate::dialogs::Dialog;
use crate::icons::{self, Icon};
use crate::theme;
use crate::tree::{Mark, Row};
use crate::widgets::{self, MenuItem, item, menu_line};
use eframe::egui::Ui;
use skedit_core::build::Verb;
use skedit_core::engine::Engine;
use skedit_core::packages::{self, Change};
use skedit_core::template::{Kind, Packages};
use skedit_core::workspace::{Label, Project, Target, Workspace, join, main_target};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub enum Node {
    Group(String),
    Project(Label),
    /// A project whose build file cannot be read, or that has no targets.
    Broken(PathBuf),
    Target(Label),
    Deps(Label),
    Dep(Label, Label),
    /// The folder with packages from elsewhere, and one of those.
    Registry(String),
    Package(Label),
    /// Where new files go: target, category, folder from the root.
    Folder(Label, Option<String>, String),
    File(Label, PathBuf),
    Orphan(PathBuf),
}

impl Node {
    /// The target a row belongs to.
    fn target(&self) -> Option<&Label> {
        match self {
            Node::Project(l)
            | Node::Target(l)
            | Node::Deps(l)
            | Node::Dep(l, _)
            | Node::Folder(l, ..)
            | Node::File(l, _) => Some(l),
            Node::Group(_)
            | Node::Broken(_)
            | Node::Orphan(_)
            | Node::Registry(_)
            | Node::Package(_) => None,
        }
    }
}

pub fn kind_icon(k: Kind) -> Icon {
    match k {
        Kind::Binary => icons::TERMINAL,
        Kind::Library => icons::PACKAGE,
        Kind::Test => icons::FLASK,
        Kind::Other => icons::BOX,
    }
}

fn mark(b: Option<&Built>) -> Mark {
    match b {
        None => Mark::None,
        Some(Built::Running) => Mark::Dot(theme::CORAL),
        Some(Built::Ok(_)) => Mark::Check,
        Some(Built::Failed) => Mark::Dot(theme::RED),
        Some(Built::Stale) => Mark::Dot(theme::AMBER),
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

struct Builder<'a> {
    app: &'a App,
    ws: &'a Workspace,
    rows: Vec<Row<Node>>,
    filter: String,
}

impl Builder<'_> {
    fn open(&self, key: &str, default: bool) -> bool {
        !self.filter.is_empty() || self.app.projects_tree.is_open(key, default)
    }

    fn all(mut self) -> Vec<Row<Node>> {
        let mut groups: BTreeMap<&str, Vec<&Project>> = BTreeMap::new();
        for p in &self.ws.projects {
            let hit = |s: &str| s.to_lowercase().contains(&self.filter);
            let wanted = hit(&p.dir)
                || p.targets
                    .iter()
                    .any(|t| hit(&t.label.name) || t.sources.iter().any(|s| hit(&s.path)));
            if self.filter.is_empty() || wanted {
                groups.entry(split(&p.dir).0).or_default().push(p);
            }
        }
        for (dir, projects) in groups {
            let mut depth = 0;
            if !dir.is_empty() {
                let key = format!("g:{dir}");
                let row = Row::new(&key, 0, format!("//{dir}"), Node::Group(dir.into()));
                let mut row = row.expandable().note(projects.len().to_string());
                row.bold = true;
                self.rows.push(row);
                if !self.open(&key, true) {
                    continue;
                }
                depth = 1;
            }
            for p in projects {
                self.project(p, depth);
            }
        }
        self.rows
    }

    fn project(&mut self, p: &Project, depth: usize) {
        let key = format!("p:{}", p.dir);
        if let Some(from) = self.ws.packages_in(p) {
            return self.packages(p, from, &key, depth);
        }
        if p.error.is_some() || p.targets.is_empty() {
            let mut row = Row::new(&key, depth, p.name(), Node::Broken(p.build_file.clone()));
            row = row.icon(icons::BOX, theme::FAINT).note("no targets");
            if let Some(e) = &p.error {
                row.mark = Mark::Alert;
                row.note = "cannot be read".into();
                row.tip = e.clone();
            }
            self.rows.push(row);
            return;
        }
        let main = main_target(p);
        let one = p.targets.len() == 1;
        let mut row = Row::new(&key, depth, p.name(), Node::Project(main.label.clone()));
        row = row.icon(kind_icon(main.kind), theme::kind(main.kind)).expandable();
        row.boxed = true;
        row.bold = true;
        row.tip = format!("{}\n{}", main.label, main.call);
        if !one {
            row.note = plural(p.targets.len(), "target");
        } else if main.label.name != p.name() {
            row.note = format!(":{}", main.label.name);
        }
        // A closed project speaks for everything in it.
        let worst = [Built::Running, Built::Failed, Built::Stale]
            .into_iter()
            .find(|b| p.targets.iter().any(|t| self.app.built.get(&t.label) == Some(b)));
        row.mark = mark(worst.as_ref().or_else(|| self.app.built.get(&main.label)));
        self.rows.push(row);
        if !self.open(&key, false) {
            return;
        }
        if one {
            self.contents(p, main, depth + 1);
        } else {
            for t in &p.targets {
                let key = format!("t:{}", t.label);
                let mut row =
                    Row::new(&key, depth + 1, &t.label.name, Node::Target(t.label.clone()))
                        .icon(kind_icon(t.kind), theme::kind(t.kind))
                        .note(&t.call)
                        .expandable();
                row.mark = mark(self.app.built.get(&t.label));
                self.rows.push(row);
                if self.open(&key, true) {
                    self.contents(p, t, depth + 2);
                }
            }
        }
        if self.app.all_files {
            for f in self.app.orphans.get(&p.dir).into_iter().flatten() {
                let path = self.ws.root.join(&p.dir).join(f);
                let mut row =
                    Row::new(format!("o:{}", path.display()), depth + 1, f, Node::Orphan(path));
                row = row.icon(icons::FILE, theme::FAINT).note("not built");
                row.dim = true;
                self.rows.push(row);
            }
        }
    }

    /// Only what others can use. What those need in turn is their business.
    fn packages(&mut self, p: &Project, from: &Packages, key: &str, depth: usize) {
        let all: Vec<&Label> = packages::list(self.ws, from).collect();
        let row = Row::new(key, depth, &from.name, Node::Registry(p.dir.clone()));
        let mut row = row.icon(icons::BOXES, theme::TEXT3).note(plural(all.len(), &from.label));
        row.tip = match self.ws.engine {
            Engine::Cargo => format!("Listed in the {} of each project", from.manifest),
            _ => format!("Listed in {}/{}", p.dir, from.manifest),
        };
        row.bold = true;
        if let Some(e) = &p.error {
            row.mark = Mark::Alert;
            row.tip = e.clone();
        }
        self.rows.push(row.expandable());
        if !self.open(key, false) {
            return;
        }
        for l in all.into_iter().filter(|l| l.name.to_lowercase().contains(&self.filter)) {
            let users = self.ws.dependents(l).len();
            let row = Row::new(format!("k:{l}"), depth + 1, &l.name, Node::Package(l.clone()));
            let mut row = row
                .icon(icons::PACKAGE, theme::kind(Kind::Other))
                .note(packages::version(self.ws, l));
            row.tip = match users {
                0 => "Nothing uses it".into(),
                n => format!("Used by {}", plural(n, "target")),
            };
            row.dim = users == 0;
            row.mark = mark(self.app.built.get(l));
            self.rows.push(row);
        }
    }

    fn contents(&mut self, p: &Project, t: &Target, depth: usize) {
        if !t.deps.is_empty() && self.filter.is_empty() {
            let key = format!("d:{}", t.label);
            let row = Row::new(&key, depth, "Dependencies", Node::Deps(t.label.clone()));
            self.rows.push(
                row.icon(icons::LINK, theme::TEXT3).note(t.deps.len().to_string()).expandable(),
            );
            if self.open(&key, false) {
                for d in &t.deps {
                    let known = self.ws.target(&d.label);
                    let key = format!("d:{}:{}", t.label, d.raw);
                    let node = Node::Dep(t.label.clone(), d.label.clone());
                    let mut row = Row::new(key, depth + 1, d.label.from_package(&t.label), node);
                    row = match known {
                        Some((p, _)) if p.packages.is_some() => {
                            row.text = d.label.name.clone();
                            row.icon(icons::PACKAGE, theme::kind(Kind::Other))
                                .note(packages::version(self.ws, &d.label))
                        }
                        Some((_, k)) => row.icon(kind_icon(k.kind), theme::kind(k.kind)),
                        None => row.icon(icons::PACKAGE, theme::FAINT).note("elsewhere"),
                    };
                    if self.app.checks.is_unused(
                        &t.label,
                        &d.label,
                        self.ws.engine == Engine::Cargo,
                    ) {
                        row.dim = true;
                        row.note = "not used".into();
                        row.tip = "No file here seems to use it".into();
                    }
                    self.rows.push(row);
                }
            }
        }
        let mut by_cat: BTreeMap<&str, Vec<&skedit_core::workspace::Source>> = BTreeMap::new();
        for s in &t.sources {
            if self.filter.is_empty()
                || s.path.to_lowercase().contains(&self.filter)
                || !self.any_hit(t)
            {
                by_cat.entry(&s.category).or_default().push(s);
            }
        }
        let several = by_cat.len() > 1;
        for (cat, sources) in by_cat {
            let (mut depth, mut strip) = (depth, String::new());
            let category = Some(cat.to_string()).filter(|c| !c.is_empty());
            if several {
                // The folder all files of this sort share is not worth a level
                // in the tree. It is shown behind the category.
                strip = split(&sources[0].path).0.to_string();
                while !strip.is_empty()
                    && !sources.iter().all(|s| s.path.starts_with(&format!("{strip}/")))
                {
                    strip = split(&strip).0.to_string();
                }
                let label =
                    self.ws.template(t).and_then(|tp| tp.category(cat)).map(|c| c.label.clone());
                let key = format!("c:{}:{cat}", t.label);
                let node = Node::Folder(t.label.clone(), category.clone(), join(&p.dir, &strip));
                let text = label.unwrap_or_else(|| "Other files".into());
                self.rows.push(
                    Row::new(&key, depth, text, node)
                        .icon(icons::FOLDER, theme::TEXT3)
                        .note(&strip)
                        .expandable(),
                );
                if !self.open(&key, true) {
                    continue;
                }
                depth += 1;
            }
            let paths: Vec<&str> = sources.iter().map(|s| s.path.as_str()).collect();
            self.folder(p, t, &category, &strip, &paths, depth);
        }
    }

    fn any_hit(&self, t: &Target) -> bool {
        t.sources.iter().any(|s| s.path.to_lowercase().contains(&self.filter))
    }

    fn folder(
        &mut self,
        p: &Project,
        t: &Target,
        cat: &Option<String>,
        at: &str,
        paths: &[&str],
        depth: usize,
    ) {
        let below = if at.is_empty() { String::new() } else { format!("{at}/") };
        let mut dirs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut files = Vec::new();
        for path in paths {
            let rest = path.strip_prefix(&below).unwrap_or(path);
            match rest.split_once('/') {
                Some((d, _)) => dirs.entry(d).or_default().push(path),
                None => files.push((*path, rest)),
            }
        }
        for (name, inside) in dirs {
            // Folders with nothing but one folder in them share a row.
            let (mut dir, mut shown) = (join(at, name), name.to_string());
            while let Some((next, _)) = inside[0][dir.len() + 1..].split_once('/')
                && inside.iter().all(|p| p.starts_with(&format!("{dir}/{next}/")))
            {
                shown = join(&shown, next);
                dir = join(&dir, next);
            }
            let key = format!("f:{}:{dir}", t.label);
            let open = self.open(&key, true);
            let icon = if open { icons::FOLDER_OPEN } else { icons::FOLDER };
            let node = Node::Folder(t.label.clone(), cat.clone(), join(&p.dir, &dir));
            self.rows
                .push(Row::new(&key, depth, shown, node).icon(icon, theme::TEXT3).expandable());
            if open {
                self.folder(p, t, cat, &dir, &inside, depth + 1);
            }
        }
        files.sort_unstable();
        for (path, name) in files {
            let full = self.ws.root.join(&p.dir).join(path);
            let missing = t.sources.iter().any(|s| s.path == path && s.missing);
            let dirty =
                self.app.docs.iter().any(|d| d.buffer.is_dirty() && d.path.as_ref() == Some(&full));
            let node = Node::File(t.label.clone(), full);
            let mut row = Row::new(format!("s:{}:{path}", t.label), depth, name, node);
            row = row.icon(file_icon(name), theme::TEXT3);
            if missing {
                row.mark = Mark::Alert;
                row.tip = "The build file lists this, but it is not there".into();
            } else if dirty {
                row.mark = Mark::Dot(theme::CORAL);
            }
            self.rows.push(row);
        }
    }
}

pub fn file_icon(name: &str) -> Icon {
    match name.rsplit_once('.').map_or("", |(_, e)| e) {
        "h" | "hpp" | "hh" | "hxx" | "md" | "txt" => icons::FILE_TEXT,
        "" => icons::FILE,
        _ => icons::FILE_CODE,
    }
}

/// "Add crate…", where there is such a thing.
fn add_package(ui: &mut Ui, app: &App, l: &Label, acts: &mut Vec<Act>) {
    let from = app.ws.as_ref().and_then(|ws| ws.registry(ws.target(l)?.1));
    if let Some(from) = from
        && item(ui, MenuItem::new(icons::PACKAGE, &format!("Add {}…", from.label)))
    {
        acts.push(Act::Dialog(Dialog::add_package(from.clone(), Some(l.clone()))));
    }
}

/// The pages a package has on the web.
fn links(ui: &mut Ui, app: &App, l: &Label, acts: &mut Vec<Act>) {
    let known = app.ws.as_ref().and_then(|ws| ws.known.get(l));
    for link in known.iter().flat_map(|k| &k.links) {
        let text = format!("Open {}", link.label.to_lowercase());
        if item(ui, MenuItem::new(icons::EXTERNAL, &text)) {
            acts.push(Act::Browse(link.url.clone()));
        }
    }
}

/// What can be done to a package from elsewhere.
fn package_menu(ui: &mut Ui, app: &App, l: &Label, acts: &mut Vec<Act>) {
    let from = |ws: &Workspace| ws.packages_in(ws.target(l)?.0).cloned();
    let Some(from) = app.ws.as_ref().and_then(from) else { return };
    if !from.info.is_empty() {
        if item(ui, MenuItem::new(icons::PACKAGE, "Features…")) {
            acts.push(Act::Dialog(Dialog::package(from.clone(), l, app)));
        }
        links(ui, app, l, acts);
        if app.ws.as_ref().is_some_and(|ws| !ws.known.contains_key(l)) {
            acts.push(Act::Learn(Box::new(from.clone())));
        }
        menu_line(ui);
    }
    if item(ui, MenuItem::new(icons::HAMMER, "Build")) {
        acts.push(Act::Build(Verb::Build, vec![l.clone()]));
    }
    if app.view != View::Build && item(ui, MenuItem::new(icons::NETWORK, "Show in build graph")) {
        acts.push(Act::Select(l.clone()));
        acts.push(Act::Cmd(Cmd::ViewBuild));
    }
    if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy label")) {
        acts.push(Act::Copy(l.to_string()));
    }
    menu_line(ui);
    if item(ui, MenuItem::new(icons::X, &format!("Remove {}…", from.label))) {
        acts.push(Act::Dialog(Dialog::RemovePackage { from: Box::new(from), it: l.clone() }));
    }
}

/// What can be done to a target. The build view offers the same.
pub fn target_menu(ui: &mut Ui, app: &App, l: &Label, acts: &mut Vec<Act>) {
    let Some(t) = app.target(l) else { return };
    if app.ws.as_ref().is_some_and(|ws| ws.is_package(l)) {
        return package_menu(ui, app, l, acts);
    }
    let key = |c| crate::commands::key_text(ui.ctx(), crate::commands::info(c));
    let (build, test) = (key(Cmd::BuildProject), key(Cmd::TestProject));
    if item(ui, MenuItem::new(icons::HAMMER, "Build").key(build)) {
        acts.push(Act::Build(Verb::Build, vec![l.clone()]));
    }
    let cargo = app.ws.as_ref().is_some_and(|ws| ws.engine == Engine::Cargo);
    if (t.kind == Kind::Test || cargo) && item(ui, MenuItem::new(icons::FLASK, "Test").key(test)) {
        acts.push(Act::Build(Verb::Test, vec![l.clone()]));
    }
    menu_line(ui);
    if t.kind == Kind::Binary {
        crate::debug::run_items(ui, l, acts);
    } else if cargo && item(ui, MenuItem::new(icons::BUG, "Debug the tests")) {
        acts.push(Act::Launch(How::Debug, l.clone()));
    }
    if t.rule.is_some() {
        if item(ui, MenuItem::new(icons::FILE_PLUS, "Add new file…")) {
            acts.push(Act::Dialog(Dialog::new_file(app, Some((l.clone(), None, None)))));
        }
        if item(ui, MenuItem::new(icons::FILE, "Add existing files…")) {
            acts.push(Act::Dialog(Dialog::include(app, l.clone())));
        }
        if item(ui, MenuItem::new(icons::LINK, "Add dependency…")) {
            acts.push(Act::Dialog(Dialog::add_dep(l.clone())));
        }
        add_package(ui, app, l, acts);
        menu_line(ui);
    }
    if item(ui, MenuItem::new(icons::BOXES, "Edit build file")) {
        acts.push(Act::EditBuildFile(l.clone()));
    }
    if app.view != View::Build && item(ui, MenuItem::new(icons::NETWORK, "Show in build graph")) {
        acts.push(Act::Select(l.clone()));
        acts.push(Act::Cmd(Cmd::ViewBuild));
    }
    if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy label")) {
        acts.push(Act::Copy(l.to_string()));
    }
    menu_line(ui);
    if item(ui, MenuItem::new(icons::FILE_TEXT, "Rename…")) {
        acts.push(Act::Dialog(Dialog::rename_target(l.clone())));
    }
    if item(ui, MenuItem::new(icons::X, "Remove…")) {
        acts.push(Act::Dialog(Dialog::remove_target(l.clone())));
    }
}

fn menu(ui: &mut Ui, app: &App, node: &Node, acts: &mut Vec<Act>) {
    match node {
        Node::Group(dir) => {
            if item(ui, MenuItem::new(icons::PLUS, "New project here…")) {
                acts.push(Act::Dialog(Dialog::new_project(app, dir)));
            }
            if let Some(ws) = &app.ws
                && item(ui, MenuItem::new(icons::HAMMER, "Build all of these"))
            {
                let below = format!("{dir}/");
                let inside = ws.projects.iter().filter(|p| p.dir.starts_with(&below));
                let all = inside.flat_map(|p| &p.targets).map(|t| t.label.clone());
                acts.push(Act::Build(Verb::Build, all.collect()));
            }
        }
        Node::Project(l) | Node::Target(l) => {
            target_menu(ui, app, l, acts);
            if let (Node::Project(_), Some((p, _))) =
                (node, app.ws.as_ref().and_then(|w| w.target(l)))
            {
                menu_line(ui);
                if item(ui, MenuItem::new(icons::PLUS, "Add target…")) {
                    acts.push(Act::Dialog(Dialog::new_target(app, &p.dir)));
                }
                if item(ui, MenuItem::new(icons::FOLDER, "Show in files")) {
                    acts.push(Act::ShowInFiles(p.build_file.clone()));
                }
            }
        }
        Node::Broken(p) => {
            if item(ui, MenuItem::new(icons::BOXES, "Edit build file")) {
                acts.push(Act::Open(p.clone()));
            }
        }
        Node::Deps(l) => {
            if item(ui, MenuItem::new(icons::LINK, "Add dependency…")) {
                acts.push(Act::Dialog(Dialog::add_dep(l.clone())));
            }
            add_package(ui, app, l, acts);
        }
        Node::Package(l) => package_menu(ui, app, l, acts),
        Node::Registry(dir) => {
            let Some(ws) = &app.ws else { return };
            let p = ws.projects.iter().find(|p| p.dir == *dir);
            let Some(from) = p.and_then(|p| ws.packages_in(p)) else { return };
            let change = |what| Act::Packages(Box::new(from.clone()), what);
            if item(ui, MenuItem::new(icons::PLUS, &format!("Add {}…", from.label))) {
                let to = app.current_target().filter(|l| {
                    let r = ws.target(l).and_then(|(_, t)| ws.registry(t));
                    r.is_some_and(|r| r.dir == from.dir)
                });
                acts.push(Act::Dialog(Dialog::add_package(from.clone(), to)));
            }
            let text = format!("Update all {}s", from.label);
            if item(ui, MenuItem::new(icons::REFRESH, &text).enabled(!app.busy())) {
                acts.push(change(Change::Update));
            }
            menu_line(ui);
            if item(ui, MenuItem::new(icons::FILE_TEXT, &format!("Edit {}", from.manifest))) {
                let list = ws.root.join(dir).join(&from.manifest);
                let top = ws.root.join(&from.manifest);
                acts.push(Act::Open(if list.exists() { list } else { top }));
            }
            let text = MenuItem::new(icons::BOXES, "Write the build file again");
            if !from.sync.is_empty() && item(ui, text.enabled(!app.busy())) {
                acts.push(change(Change::Sync));
            }
        }
        Node::Dep(from, to) => {
            let known = app.target(to).is_some();
            if item(ui, MenuItem::new(icons::KANBAN, "Go to project").enabled(known)) {
                acts.push(Act::Select(to.clone()));
            }
            links(ui, app, to, acts);
            if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy label")) {
                acts.push(Act::Copy(to.to_string()));
            }
            menu_line(ui);
            if item(ui, MenuItem::new(icons::X, "Remove dependency")) {
                acts.push(Act::RemoveDep(from.clone(), to.clone()));
            }
        }
        Node::Folder(l, cat, dir) => {
            if item(ui, MenuItem::new(icons::FILE_PLUS, "Add new file here…")) {
                let at = (l.clone(), cat.clone(), Some(dir.clone()));
                acts.push(Act::Dialog(Dialog::new_file(app, Some(at))));
            }
            if let Some(ws) = &app.ws {
                let path = ws.root.join(dir);
                if item(ui, MenuItem::new(icons::FOLDER, "Show in files")) {
                    acts.push(Act::ShowInFiles(path.clone()));
                }
                // Not for the project's own folder. That is another menu.
                if ws.build_file_in(&path).is_none()
                    && item(ui, MenuItem::new(icons::FILE_TEXT, "Rename folder…"))
                {
                    acts.push(Act::Dialog(Dialog::rename(app, path)));
                }
            }
        }
        Node::File(l, path) => {
            if item(ui, MenuItem::new(icons::FILE, "Open")) {
                acts.push(Act::Open(path.clone()));
            }
            if item(ui, MenuItem::new(icons::FOLDER, "Show in files")) {
                acts.push(Act::ShowInFiles(path.clone()));
            }
            menu_line(ui);
            if item(ui, MenuItem::new(icons::FILE_TEXT, "Rename…").enabled(path.exists())) {
                acts.push(Act::Dialog(Dialog::rename(app, path.clone())));
            }
            if item(ui, MenuItem::new(icons::EYE, "Take out of the build")) {
                acts.push(Act::Exclude(path.clone(), l.clone()));
            }
            if item(ui, MenuItem::new(icons::X, "Delete…").enabled(path.exists())) {
                acts.push(Act::Dialog(Dialog::delete(path.clone())));
            }
        }
        Node::Orphan(path) => {
            if item(ui, MenuItem::new(icons::PLUS, "Add to the build")) {
                acts.push(Act::Include(path.clone()));
            }
            if item(ui, MenuItem::new(icons::FILE, "Open")) {
                acts.push(Act::Open(path.clone()));
            }
            menu_line(ui);
            if item(ui, MenuItem::new(icons::X, "Delete…")) {
                acts.push(Act::Dialog(Dialog::delete(path.clone())));
            }
        }
    }
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let all_files = app.all_files;
    widgets::bar(ui, 38.0, |ui| {
        ui.label(
            eframe::egui::RichText::new("Projects").font(theme::bold(13.5)).color(theme::TEXT),
        );
        ui.with_layout(eframe::egui::Layout::right_to_left(eframe::egui::Align::Center), |ui| {
            if widgets::icon_button(ui, icons::COLLAPSE, "Collapse all").clicked() {
                app.projects_tree.collapse_all();
            }
            let tip = if all_files {
                "Hide files outside the build"
            } else {
                "Show files outside the build"
            };
            if widgets::icon_toggle(ui, icons::EYE, tip, all_files).clicked() {
                acts.push(Act::Cmd(Cmd::ToggleAllFiles));
            }
            if widgets::icon_button(ui, icons::REFRESH, "Read everything again").clicked() {
                acts.push(Act::Cmd(Cmd::Refresh));
            }
            if widgets::icon_button(ui, icons::PLUS, "New project…").clicked() {
                acts.push(Act::Cmd(Cmd::NewProject));
            }
        });
    });
    let Some(ws) = &app.ws else { return };
    if !ws.has_projects() || ws.projects.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.set_max_width(ui.available_width() - 32.0);
            let engine = ws.buildable;
            ui.label(if engine {
                "No projects yet."
            } else {
                "This folder is not a buck2, Bazel or Cargo workspace."
            });
            ui.add_space(6.0);
            let (text, cmd) = match engine {
                true => ("New project", Cmd::NewProject),
                false => ("New workspace", Cmd::NewWorkspace),
            };
            if widgets::primary(ui, Some(icons::PLUS), text, true).clicked() {
                acts.push(Act::Cmd(cmd));
            }
        });
        return;
    }
    eframe::egui::Frame::new().inner_margin(eframe::egui::Margin::symmetric(10, 6)).show(
        ui,
        |ui| {
            let edit = eframe::egui::TextEdit::singleline(&mut app.project_filter)
                .hint_text("Filter")
                .desired_width(f32::INFINITY);
            let r = ui.add(edit);
            if r.has_focus() && ui.input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
                app.project_filter.clear();
            }
        },
    );
    if all_files {
        let dirs: Vec<String> = ws
            .projects
            .iter()
            .filter(|p| {
                app.projects_tree.is_open(&format!("p:{}", p.dir), false)
                    || !app.project_filter.is_empty()
            })
            .filter(|p| !app.orphans.contains_key(&p.dir))
            .map(|p| p.dir.clone())
            .collect();
        for dir in dirs {
            let used = |f: &String| {
                let p = ws.projects.iter().find(|p| p.dir == dir);
                p.is_some_and(|p| p.targets.iter().any(|t| t.sources.iter().any(|s| s.path == *f)))
            };
            let left = ws.package_files(&dir).into_iter().filter(|f| !used(f)).collect();
            app.orphans.insert(dir, left);
        }
    }
    let filter = app.project_filter.trim().to_lowercase();
    let filtering = !filter.is_empty();
    let rows = Builder { app, ws, rows: vec![], filter }.all();
    let mut tree = std::mem::take(&mut app.projects_tree);
    let before = tree.selected.clone();
    let open_by_default =
        |n: &Node| !matches!(n, Node::Project(_) | Node::Deps(_) | Node::Registry(_));
    let picked = tree.show(
        ui,
        "projects",
        &rows,
        |tree, row| filtering || tree.is_open(&row.key, open_by_default(&row.node)),
        |ui, row| menu(ui, app, &row.node, acts),
    );
    if tree.selected != before
        && let Some(row) = rows.iter().find(|r| Some(&r.key) == tree.selected.as_ref())
        && let Some(l) = row.node.target()
    {
        acts.push(Act::Select(l.clone()));
    }
    if let Some(i) = picked {
        let row = &rows[i];
        match &row.node {
            Node::Project(l) | Node::Target(l) => {
                acts.push(Act::Select(l.clone()));
                tree.toggle(&row.key);
            }
            Node::Dep(_, to) if app.target(to).is_some() => {
                acts.push(Act::Select(to.clone()));
                app.reveal_target_in(&mut tree, to);
            }
            Node::File(l, p) => {
                acts.push(Act::Select(l.clone()));
                acts.push(Act::Open(p.clone()));
            }
            Node::Package(l) => acts.push(Act::Select(l.clone())),
            Node::Orphan(p) | Node::Broken(p) => acts.push(Act::Open(p.clone())),
            _ if row.expandable => tree.toggle(&row.key),
            _ => {}
        }
    }
    app.projects_tree = tree;
}

impl App {
    fn reveal_target_in(&self, tree: &mut crate::tree::Tree, l: &Label) {
        let Some((p, _)) = self.ws.as_ref().and_then(|ws| ws.target(l)) else { return };
        let dir = split(&p.dir).0;
        if !dir.is_empty() {
            tree.set_open(&format!("g:{dir}"), true, true);
        }
        if p.packages.is_some() {
            tree.set_open(&format!("p:{}", p.dir), false, true);
            return tree.select(format!("k:{l}"));
        }
        if p.targets.len() == 1 {
            return tree.select(format!("p:{}", p.dir));
        }
        tree.set_open(&format!("p:{}", p.dir), false, true);
        tree.select(format!("t:{l}"));
    }

    /// Selects a file in the project view, opening whatever hides it.
    pub fn reveal_source(&mut self, path: &Path) {
        let Some(ws) = &self.ws else { return };
        let owners = ws.owners(path);
        let mut found = None;
        for (p, t) in &owners {
            let Some(rel) = ws.in_project(p, path) else { continue };
            let key = format!("s:{}:{rel}", t.label);
            // It can be in the tree more than once. Leave a good choice alone.
            if self.projects_tree.selected.as_ref() == Some(&key) {
                return;
            }
            found = found.or(Some((p.dir.clone(), t.label.clone(), rel, key)));
        }
        let Some((dir, label, rel, key)) = found else { return };
        let category = ws.target(&label).and_then(|(_, t)| {
            t.sources.iter().find(|s| s.path == rel).map(|s| s.category.clone())
        });
        let tree = &mut self.projects_tree;
        tree.set_open(&format!("g:{}", split(&dir).0), true, true);
        tree.set_open(&format!("p:{dir}"), false, true);
        tree.set_open(&format!("t:{label}"), true, true);
        tree.set_open(&format!("c:{label}:{}", category.unwrap_or_default()), true, true);
        let mut at = split(&rel).0;
        while !at.is_empty() {
            tree.set_open(&format!("f:{label}:{at}"), true, true);
            at = split(at).0;
        }
        tree.select(key);
        self.selected = Some(label);
    }
}
