//! The file view: the folder as it is on disk.

use crate::app::{Act, App};
use crate::commands::Cmd;
use crate::dialogs::Dialog;
use crate::icons;
use crate::projects::file_icon;
use crate::theme;
use crate::tree::{Mark, Row, Tree};
use crate::widgets::{self, MenuItem, item, menu_line};
use eframe::egui::{Align, Layout, RichText, Ui};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Node {
    path: PathBuf,
    dir: bool,
}

/// Folders first, then by name.
fn list(dir: &Path) -> Vec<(String, bool)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<(String, bool)> = entries
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir()))
        .collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    all
}

fn rows(app: &mut App, dir: &Path, depth: usize, out: &mut Vec<Row<Node>>) {
    let fresh = app.listings.get(dir).is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(3));
    if !fresh {
        app.listings.insert(dir.into(), (Instant::now(), list(dir)));
    }
    let Some((_, entries)) = app.listings.get(dir) else { return };
    for (name, is_dir) in entries.clone() {
        let path = dir.join(&name);
        let key = path.display().to_string();
        let mut row = Row::new(&key, depth, &name, Node { path: path.clone(), dir: is_dir });
        row.dim = name.starts_with('.') || name == "buck-out";
        if is_dir {
            let open = app.files_tree.is_open(&key, false);
            let icon = if open { icons::FOLDER_OPEN } else { icons::FOLDER };
            out.push(row.icon(icon, theme::TEXT3).expandable());
            // Deep enough for anyone, and it ends symlinks that loop.
            if open && depth < 60 {
                rows(app, &path, depth + 1, out);
            }
        } else {
            let ws = app.ws.as_ref();
            let build = ws.is_some_and(|ws| ws.is_build_file(&path));
            row = match build {
                true => row.icon(icons::BOXES, theme::AMBER),
                false => row.icon(file_icon(&name), theme::TEXT3),
            };
            if app.docs.iter().any(|d| d.buffer.is_dirty() && d.path.as_ref() == Some(&path)) {
                row.mark = Mark::Dot(theme::CORAL);
            }
            out.push(row);
        }
    }
}

fn menu(ui: &mut Ui, app: &App, n: &Node, acts: &mut Vec<Act>) {
    let dir = if n.dir { n.path.clone() } else { n.path.parent().unwrap_or(&n.path).into() };
    if !n.dir {
        if item(ui, MenuItem::new(icons::FILE, "Open")) {
            acts.push(Act::Open(n.path.clone()));
        }
        menu_line(ui);
    }
    if item(ui, MenuItem::new(icons::FILE_PLUS, "New file…")) {
        acts.push(Act::Dialog(Dialog::plain_file(app, &dir, false)));
    }
    if item(ui, MenuItem::new(icons::FOLDER_PLUS, "New folder…")) {
        acts.push(Act::Dialog(Dialog::plain_file(app, &dir, true)));
    }
    if let Some(ws) = &app.ws {
        if n.dir && ws.buildable && item(ui, MenuItem::new(icons::BOX, "New project here…")) {
            acts.push(Act::Dialog(Dialog::new_project(app, &ws.relative(&n.path))));
        }
        let owners = ws.owners(&n.path);
        if !n.dir && !owners.is_empty() {
            menu_line(ui);
            if item(ui, MenuItem::new(icons::KANBAN, "Show in projects")) {
                acts.push(Act::ShowInProjects(n.path.clone()));
            }
            for (_, t) in owners {
                if item(ui, MenuItem::new(icons::EYE, &format!("Take out of {}", t.label))) {
                    acts.push(Act::Exclude(n.path.clone(), t.label.clone()));
                }
            }
        } else if !n.dir
            && let Some(t) = skedit_core::ops::best_target(ws, &n.path)
        {
            menu_line(ui);
            if item(ui, MenuItem::new(icons::PLUS, &format!("Add to {}", t.label))) {
                acts.push(Act::Include(n.path.clone()));
            }
        }
    }
    menu_line(ui);
    let dir = if n.dir { Some(n.path.as_path()) } else { n.path.parent() };
    if item(ui, MenuItem::new(icons::TERMINAL, "Open terminal here")) {
        acts.push(Act::NewTerminal(dir.map(Path::to_path_buf)));
    }
    if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy path")) {
        acts.push(Act::Copy(n.path.display().to_string()));
    }
    if item(ui, MenuItem::new(icons::FILE_TEXT, "Rename…")) {
        acts.push(Act::Dialog(Dialog::rename(app, n.path.clone())));
    }
    if item(ui, MenuItem::new(icons::X, "Delete…")) {
        acts.push(Act::Dialog(Dialog::delete(n.path.clone())));
    }
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let root = app.folder.clone();
    widgets::bar(ui, 38.0, |ui| {
        ui.label(RichText::new("Files").font(theme::bold(13.5)).color(theme::TEXT));
        let Some(root) = &root else { return };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, icons::COLLAPSE, "Collapse all").clicked() {
                app.files_tree.collapse_all();
            }
            if widgets::icon_button(ui, icons::REFRESH, "Read everything again").clicked() {
                acts.push(Act::Cmd(Cmd::Refresh));
            }
            if widgets::icon_button(ui, icons::FOLDER_PLUS, "New folder…").clicked() {
                acts.push(Act::Dialog(Dialog::plain_file(app, root, true)));
            }
            if widgets::icon_button(ui, icons::FILE_PLUS, "New file…").clicked() {
                acts.push(Act::Dialog(Dialog::plain_file(app, root, false)));
            }
        });
    });
    let Some(root) = root else { return };
    let mut all = Vec::new();
    rows(app, &root, 0, &mut all);
    let mut tree = std::mem::take(&mut app.files_tree);
    let picked = tree.show(
        ui,
        "files",
        &all,
        |t: &Tree, r| t.is_open(&r.key, false),
        |ui, r| {
            menu(ui, app, &r.node, acts);
        },
    );
    if let Some(i) = picked {
        match all[i].node.dir {
            true => tree.toggle(&all[i].key),
            false => acts.push(Act::Open(all[i].node.path.clone())),
        }
    }
    app.files_tree = tree;
}

impl App {
    pub fn reveal_file(&mut self, path: &Path) {
        let Some(root) = &self.folder else { return };
        if !path.starts_with(root) {
            return;
        }
        for dir in path.ancestors().skip(1).take_while(|d| *d != root) {
            self.files_tree.set_open(&dir.display().to_string(), false, true);
        }
        let key = path.display().to_string();
        if self.files_tree.selected.as_ref() != Some(&key) {
            self.files_tree.select(key);
        }
    }
}
