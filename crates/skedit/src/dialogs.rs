//! Every window that asks something.

use crate::app::{Act, App};
use crate::debug::How;
use crate::icons::{self, Icon};
use crate::palette::fuzzy;
use crate::projects::kind_icon;
use crate::theme;
use crate::widgets;
use eframe::egui::{
    Align, Align2, Button, ComboBox, Context, CursorIcon, Frame, Id, Key, Label as Text, Layout,
    Margin, Modal, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    pos2, vec2,
};
use skedit_core::info::{self, Feature, Info, Link};
use skedit_core::ops::{self, Plan};
use skedit_core::packages::{self, Change, Found, Known};
use skedit_core::recent::{self, Recent};
use skedit_core::template::{self, Kind, Packages, Template, Updated};
use skedit_core::workspace::{Label, Workspace, has_ext, join};
use skedit_core::{dirs, engine::Engine};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

pub enum Dialog {
    NewFile(NewFile),
    PlainFile {
        dir: PathBuf,
        folder: bool,
        name: String,
        error: String,
    },
    Include {
        to: Label,
        files: Vec<(String, bool)>,
        filter: String,
    },
    NewProject(NewProject),
    NewWorkspace(NewWorkspace),
    OpenFolder(Browser),
    Recent {
        all: Vec<Recent>,
        filter: String,
        selected: usize,
    },
    AddTemplate(Box<AddTemplate>),
    AddDep {
        from: Label,
        picked: Vec<Label>,
        filter: String,
    },
    AddPackage(Box<AddPackage>),
    RemovePackage {
        from: Box<Packages>,
        it: Label,
    },
    /// Closing a terminal in which something is still running.
    EndProgram {
        id: u64,
        name: String,
    },
    /// Builds have no debug info. Shall they?
    DebugInfo {
        how: How,
        label: Label,
    },
    Condition {
        path: PathBuf,
        line: u32,
        condition: String,
    },
    Rename {
        what: What,
        name: String,
        preview: Preview,
    },
    Remove {
        what: What,
        files: bool,
        force: bool,
        preview: Preview,
    },
    SaveAs {
        tab: usize,
        path: String,
        error: String,
    },
    Unsaved {
        tabs: Vec<usize>,
        quit: bool,
    },
    Conflict {
        path: PathBuf,
    },
}

#[derive(Clone)]
pub enum What {
    Path(PathBuf),
    Target(Label),
}

/// What an operation would do, worked out again whenever the answers change.
#[derive(Default)]
pub struct Preview {
    asked: Option<String>,
    result: Option<Result<Vec<String>, String>>,
}

impl Preview {
    fn update(&mut self, key: String, f: impl FnOnce() -> Result<Plan, String>) {
        if self.asked.as_ref() != Some(&key) {
            self.result = Some(f().map(|p| p.notes));
            self.asked = Some(key);
        }
    }

    fn fail(&mut self, e: String) {
        self.result = Some(Err(e));
    }

    fn ok(&self) -> bool {
        matches!(self.result, Some(Ok(_)))
    }

    fn show(&self, ui: &mut Ui) {
        let Some(r) = &self.result else { return };
        ui.add_space(4.0);
        Frame::new()
            .fill(theme::WINDOW)
            .corner_radius(6)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 3.0;
                match r {
                    Ok(notes) => {
                        ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                            for n in notes {
                                ui.add(
                                    Text::new(
                                        RichText::new(n)
                                            .font(theme::mono(11.5))
                                            .color(theme::TEXT3),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    }
                    Err(e) => {
                        ui.add(Text::new(RichText::new(e).size(12.5).color(theme::RED)).wrap());
                    }
                }
            });
    }
}

fn label(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(12.5).color(theme::TEXT3));
}

/// A text field over the whole width. Takes the keyboard when first shown.
fn field(ui: &mut Ui, id: &str, value: &mut String, hint: &str, first: bool) -> Response {
    let id = ui.scope_id().with(id);
    let r = ui.add(
        TextEdit::singleline(value)
            .id(id)
            .hint_text(hint)
            .margin(Margin::symmetric(10, 7))
            .desired_width(f32::INFINITY),
    );
    let seen = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if first && !seen {
        r.request_focus();
        ui.data_mut(|d| d.insert_temp(id, true));
    }
    r
}

/// A card to pick. Returns true when clicked.
fn tile(
    ui: &mut Ui,
    width: f32,
    icon: Icon,
    color: eframe::egui::Color32,
    name: &str,
    about: &str,
    on: bool,
) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 54.0), Sense::click());
    let (fill, line) = match (on, r.hovered()) {
        (true, _) => (theme::CORAL_DIM, theme::CORAL),
        (_, true) => (theme::HOVER, theme::BORDER_STRONG),
        _ => (theme::PANEL, theme::BORDER),
    };
    ui.painter().rect(rect, 8, fill, Stroke::new(1.0, line), StrokeKind::Inside);
    let b = Rect::from_center_size(pos2(rect.left() + 27.0, rect.center().y), vec2(30.0, 30.0));
    widgets::badge(ui, b, icon, color);
    let x = b.right() + 11.0;
    let room = rect.right() - x - 8.0;
    let name = widgets::fit(ui, name, theme::bold(13.5), theme::TEXT, room);
    let about = widgets::fit(ui, about, theme::ui(11.5), theme::TEXT3, room);
    ui.painter().galley(pos2(x, rect.center().y - 17.0), name, theme::TEXT);
    ui.painter().galley(pos2(x, rect.center().y + 2.0), about, theme::TEXT3);
    r.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// The row at the bottom. Returns (go ahead, cancel).
fn buttons(ui: &mut Ui, go: &str, enabled: bool) -> (bool, bool) {
    ui.add_space(10.0);
    let mut out = (false, false);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        out.0 = widgets::primary(ui, None, go, enabled).clicked();
        out.1 = ui.add(Button::new("Cancel").min_size(vec2(76.0, 30.0))).clicked();
    });
    // A list of choices can be open on top. Enter is for that one then.
    let free = !eframe::egui::Popup::is_any_open(ui.ctx());
    out.0 |= enabled && free && !out.1 && ui.input(|i| i.key_pressed(Key::Enter));
    out
}

/// A list row with an icon. Returns the response.
fn row(
    ui: &mut Ui,
    icon: Icon,
    color: eframe::egui::Color32,
    text: &str,
    note: &str,
    on: bool,
) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, 5, theme::CORAL_DIM);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 5, theme::HOVER);
    }
    icons::paint(ui.painter(), icon, pos2(rect.left() + 16.0, rect.center().y), 15.0, color);
    let c = if on { theme::TEXT } else { theme::TEXT2 };
    let t = widgets::fit(ui, text, theme::ui(13.5), c, rect.width() * 0.6);
    let x = rect.left() + 32.0;
    let w = t.size().x;
    ui.painter().galley(pos2(x, rect.center().y - t.size().y / 2.0), t, c);
    let n = widgets::fit(ui, note, theme::mono(11.0), theme::FAINT, rect.width() - w - 52.0);
    ui.painter().galley(pos2(x + w + 10.0, rect.center().y - n.size().y / 2.0), n, theme::FAINT);
    r
}

/// A scrolling box around a list.
fn list(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::WINDOW)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(8)
        .inner_margin(4)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical().auto_shrink(false).max_height(height).show(ui, add);
        });
}

fn name_kind(name: &str) -> Kind {
    match name {
        n if n.contains("test") => Kind::Test,
        n if n.contains("lib") => Kind::Library,
        n if n.contains("bin") || n.contains("app") || n.contains("program") => Kind::Binary,
        _ => Kind::Other,
    }
}

/// Lets you pick a kind of project out of everything the templates offer.
fn pick_project(
    ui: &mut Ui,
    all: &template::Templates,
    engine: Engine,
    spec: &mut String,
    none: bool,
) {
    let mut offers: Vec<(String, String, String, Kind)> = Vec::new();
    for t in &all.all {
        for p in t.projects.iter().filter(|p| p.engine.is_none_or(|e| e == engine)) {
            let spec = format!("{}:{}", t.name, p.name);
            offers.push((spec.clone(), p.label.clone(), spec, name_kind(&p.name)));
        }
    }
    if none {
        offers.insert(
            0,
            (String::new(), "Nothing yet".into(), "Just the workspace".into(), Kind::Other),
        );
    }
    let gap = 8.0;
    let columns = 3;
    let width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
    ScrollArea::vertical().max_height(250.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for chunk in offers.chunks(columns) {
            ui.horizontal(|ui| {
                for (s, name, about, kind) in chunk {
                    if tile(ui, width, kind_icon(*kind), theme::kind(*kind), name, about, s == spec)
                    {
                        spec.clone_from(s);
                    }
                }
            });
        }
        if offers.is_empty() {
            ui.label("No template offers projects for this workspace. Add one from the Edit menu.");
        }
    });
}

pub struct NewFile {
    to: Label,
    category: String,
    /// A fixed folder from the root, or wherever the category's files go.
    at: Option<String>,
    name: String,
    preview: Preview,
}

pub struct NewProject {
    dir: String,
    spec: String,
    name: String,
    /// The folder is a given: add a target to the project there.
    fixed: bool,
    preview: Preview,
}

pub struct NewWorkspace {
    name: String,
    place: String,
    spec: String,
    first: String,
    error: String,
}

pub struct Browser {
    text: String,
    dir: PathBuf,
    /// Folders in `dir`, and whether they are workspaces.
    entries: Vec<(String, bool)>,
    selected: Option<usize>,
}

pub struct AddTemplate {
    source: String,
    working: Option<Receiver<Result<template::Added, String>>>,
    updating: Option<(Template, Receiver<Result<Updated, String>>)>,
    /// An update that runs these programs, for this version.
    asks: Option<(Template, Vec<String>, String)>,
    added: Option<template::Added>,
    error: String,
    note: String,
    /// Waiting for a second click on "Remove".
    sure: Option<PathBuf>,
}

pub struct AddPackage {
    from: Packages,
    /// The package that is here already, when it was opened for that.
    about: Option<String>,
    to: Option<Label>,
    text: String,
    changed: Instant,
    /// What was searched for last, and what came back.
    asked: String,
    working: Option<Receiver<Result<Vec<Found>, String>>>,
    found: Vec<Found>,
    error: String,
    picked: Option<String>,
    version: String,
    /// Typed, for when there is no list to tick them in.
    features: String,
    details: Details,
    /// Did we see to it that we know what is on the list?
    learned: bool,
    /// A program that is not there, and how to get it.
    missing: Option<(String, String)>,
}

/// What the package that is picked has to offer.
#[derive(Default)]
struct Details {
    /// The name and version this is about.
    of: (String, String),
    /// When the version changed last.
    changed: Option<Instant>,
    working: Option<Receiver<Result<Info, String>>>,
    info: Option<Result<Info, String>>,
    /// The features people ticked.
    on: Vec<String>,
    /// For a package that is here already.
    here: Option<Known>,
    /// It is here, and we could not find out what is on.
    unsure: bool,
    /// For news about everything that is here.
    waiting: bool,
    /// Who else uses it here.
    shared: Vec<Label>,
    filter: String,
}

impl Browser {
    fn new(dir: &Path) -> Browser {
        let mut b =
            Browser { text: String::new(), dir: PathBuf::new(), entries: vec![], selected: None };
        b.go(dir);
        b
    }

    fn go(&mut self, dir: &Path) {
        self.dir = dir.into();
        self.text = dirs::shorten(dir);
        self.selected = None;
        let mut all: Vec<(String, bool)> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| {
                (e.file_name().to_string_lossy().into_owned(), Engine::at(&e.path()).is_some())
            })
            .filter(|(n, _)| !n.starts_with('.'))
            .collect();
        all.sort_by_key(|(n, _)| n.to_lowercase());
        self.entries = all;
    }

    /// Returns true when the shown folder is the one.
    fn ui(&mut self, ui: &mut Ui) -> bool {
        let mut enter = false;
        ui.horizontal(|ui| {
            let up = self.dir.parent().map(Path::to_path_buf);
            if widgets::icon_button(ui, icons::ARROW_UP, "Up one folder").clicked()
                && let Some(up) = up
            {
                self.go(&up);
            }
            let r = field(ui, "path", &mut self.text, "Folder", true);
            let to = dirs::expand(self.text.trim());
            enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if r.changed() && to.is_dir() && to != self.dir {
                let typed = self.text.clone();
                self.go(&to);
                self.text = typed;
            }
        });
        ui.add_space(4.0);
        let mut to = None;
        list(ui, 300.0, |ui| {
            for (i, (name, ws)) in self.entries.iter().enumerate() {
                let (icon, color, note) = match ws {
                    true => (icons::BOXES, theme::CORAL, "workspace"),
                    false => (icons::FOLDER, theme::TEXT3, ""),
                };
                let r = row(ui, icon, color, name, note, self.selected == Some(i));
                if r.double_clicked() {
                    to = Some(self.dir.join(name));
                } else if r.clicked() {
                    self.selected = Some(i);
                }
            }
            if self.entries.is_empty() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No folders in here").color(theme::FAINT))
                });
            }
        });
        if let Some(d) = to {
            self.go(&d);
        }
        enter && dirs::expand(self.text.trim()).is_dir()
    }

    fn chosen(&self) -> PathBuf {
        match self.selected.and_then(|i| self.entries.get(i)) {
            Some((n, _)) => self.dir.join(n),
            None => dirs::expand(self.text.trim()),
        }
    }
}

fn home() -> PathBuf {
    dirs::home().unwrap_or_else(|| PathBuf::from("/"))
}

impl Dialog {
    /// `at` is a target, and optionally a category and a folder from the root.
    pub fn new_file(app: &App, at: Option<(Label, Option<String>, Option<String>)>) -> Dialog {
        let (to, category, dir) = match at {
            Some(a) => a,
            None => match app
                .current_target()
                .filter(|l| app.target(l).is_some_and(|t| t.rule.is_some()))
            {
                Some(l) if app.view != crate::app::View::Files => (l, None, None),
                _ => {
                    let dir = app.folder.clone().unwrap_or_else(home);
                    return Dialog::plain_file(app, &dir, false);
                }
            },
        };
        let first = || {
            let ws = app.ws.as_ref()?;
            Some(ops::categories(ws, ws.target(&to)?.1).first()?.0.name.clone())
        };
        let category = category.or_else(first).unwrap_or_default();
        Dialog::NewFile(NewFile {
            to,
            category,
            at: dir,
            name: String::new(),
            preview: Preview::default(),
        })
    }

    pub fn plain_file(_: &App, dir: &Path, folder: bool) -> Dialog {
        Dialog::PlainFile { dir: dir.into(), folder, name: String::new(), error: String::new() }
    }

    pub fn include(app: &App, to: Label) -> Dialog {
        let files = app.ws.as_ref().and_then(|ws| {
            let (p, t) = ws.target(&to)?;
            let options = ops::categories(ws, t);
            let have = |f: &String| t.sources.iter().any(|s| s.path == *f);
            let fits = |f: &String| options.iter().any(|(c, _)| has_ext(c, f));
            let all = ws.package_files(&p.dir).into_iter().filter(|f| !have(f) && fits(f));
            Some(all.map(|f| (f, false)).collect())
        });
        Dialog::Include { to, files: files.unwrap_or_default(), filter: String::new() }
    }

    fn some_project(app: &App) -> String {
        let engine = app.ws.as_ref().map_or(Engine::Buck2, |w| w.engine);
        let mut all = app.templates.all.iter().flat_map(|t| t.projects.iter().map(move |p| (t, p)));
        let hit = all.find(|(_, p)| p.engine.is_none_or(|e| e == engine));
        hit.map(|(t, p)| format!("{}:{}", t.name, p.name)).unwrap_or_default()
    }

    /// `below` is the folder it will most likely go in.
    pub fn new_project(app: &App, below: &str) -> Dialog {
        let dir = if below.is_empty() { String::new() } else { format!("{below}/") };
        Dialog::NewProject(NewProject {
            dir,
            spec: Dialog::some_project(app),
            name: String::new(),
            fixed: false,
            preview: Preview::default(),
        })
    }

    pub fn new_target(app: &App, dir: &str) -> Dialog {
        Dialog::NewProject(NewProject {
            dir: dir.into(),
            spec: Dialog::some_project(app),
            name: String::new(),
            fixed: true,
            preview: Preview::default(),
        })
    }

    pub fn new_workspace(app: &App) -> Dialog {
        // Next to the last one is as good a guess as any.
        let near = recent::list().into_iter().find_map(|r| r.path.parent().map(Path::to_path_buf));
        let mut d = NewWorkspace {
            name: String::new(),
            place: dirs::shorten(&near.unwrap_or_else(home)),
            spec: Dialog::some_project(app),
            first: String::new(),
            error: String::new(),
        };
        // An open folder without a workspace is what this is most likely about.
        if let (Some(f), Some(ws)) = (&app.folder, &app.ws)
            && !ws.has_projects()
        {
            d.name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
            d.place = dirs::shorten(f.parent().unwrap_or(f));
        }
        Dialog::NewWorkspace(d)
    }

    pub fn open_folder(app: &App) -> Dialog {
        let at = app.folder.as_ref().and_then(|f| f.parent().map(Path::to_path_buf));
        Dialog::OpenFolder(Browser::new(&at.unwrap_or_else(home)))
    }

    pub fn recent(app: &App) -> Dialog {
        let mut all = recent::list();
        all.retain(|r| Some(&r.path) != app.folder.as_ref());
        Dialog::Recent { all, filter: String::new(), selected: 0 }
    }

    pub fn add_template() -> Dialog {
        Dialog::AddTemplate(Box::new(AddTemplate {
            source: String::new(),
            working: None,
            updating: None,
            asks: None,
            added: None,
            error: String::new(),
            note: String::new(),
            sure: None,
        }))
    }

    pub fn add_dep(from: Label) -> Dialog {
        Dialog::AddDep { from, picked: vec![], filter: String::new() }
    }

    pub fn add_package(from: Packages, to: Option<Label>) -> Dialog {
        let own = |(a, b): (&str, &str)| (a.to_string(), b.to_string());
        Dialog::AddPackage(Box::new(AddPackage {
            missing: packages::missing(&from).map(own),
            from,
            about: None,
            to,
            text: String::new(),
            changed: Instant::now(),
            asked: String::new(),
            working: None,
            found: vec![],
            error: String::new(),
            picked: None,
            version: String::new(),
            features: String::new(),
            details: Details::default(),
            learned: false,
        }))
    }

    /// For a package that is here already: its features.
    pub fn package(from: Packages, l: &Label, app: &App) -> Dialog {
        let mut d = Dialog::add_package(from, None);
        if let Dialog::AddPackage(a) = &mut d {
            a.text.clone_from(&l.name);
            a.picked = Some(l.name.clone());
            a.about = Some(l.name.clone());
            // The one project that uses it is the one this is about.
            let users = app.ws.as_ref().map(|ws| ws.dependents(l)).unwrap_or_default();
            a.to = if let [one] = &users[..] { Some(one.label.clone()) } else { None };
        }
        d
    }

    pub fn rename(app: &App, path: PathBuf) -> Dialog {
        let name =
            app.ws.as_ref().map_or_else(|| path.display().to_string(), |ws| ws.relative(&path));
        Dialog::Rename { what: What::Path(path), name, preview: Preview::default() }
    }

    pub fn rename_target(l: Label) -> Dialog {
        Dialog::Rename { name: l.name.clone(), what: What::Target(l), preview: Preview::default() }
    }

    pub fn delete(path: PathBuf) -> Dialog {
        Dialog::Remove {
            what: What::Path(path),
            files: true,
            force: false,
            preview: Preview::default(),
        }
    }

    pub fn remove_target(l: Label) -> Dialog {
        Dialog::Remove {
            what: What::Target(l),
            files: false,
            force: false,
            preview: Preview::default(),
        }
    }

    pub fn save_as(app: &App) -> Dialog {
        let dir = app.folder.clone().unwrap_or_else(home);
        Dialog::SaveAs {
            tab: app.active,
            path: format!("{}/", dirs::shorten(&dir)),
            error: String::new(),
        }
    }

    fn title(&self) -> (String, String) {
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        match self {
            Dialog::NewFile(f) => {
                ("New file".into(), format!("Added to {} and its build file", f.to))
            }
            Dialog::PlainFile { dir, folder: true, .. } => {
                ("New folder".into(), format!("In {}", dirs::shorten(dir)))
            }
            Dialog::PlainFile { dir, .. } => {
                ("New file".into(), format!("In {}, outside the build", dirs::shorten(dir)))
            }
            Dialog::Include { to, .. } => {
                ("Add existing files".into(), format!("Files {to} does not build yet"))
            }
            Dialog::NewProject(p) if p.fixed => ("New target".into(), format!("In {}", p.dir)),
            Dialog::NewProject(_) => {
                s("New project", "A folder with a build file, made from a template")
            }
            Dialog::NewWorkspace(_) => s("New workspace", "A folder buck2 can build things in"),
            Dialog::OpenFolder(_) => s("Open folder", ""),
            Dialog::Recent { .. } => s("Recent workspaces", ""),
            Dialog::AddTemplate(_) => {
                s("Templates", "From a folder, a git address, or github:someone/something")
            }
            Dialog::AddDep { from, .. } => {
                ("Add dependency".into(), format!("What does {from} need?"))
            }
            Dialog::AddPackage(a) if a.about.is_some() => {
                let name = a.about.as_deref().unwrap_or_default();
                (format!("Features of {name}"), format!("From {}", a.from.name))
            }
            Dialog::AddPackage(a) => {
                (format!("Add {}", a.from.label), format!("From {}, built with yours", a.from.name))
            }
            Dialog::RemovePackage { from, it } => {
                (format!("Remove {}", from.label), format!("{}, from {}", it.name, from.name))
            }
            Dialog::Rename { what: What::Path(_), .. } => {
                s("Rename or move", "Build files are updated to match")
            }
            Dialog::Rename { what: What::Target(l), .. } => ("Rename target".into(), l.to_string()),
            Dialog::Remove { what: What::Path(p), .. } => ("Delete".into(), dirs::shorten(p)),
            Dialog::Remove { what: What::Target(l), .. } => ("Remove target".into(), l.to_string()),
            Dialog::SaveAs { .. } => s("Save as", ""),
            Dialog::EndProgram { .. } => s("Still running", ""),
            Dialog::DebugInfo { .. } => s("Builds have no debug info", ""),
            Dialog::Condition { line, .. } => ("Breakpoint".into(), format!("line {}", *line + 1)),
            Dialog::Unsaved { .. } => s("Unsaved changes", ""),
            Dialog::Conflict { path } => ("Changed on disk".into(), dirs::shorten(path)),
        }
    }

    /// Returns false once it is done.
    fn ui(&mut self, ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) -> bool {
        match self {
            Dialog::NewFile(f) => f.ui(ui, app),
            Dialog::PlainFile { dir, folder, name, error } => {
                field(ui, "name", name, if *folder { "Folder name" } else { "File name" }, true);
                if !error.is_empty() {
                    ui.label(RichText::new(&*error).color(theme::RED));
                }
                let (go, cancel) = buttons(ui, "Create", !name.trim().is_empty());
                if go {
                    let path = dir.join(name.trim());
                    let made = match (path.exists(), *folder) {
                        (true, _) => Err(format!("{} already exists", name.trim())),
                        (_, true) => fs::create_dir_all(&path).map_err(|e| e.to_string()),
                        _ => {
                            let mut plan = Plan::default();
                            plan.writes.insert(path.clone(), String::new());
                            plan.open = Some(path.clone());
                            plan.apply().map(|()| app.applied(&plan))
                        }
                    };
                    match made {
                        Ok(()) => {
                            app.forget_listings();
                            app.reveal_file(&path);
                            return false;
                        }
                        Err(e) => *error = e,
                    }
                }
                !cancel
            }
            Dialog::Include { to, files, filter } => {
                field(ui, "filter", filter, "Filter", true);
                ui.add_space(2.0);
                let want = filter.trim().to_lowercase();
                list(ui, 280.0, |ui| {
                    for (f, on) in files.iter_mut().filter(|(f, _)| fuzzy(&want, f).is_some()) {
                        let icon = if *on { icons::CHECK } else { crate::projects::file_icon(f) };
                        let color = if *on { theme::CORAL } else { theme::FAINT };
                        if row(ui, icon, color, f, "", *on).clicked() {
                            *on = !*on;
                        }
                    }
                    if files.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.label("Every file that fits is already being built")
                        });
                    }
                });
                let picked: Vec<&String> =
                    files.iter().filter(|(_, on)| *on).map(|(f, _)| f).collect();
                let text =
                    if picked.is_empty() { "Add".into() } else { format!("Add {}", picked.len()) };
                let (go, cancel) = buttons(ui, &text, !picked.is_empty());
                if go {
                    let dir =
                        app.ws.as_ref().and_then(|ws| Some(ws.root.join(&ws.target(to)?.0.dir)));
                    let results: Vec<_> = picked
                        .iter()
                        .filter_map(|f| Some(dir.as_ref()?.join(f)))
                        .filter_map(|path| {
                            app.run(|ws| {
                                ops::add_file(ws, to, &path, None).map(|p| Plan { open: None, ..p })
                            })
                            .err()
                        })
                        .collect();
                    match results.is_empty() {
                        true => app.say(format!(
                            "Added {} to {to}",
                            crate::projects::plural(picked.len(), "file")
                        )),
                        false => app.fail(results.join("\n")),
                    }
                    return false;
                }
                !cancel
            }
            Dialog::NewProject(p) => p.ui(ui, app),
            Dialog::NewWorkspace(w) => w.ui(ui, app),
            Dialog::OpenFolder(b) => {
                let enter = b.ui(ui);
                let chosen = b.chosen();
                let name = chosen.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let (_, cancel) = {
                    let mut cancel = false;
                    let mut go = false;
                    ui.add_space(10.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        go = widgets::primary(ui, None, &format!("Open {name}"), chosen.is_dir())
                            .clicked();
                        cancel = ui.add(Button::new("Cancel").min_size(vec2(76.0, 30.0))).clicked();
                    });
                    if (go || enter) && !cancel {
                        app.open_folder(&chosen);
                        return false;
                    }
                    (go, cancel)
                };
                !cancel
            }
            Dialog::Recent { all, filter, selected } => {
                if field(ui, "filter", filter, "Filter", true).changed() {
                    *selected = 0;
                }
                let want = filter.trim().to_lowercase();
                let hits: Vec<&Recent> = all
                    .iter()
                    .filter(|r| {
                        fuzzy(&want, &r.name).or(fuzzy(&want, &r.path.to_string_lossy())).is_some()
                    })
                    .collect();
                let (up, down, enter) = ui.input(|i| {
                    (
                        i.key_pressed(Key::ArrowUp),
                        i.key_pressed(Key::ArrowDown),
                        i.key_pressed(Key::Enter),
                    )
                });
                if down && *selected + 1 < hits.len() {
                    *selected += 1;
                }
                if up {
                    *selected = selected.saturating_sub(1);
                }
                let mut open = hits.get(*selected).filter(|_| enter).map(|r| r.path.clone());
                ui.add_space(2.0);
                list(ui, 330.0, |ui| {
                    for (i, r) in hits.iter().enumerate() {
                        let there = r.path.is_dir();
                        let icon = if there { icons::BOXES } else { icons::ALERT };
                        let color = if there { theme::CORAL } else { theme::FAINT };
                        let note = format!("{}   {}", ago(r.opened), dirs::shorten(&r.path));
                        let res = row(ui, icon, color, &r.name, &note, i == *selected);
                        if i == *selected && (up || down) {
                            res.scroll_to_me(None);
                        }
                        if res.clicked() {
                            open = Some(r.path.clone());
                        }
                    }
                    if hits.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| ui.label("Nothing here"));
                    }
                });
                if let Some(p) = open {
                    app.open_folder(&p);
                    return false;
                }
                true
            }
            Dialog::AddTemplate(t) => t.ui(ui, app, acts),
            Dialog::AddDep { from, picked, filter } => {
                field(ui, "filter", filter, "Filter", true);
                ui.add_space(2.0);
                let want = filter.trim().to_lowercase();
                let options = app.ws.as_ref().map(|ws| can_need(ws, from)).unwrap_or_default();
                list(ui, 300.0, |ui| {
                    for (l, kind) in
                        options.iter().filter(|(l, _)| fuzzy(&want, &l.to_string()).is_some())
                    {
                        let on = picked.contains(l);
                        let icon = if on { icons::CHECK } else { kind_icon(*kind) };
                        if row(ui, icon, theme::kind(*kind), &l.name, &l.to_string(), on).clicked()
                        {
                            match on {
                                true => picked.retain(|p| p != l),
                                false => picked.push(l.clone()),
                            }
                        }
                    }
                    if options.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.label("There is no other library to depend on")
                        });
                    }
                });
                // One match left: Enter takes it.
                if picked.is_empty() && !want.is_empty() && ui.input(|i| i.key_pressed(Key::Enter))
                {
                    let mut left =
                        options.iter().filter(|(l, _)| fuzzy(&want, &l.to_string()).is_some());
                    picked.extend(
                        left.next().filter(|_| left.next().is_none()).map(|(l, _)| l.clone()),
                    );
                }
                let text =
                    if picked.len() > 1 { format!("Add {}", picked.len()) } else { "Add".into() };
                let (go, cancel) = buttons(ui, &text, !picked.is_empty());
                if go {
                    let mut notes = Vec::new();
                    for to in &*picked {
                        if let Err(e) = app.run(|ws| ops::add_dep(ws, from, to)) {
                            app.fail(e);
                            return false;
                        }
                        notes.extend(app.message.take().map(|m| m.text));
                    }
                    app.say(notes.join("\n"));
                    return false;
                }
                !cancel
            }
            Dialog::AddPackage(a) => a.ui(ui, app, acts),
            Dialog::RemovePackage { from, it } => {
                let users = app.ws.as_ref().map(|ws| ws.dependents(it)).unwrap_or_default();
                if users.is_empty() {
                    ui.label("Nothing uses it.");
                } else {
                    ui.label("It is taken out of these too:");
                    for t in users {
                        ui.label(RichText::new(t.label.to_string()).font(theme::mono(12.0)));
                    }
                }
                let (go, cancel) = buttons(ui, "Remove", !app.busy());
                if go {
                    let what = Change::Remove { name: it.name.clone() };
                    acts.push(Act::Packages(from.clone(), what));
                    return false;
                }
                !cancel
            }
            Dialog::Rename { what, name, preview } => {
                let what = &*what;
                let r = field(ui, "name", name, "", true);
                if r.gained_focus() {
                    // Typing replaces the name, not the folder or extension.
                    let start = name.rfind('/').map_or(0, |i| i + 1);
                    let end = name[start..]
                        .rfind('.')
                        .filter(|i| *i > 0)
                        .map_or(name.len(), |i| start + i);
                    select(ui, &r, name[..start].chars().count(), name[..end].chars().count());
                }
                let to = name.trim().to_string();
                let op = |ws: &Workspace| match what {
                    What::Path(p) => ops::rename(ws, p, &ops::resolve(&ws.root, Path::new(&to))),
                    What::Target(l) => ops::rename_target(ws, l, &to),
                };
                let same = match (what, &app.ws) {
                    (What::Path(p), Some(ws)) => ws.root.join(&to) == *p,
                    (What::Target(l), _) => l.name == to,
                    _ => false,
                };
                if let Some(ws) = &app.ws
                    && !same
                    && !to.is_empty()
                {
                    preview.update(to.clone(), || op(ws));
                    preview.show(ui);
                }
                let (go, cancel) = buttons(ui, "Rename", !same && preview.ok());
                if go {
                    match app.run(op) {
                        Ok(()) => return false,
                        Err(e) => preview.fail(e),
                    }
                }
                !cancel
            }
            Dialog::Remove { what, files, force, preview } => {
                let what = &*what;
                let used = match (what, &app.ws) {
                    (What::Target(l), Some(ws)) => ws.dependents(l).len(),
                    _ => 0,
                };
                if let What::Target(_) = what {
                    ui.checkbox(files, "Delete its files too");
                    if used > 0 {
                        ui.checkbox(
                            force,
                            format!("Also take it out of the {used} that depend on it"),
                        );
                    }
                } else {
                    ui.label("This cannot be undone from here.");
                }
                let (files, force) = (*files, *force);
                let op = |ws: &Workspace| match what {
                    What::Path(p) => ops::remove(ws, p, None, true),
                    What::Target(l) => ops::remove_target(ws, l, force, files),
                };
                if let Some(ws) = &app.ws {
                    preview.update(format!("{files}{force}"), || op(ws));
                }
                preview.show(ui);
                let text = if matches!(what, What::Path(_)) || files { "Delete" } else { "Remove" };
                let (go, cancel) = buttons(ui, text, preview.ok());
                if go {
                    match app.run(op) {
                        Ok(()) => return false,
                        Err(e) => preview.fail(e),
                    }
                }
                !cancel
            }
            Dialog::SaveAs { tab, path, error } => {
                field(ui, "path", path, "", true);
                if !error.is_empty() {
                    ui.label(RichText::new(&*error).color(theme::RED));
                }
                let (go, cancel) =
                    buttons(ui, "Save", !path.trim().is_empty() && !path.trim().ends_with('/'));
                if go {
                    let to = dirs::expand(path.trim());
                    match app.save_as(*tab, &to) {
                        Ok(()) => return false,
                        Err(e) => *error = e,
                    }
                }
                !cancel
            }
            Dialog::DebugInfo { how, label } => {
                let text = "The toolchains that come with buck2 leave it out, so nobody can tell \
                            which line a program is at. toolchains/BUCK can add it. After that, \
                            everything is built again once.";
                ui.add(Text::new(text).wrap());
                ui.add_space(10.0);
                let (mut go, mut without) = (false, false);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    go = widgets::primary(ui, None, "Add debug info", true).clicked();
                    let b = Button::new("Go on without").min_size(vec2(76.0, 30.0));
                    without = ui.add(b).clicked();
                });
                go |= !without && ui.input(|i| i.key_pressed(Key::Enter));
                if go {
                    match app.run(ops::add_debug_info) {
                        Ok(()) => acts.push(Act::Launch(*how, label.clone())),
                        Err(e) => app.fail(e),
                    }
                }
                if without {
                    app.running.without_info = true;
                    acts.push(Act::Launch(*how, label.clone()));
                }
                !go && !without
            }
            Dialog::Condition { path, line, condition } => {
                ui.label("Stop here only when this is true:");
                ui.add_space(4.0);
                let edit = TextEdit::singleline(condition)
                    .font(theme::mono(13.0))
                    .hint_text("count > 10")
                    .desired_width(f32::INFINITY);
                let r = ui.add(edit.margin(Margin::symmetric(8, 6)));
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                let (go, cancel) = buttons(ui, "Save", true);
                if go {
                    app.set_condition(path, *line, condition);
                }
                !go && !cancel
            }
            Dialog::EndProgram { id, name } => {
                ui.add(Text::new(format!("Closing this terminal ends {name}.")).wrap());
                let (go, cancel) = buttons(ui, "End it", true);
                if go {
                    app.panel.close(*id);
                }
                !go && !cancel
            }
            Dialog::Unsaved { tabs, quit } => {
                let names: Vec<&str> =
                    tabs.iter().filter_map(|i| Some(app.docs.get(*i)?.name.as_str())).collect();
                ui.label(format!("Save {} first?", names.join(", ")));
                ui.add_space(12.0);
                let mut answer = None;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary(ui, None, "Save", true).clicked()
                        || ui.input(|i| i.key_pressed(Key::Enter))
                    {
                        answer = Some(Some(true));
                    }
                    if ui.add(Button::new("Cancel").min_size(vec2(76.0, 30.0))).clicked() {
                        answer = Some(None);
                    }
                    if ui.add(Button::new("Throw away").min_size(vec2(76.0, 30.0))).clicked() {
                        answer = Some(Some(false));
                    }
                });
                let Some(answer) = answer else { return true };
                let Some(save) = answer else { return false };
                let mut order = tabs.clone();
                order.sort_unstable();
                for i in order.into_iter().rev() {
                    if save && !app.save(i) {
                        // It opened a question of its own, or said what went wrong.
                        return false;
                    }
                    app.drop_tab(i);
                }
                if *quit {
                    app.quitting = true;
                    ui.ctx().send_viewport_cmd(eframe::egui::ViewportCommand::Close);
                }
                false
            }
            Dialog::Conflict { path } => {
                ui.label("Something else changed this file while you were editing it.");
                ui.add_space(12.0);
                let mut answer = None;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(Button::new("Cancel").min_size(vec2(76.0, 30.0))).clicked() {
                        answer = Some(None);
                    }
                    if ui.add(Button::new("Keep mine").min_size(vec2(76.0, 30.0))).clicked() {
                        answer = Some(Some(true));
                    }
                    if ui
                        .add(Button::new("Take the one on disk").min_size(vec2(76.0, 30.0)))
                        .clicked()
                    {
                        answer = Some(Some(false));
                    }
                });
                let Some(answer) = answer else { return true };
                let i = app.docs.iter().position(|d| d.path.as_ref() == Some(path));
                if let (Some(mine), Some(i)) = (answer, i) {
                    let d = &mut app.docs[i];
                    d.conflict = false;
                    if mine {
                        app.save(i);
                    } else if let Err(e) = d.reload() {
                        app.fail(e.to_string());
                    }
                }
                false
            }
        }
    }
}

/// What `from` could depend on: the right sort, not there yet, no circles.
fn can_need(ws: &Workspace, from: &Label) -> Vec<(Label, Kind)> {
    let Some((_, t)) = ws.target(from) else { return vec![] };
    let accepts =
        t.rule.as_ref().map_or(vec![Kind::Library, Kind::Other], |(_, r)| r.deps_on.clone());
    ws.shown()
        .filter(|(_, o)| o.label != *from && accepts.contains(&o.kind))
        .filter(|(_, o)| !t.deps.iter().any(|d| d.label == o.label))
        .filter(|(_, o)| ws.dep_path(&o.label, from).is_none())
        .map(|(_, o)| (o.label.clone(), o.kind))
        .collect()
}

fn ago(epoch: u64) -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let s = now.saturating_sub(epoch);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

impl AddPackage {
    fn ui(&mut self, ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) -> bool {
        let Some(ws) = &app.ws else { return false };
        if let Some((program, how)) = &self.missing {
            ui.add(Text::new(format!("This needs {program}, which is not installed.")).wrap());
            if !how.is_empty() {
                label(ui, "Install it with");
                let code = RichText::new(how).font(theme::mono(12.0)).color(theme::TEXT);
                ui.add(Text::new(code).wrap());
                ui.add_space(4.0);
                if ui.button("Copy").clicked() {
                    acts.push(Act::Copy(how.clone()));
                }
            }
            let (again, cancel) = buttons(ui, "Look again", true);
            if again {
                let own = |(a, b): (&str, &str)| (a.to_string(), b.to_string());
                self.missing = packages::missing(&self.from).map(own);
            }
            return !cancel;
        }
        if !std::mem::replace(&mut self.learned, true) {
            acts.push(Act::Learn(Box::new(self.from.clone())));
            ui.ctx().request_repaint();
        }
        let wide = !self.from.info.is_empty() && ui.available_width() > 700.0;
        let room = (ui.ctx().content_rect().height() - 380.0).clamp(130.0, 400.0);
        let mut name = None;
        if wide {
            let all = ui.available_width();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let column = |ui: &mut Ui, width: f32, add: &mut dyn FnMut(&mut Ui)| {
                    let size = vec2(width, room + 190.0);
                    let look = eframe::egui::UiBuilder::new()
                        .id_salt(width.to_bits())
                        .max_rect(Rect::from_min_size(ui.cursor().min, size))
                        .layout(Layout::top_down(Align::Min));
                    ui.scope_builder(look, |ui| {
                        ui.set_min_size(size);
                        ui.set_max_width(width);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        add(ui);
                    });
                };
                column(ui, all * 0.42 - 10.0, &mut |ui| {
                    name = self.pick(ui, ws, room);
                    label(ui, "Version");
                    field(ui, "version", &mut self.version, "newest", false);
                });
                ui.add_space(20.0);
                // What we know of this one can be old news.
                match name.as_deref() {
                    Some(_) if app.servers.is_learning() => self.details.wait(),
                    name => self.look_up(ui.ctx(), ws, name),
                }
                column(ui, all * 0.58 - 10.0, &mut |ui| self.details(ui, acts));
            });
        } else {
            name = self.pick(ui, ws, room.min(250.0));
            ui.columns(2, |c| {
                label(&mut c[0], "Version");
                field(&mut c[0], "version", &mut self.version, "newest", false);
                label(&mut c[1], "Features");
                field(&mut c[1], "features", &mut self.features, "the usual ones", false);
            });
        }
        let d = &self.details;
        let listed = matches!(d.info, Some(Ok(_)));
        let (features, without, defaults) = if listed {
            // Of one that is here, only what is different.
            let before = d.here.as_ref().map_or(&[][..], |k| &k.asked);
            let not_in = |all: &[String], other: &[String]| -> Vec<String> {
                let new = all.iter().filter(|f| *f != info::DEFAULT && !other.contains(f));
                new.cloned().collect()
            };
            let usual = |all: &[String]| all.iter().any(|f| f == info::DEFAULT);
            let has = d.info.iter().flatten().any(|i| i.feature(info::DEFAULT).is_some());
            let was = d.here.is_none() || usual(before);
            let defaults = (has && usual(&d.on) != was).then_some(!was);
            (not_in(&d.on, before).join(","), not_in(before, &d.on), defaults)
        } else {
            let all = self.features.split([',', ' ']).filter(|f| !f.is_empty());
            (all.collect::<Vec<_>>().join(","), vec![], None)
        };
        let version = self.version.trim().to_string();
        let uses = |to: &Label, n: &str| {
            let it = packages::label(ws, &self.from, n);
            ws.target(to).is_some_and(|(_, t)| t.deps.iter().any(|d| d.label == it))
        };
        // Here, and used by who it is for, or for nobody: then it is about features.
        let settled = name
            .as_ref()
            .is_some_and(|n| d.here.is_some() && self.to.as_ref().is_none_or(|to| uses(to, n)));
        let changes = !features.is_empty()
            || !without.is_empty()
            || defaults.is_some()
            || !version.is_empty();
        let go = match &name {
            Some(n) if settled => format!("Change {n}"),
            Some(n) => format!("Add {n}"),
            None => "Add".into(),
        };
        let ready = name.is_some() && !app.busy() && (!settled || changes);
        let (go, cancel) = buttons(ui, &go, ready);
        if go && let Some(name) = name {
            let to = self.to.clone();
            let what = Change::Add { name, version, features, without, defaults, to };
            acts.push(Act::Packages(Box::new(self.from.clone()), what));
            return false;
        }
        !cancel
    }

    /// Who it is for, and what. Returns the name of what is picked.
    fn pick(&mut self, ui: &mut Ui, ws: &Workspace, height: f32) -> Option<String> {
        label(ui, "For");
        let shown = self.to.as_ref().map_or("Nothing yet".into(), Label::to_string);
        ComboBox::from_id_salt("for").width(ui.available_width()).selected_text(shown).show_ui(
            ui,
            |ui| {
                let fits = |t: &skedit_core::workspace::Target| {
                    ws.registry(t).is_some_and(|r| r.dir == self.from.dir)
                };
                for (_, t) in ws.shown().filter(|(_, t)| fits(t)) {
                    let text = t.label.to_string();
                    ui.selectable_value(&mut self.to, Some(t.label.clone()), text);
                }
                ui.selectable_value(&mut self.to, None, "Nothing yet");
            },
        );
        ui.add_space(4.0);
        let hint = format!("Search {}", self.from.name);
        if field(ui, "search", &mut self.text, &hint, true).changed() {
            self.changed = Instant::now();
            self.picked = None;
        }
        let text = self.text.trim().to_string();
        // Searching while someone is still typing is no use to anyone.
        let pause = Duration::from_millis(400);
        if text.len() > 1 && text != self.asked && self.working.is_none() {
            if self.changed.elapsed() >= pause {
                let (tx, rx) = channel();
                let (from, root, ctx) = (self.from.clone(), ws.root.clone(), ui.ctx().clone());
                self.asked.clone_from(&text);
                self.working = Some(rx);
                let what = text.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(packages::search(&from, &root, &what));
                    ctx.request_repaint();
                });
            } else {
                ui.ctx().request_repaint_after(pause);
            }
        }
        if let Some(r) = self.working.as_ref().and_then(|w| w.try_recv().ok()) {
            self.working = None;
            (self.found, self.error) = match r {
                Ok(f) => (f, String::new()),
                Err(e) => (vec![], e),
            };
        }
        let have: Vec<&Label> = packages::list(ws, &self.from).collect();
        let near: Vec<&Label> = have
            .iter()
            .copied()
            .filter(|l| fuzzy(&text.to_lowercase(), &l.name).is_some())
            .collect();
        ui.add_space(2.0);
        list(ui, height, |ui| {
            let amber = theme::kind(Kind::Other);
            for l in &near {
                let on = self.picked.as_ref() == Some(&l.name);
                let note = format!("{}  already here", packages::version(ws, l));
                if row(ui, icons::CHECK, theme::OLIVE, &l.name, &note, on).clicked() {
                    self.picked = Some(l.name.clone());
                }
            }
            for f in self.found.iter().filter(|f| !near.iter().any(|l| l.name == f.name)) {
                let on = self.picked.as_ref() == Some(&f.name);
                let note = format!("{}  {}", f.version, f.about);
                let r = row(ui, icons::PACKAGE, amber, &f.name, &note, on);
                if r.on_hover_text(&f.about).clicked() {
                    self.picked = Some(f.name.clone());
                }
            }
            if near.is_empty() && self.found.is_empty() {
                let text = match (&self.working, text.len() > 1, self.error.is_empty()) {
                    (_, _, false) => self.error.clone(),
                    (Some(_), ..) => "Searching…".into(),
                    (_, true, _) if text == self.asked => "Nothing by that name".into(),
                    (_, true, _) => "Searching…".into(),
                    _ => "Type a name, or what it should do".into(),
                };
                ui.add_space(20.0);
                ui.vertical_centered(|ui| ui.label(RichText::new(text).color(theme::FAINT)));
            }
        });
        // A name typed in full is as good as one picked.
        let exact = || self.found.iter().find(|f| f.name == text).map(|f| f.name.clone());
        self.picked.clone().or_else(exact)
    }

    /// Finds out about the package that is picked, unless that was done.
    fn look_up(&mut self, ctx: &Context, ws: &Workspace, name: Option<&str>) {
        let d = &mut self.details;
        if let Some(r) = d.working.as_ref().and_then(|w| w.try_recv().ok()) {
            d.working = None;
            d.on = match (&r, &d.here) {
                (_, Some(k)) => k.asked.clone(),
                (Ok(i), _) if i.feature(info::DEFAULT).is_some() => vec![info::DEFAULT.into()],
                _ => vec![],
            };
            d.info = Some(r);
        }
        let Some(name) = name else {
            *d = Details::default();
            return;
        };
        let it = packages::label(ws, &self.from, name);
        let here = ws.known.get(&it);
        let version = match self.version.trim() {
            "" => here.map_or("", |k| k.version.as_str()),
            v => v,
        };
        let unsure = here.is_none() && ws.target(&it).is_some();
        let here = here.cloned().or_else(|| unsure.then(Known::default));
        let same = d.of.0 == name && d.here == here;
        if same && d.of.1 == version {
            d.changed = None;
            return;
        }
        // Someone is typing a version.
        let pause = Duration::from_millis(500);
        if same && d.changed.get_or_insert_with(Instant::now).elapsed() < pause {
            ctx.request_repaint_after(pause);
            return;
        }
        let (tx, rx) = channel();
        *d = Details {
            of: (name.into(), version.into()),
            working: Some(rx),
            here,
            unsure,
            shared: ws.dependents(&it).iter().map(|t| t.label.clone()).collect(),
            ..Details::default()
        };
        let (from, root, ctx) = (self.from.clone(), ws.root.clone(), ctx.clone());
        let (name, version) = d.of.clone();
        std::thread::spawn(move || {
            let _ = tx.send(info::ask(&from, &root, &name, &version));
            ctx.request_repaint();
        });
    }

    /// The right half: where the package lives, and its features.
    fn details(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let faint = |ui: &mut Ui, text: &str| {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).color(theme::FAINT)));
        };
        let d = &mut self.details;
        let i = match &d.info {
            None if d.waiting => return faint(ui, "Asking what is on already…"),
            None if d.working.is_some() => return faint(ui, &format!("Asking about {}…", d.of.0)),
            None => return faint(ui, &format!("Pick a {} to see what it can do", self.from.label)),
            Some(Err(e)) => {
                ui.add_space(4.0);
                ui.add(Text::new(RichText::new(e).color(theme::RED)).wrap());
                label(ui, "Features");
                field(ui, "features", &mut self.features, "the usual ones", false);
                return;
            }
            Some(Ok(i)) => i,
        };
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(&i.name).font(theme::bold(16.0)).color(theme::TEXT));
            let more = format!("{}  {}", i.version, i.license);
            ui.add(
                Text::new(RichText::new(more).font(theme::mono(11.5)).color(theme::TEXT3))
                    .truncate(),
            );
        });
        if !i.about.is_empty() {
            let mut job = eframe::egui::text::LayoutJob::simple(
                i.about.clone(),
                theme::ui(13.0),
                theme::TEXT2,
                ui.available_width(),
            );
            job.wrap.max_rows = 3;
            ui.add(Text::new(job)).on_hover_text(&i.about);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for l in &i.links {
                link_button(ui, l, acts);
            }
        });
        ui.add_space(8.0);
        if i.features.is_empty() {
            ui.label(RichText::new("It has no features to choose from.").color(theme::TEXT3));
            return;
        }
        let on = i.turned_on(&d.on);
        // What is on whatever we do, and who wants that.
        let mut others: HashMap<&str, &str> = HashMap::new();
        for (feature, by) in d.here.iter().flat_map(|k| &k.others) {
            for f in i.turned_on(std::slice::from_ref(feature)).into_keys() {
                others.entry(f).or_insert(by);
            }
        }
        // Nobody asks for these by name, and still they are on.
        if let Some(k) = &d.here {
            let ours = i.turned_on(&k.asked);
            for f in k.features.iter().filter(|f| !ours.contains_key(f.as_str())) {
                others.entry(f).or_insert("something else here");
            }
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Features").size(12.5).color(theme::TEXT3));
            let n = i
                .features
                .iter()
                .filter(|f| [&on, &others].iter().any(|all| all.contains_key(f.name.as_str())));
            let text = format!("{} of {} on", n.count(), i.features.len());
            ui.label(RichText::new(text).font(theme::mono(11.0)).color(theme::FAINT));
        });
        let shared: Vec<String> = d
            .shared
            .iter()
            .filter(|l| Some(*l) != self.to.as_ref())
            .map(Label::to_string)
            .collect();
        if d.unsure {
            let text = "Could not find out which of these are on now. You can only add some.";
            ui.label(RichText::new(text).size(12.0).color(theme::AMBER));
        }
        if !shared.is_empty() {
            let text =
                format!("Also used by {}. Features are the same for all.", shared.join(", "));
            let text = RichText::new(text).size(12.0).color(theme::AMBER);
            ui.add(Text::new(text).truncate());
        }
        if i.features.len() > 10 {
            field(ui, "filter", &mut d.filter, "Filter", false);
        }
        ui.add_space(2.0);
        let words = d.filter.trim().to_lowercase();
        let fits = |f: &&Feature| {
            f.name.to_lowercase().contains(&words) || f.about.to_lowercase().contains(&words)
        };
        let mut flip = None;
        let height = (ui.available_height() - 12.0).max(80.0);
        list(ui, height, |ui| {
            let mut plumbing = false;
            for f in i.features.iter().filter(fits) {
                if f.is_plumbing() && !plumbing {
                    plumbing = true;
                    ui.add_space(6.0);
                    let text = RichText::new("  Packages it can use").size(11.5);
                    ui.label(text.color(theme::FAINT));
                    ui.add_space(2.0);
                }
                let state = match on.get(f.name.as_str()) {
                    Some(by) if *by == f.name => Tick::On,
                    Some(by) => Tick::By(by),
                    None => others.get(f.name.as_str()).map_or(Tick::Off, |by| Tick::For(by)),
                };
                if feature_row(ui, i, f, state) {
                    flip = Some(f.name.clone());
                }
            }
        });
        if let Some(f) = flip {
            match d.on.iter().position(|o| *o == f) {
                Some(at) => drop(d.on.remove(at)),
                None => d.on.push(f),
            }
        }
    }
}

impl Details {
    fn wait(&mut self) {
        *self = Details { waiting: true, ..Details::default() };
    }
}

enum Tick<'a> {
    Off,
    On,
    /// Another feature does that.
    By(&'a str),
    /// Another package in the workspace needs it.
    For(&'a str),
}

/// Returns true when it is to be turned on or off.
fn feature_row(ui: &mut Ui, i: &Info, f: &Feature, state: Tick) -> bool {
    let height = if f.about.is_empty() { 26.0 } else { 43.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    // There can be thousands.
    if !ui.is_rect_visible(rect) {
        return false;
    }
    if r.hovered() {
        ui.painter().rect_filled(rect, 5, theme::HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let y = rect.top() + 13.0;
    let b = Rect::from_center_size(pos2(rect.left() + 15.0, y), vec2(15.0, 15.0));
    let (fill, line, tick) = match state {
        Tick::Off => (theme::WINDOW, theme::BORDER_STRONG, None),
        Tick::On => (theme::CORAL, theme::CORAL, Some(theme::WINDOW)),
        Tick::By(_) => (theme::CORAL_DIM, theme::CORAL_DIM, Some(theme::CORAL)),
        Tick::For(_) => (theme::HOVER, theme::HOVER, Some(theme::OLIVE)),
    };
    ui.painter().rect(b, 4, fill, Stroke::new(1.0, line), StrokeKind::Inside);
    if let Some(c) = tick {
        icons::paint(ui.painter(), icons::CHECK, b.center(), 11.0, c);
    }
    let (x, right) = (rect.left() + 32.0, rect.right() - 8.0);
    let color = if matches!(state, Tick::Off) { theme::TEXT2 } else { theme::TEXT };
    let name = widgets::fit(ui, &f.name, theme::mono(12.5), color, right - x);
    let width = name.size().x;
    ui.painter().galley(pos2(x, y - name.size().y / 2.0), name, color);
    let effect = f.effect(i);
    let side = match state {
        Tick::By(by) => format!("on with {by}"),
        Tick::For(by) => format!("needed by {by}"),
        _ => effect.clone(),
    };
    let side = widgets::fit(ui, &side, theme::ui(11.5), theme::FAINT, right - x - width - 12.0);
    ui.painter().galley(pos2(x + width + 12.0, y - side.size().y / 2.0), side, theme::FAINT);
    if !f.about.is_empty() {
        let line = f.about.replace('\n', " ");
        let about = widgets::fit(ui, &line, theme::ui(12.0), theme::TEXT3, right - x);
        ui.painter().galley(pos2(x, rect.top() + 22.0), about, theme::TEXT3);
    }
    let all: Vec<&str> = [&*f.about, &*effect].into_iter().filter(|t| !t.is_empty()).collect();
    let r = if all.is_empty() { r } else { r.on_hover_text(all.join("\n\n")) };
    r.clicked()
}

/// Opens a page. Right-click to copy where that is.
fn link_button(ui: &mut Ui, l: &Link, acts: &mut Vec<Act>) {
    let text = RichText::new(format!("      {}", l.label)).size(12.5);
    let r = ui.add(Button::new(text).min_size(vec2(0.0, 26.0)));
    let at = pos2(r.rect.left() + 15.0, r.rect.center().y);
    icons::paint(ui.painter(), icons::EXTERNAL, at, 12.0, theme::TEXT3);
    let r = r.on_hover_text(&l.url).on_hover_cursor(CursorIcon::PointingHand);
    if r.clicked() {
        acts.push(Act::Browse(l.url.clone()));
    }
    r.context_menu(|ui| {
        if widgets::item(ui, widgets::MenuItem::new(icons::COPY, "Copy link")) {
            acts.push(Act::Copy(l.url.clone()));
        }
    });
}

impl NewFile {
    fn ui(&mut self, ui: &mut Ui, app: &mut App) -> bool {
        let Some(ws) = &app.ws else { return false };
        label(ui, "Project");
        let before = self.to.clone();
        ComboBox::from_id_salt("to")
            .width(ui.available_width())
            .selected_text(self.to.to_string())
            .show_ui(ui, |ui| {
                for (_, t) in ws.targets().filter(|(_, t)| t.rule.is_some()) {
                    ui.selectable_value(&mut self.to, t.label.clone(), t.label.to_string());
                }
            });
        let Some((p, t)) = ws.target(&self.to) else { return false };
        let options = ops::categories(ws, t);
        if self.to != before {
            self.at = None;
        }
        // "foo.h" is a header, whatever was picked.
        let fits = |c: &template::Category| has_ext(c, self.name.trim());
        let current = options.iter().find(|(c, _)| c.name == self.category);
        if self.name.contains('.')
            && !current.is_some_and(|(c, _)| fits(c))
            && let Some((c, _)) = options.iter().find(|(c, _)| fits(c))
        {
            self.category.clone_from(&c.name);
        }
        if !options.iter().any(|(c, _)| c.name == self.category) {
            self.category = options.first().map(|(c, _)| c.name.clone()).unwrap_or_default();
        }
        if options.len() > 1 {
            label(ui, "Sort of file");
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let width = (ui.available_width() - gap * (options.len() - 1) as f32)
                    / options.len() as f32;
                for (c, _) in &options {
                    let exts =
                        c.exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join("  ");
                    let ext = c.exts.first().map_or("", String::as_str);
                    let icon = crate::projects::file_icon(&format!("x.{ext}"));
                    if tile(
                        ui,
                        width.max(120.0),
                        icon,
                        theme::SLATE,
                        &c.label,
                        &exts,
                        c.name == self.category,
                    ) {
                        self.category.clone_from(&c.name);
                        // A category's files have a home of their own.
                        self.at = None;
                        let stem = self.name.trim().rsplit_once('.').map(|(s, _)| s.to_string());
                        if let Some(s) = stem {
                            self.name = s;
                        }
                    }
                }
            });
        }
        let home = options.iter().find(|(c, _)| c.name == self.category);
        let ext = home.and_then(|(c, _)| c.exts.first()).cloned().unwrap_or_default();
        let dir = self.at.clone().unwrap_or_else(|| join(&p.dir, home.map_or("", |(_, d)| d)));
        label(ui, &format!("Name, in {dir}/"));
        field(ui, "name", &mut self.name, &format!("something.{ext}"), true);

        let (to, category) = (self.to.clone(), self.category.clone());
        let path = ops::resolve(&ws.root.join(&dir), Path::new(self.name.trim()));
        let op = |ws: &Workspace| ops::add_file(ws, &to, &path, Some(&category));
        if self.name.trim().is_empty() {
            self.preview = Preview::default();
        } else {
            self.preview.update(format!("{to} {category} {}", path.display()), || op(ws));
            self.preview.show(ui);
        }
        let (go, cancel) = buttons(ui, "Add", self.preview.ok());
        if go {
            match app.run(op) {
                Ok(()) => return false,
                Err(e) => self.preview.fail(e),
            }
        }
        !cancel
    }
}

impl NewProject {
    fn ui(&mut self, ui: &mut Ui, app: &mut App) -> bool {
        let Some(ws) = &app.ws else { return false };
        pick_project(ui, &app.templates, ws.engine, &mut self.spec, false);
        if !self.fixed {
            label(ui, "Folder");
            let r = field(ui, "dir", &mut self.dir, "libs/something", true);
            if r.gained_focus() {
                let end = self.dir.chars().count();
                select(ui, &r, end, end);
            }
        }
        label(ui, "Name of the target");
        let dir = self.dir.trim().trim_matches('/').to_string();
        let suffix =
            ws.templates.project(&self.spec, ws.engine).map_or("", |(_, p)| p.suffix.as_str());
        let usual = format!("{}{suffix}", dir.rsplit('/').next().unwrap_or(""));
        field(ui, "name", &mut self.name, &usual, self.fixed);

        let spec = self.spec.clone();
        let name = Some(self.name.trim().to_string()).filter(|n| !n.is_empty());
        let op = |ws: &Workspace| ops::new_project(ws, &dir, &spec, name.as_deref(), &[]);
        if dir.is_empty() || self.dir.trim().ends_with('/') {
            self.preview = Preview::default();
        } else {
            self.preview.update(format!("{dir} {spec} {name:?}"), || op(ws));
            self.preview.show(ui);
        }
        let (go, cancel) = buttons(ui, "Create", self.preview.ok());
        if go {
            match app.run(op) {
                Ok(()) => return false,
                Err(e) => self.preview.fail(e),
            }
        }
        !cancel
    }
}

/// Sets the selection of a text field, in characters.
fn select(ui: &Ui, r: &Response, from: usize, to: usize) {
    use eframe::egui::text::{CCursor, CCursorRange};
    let mut state = TextEdit::load_state(ui.ctx(), r.id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(from), CCursor::new(to))));
    state.store(ui.ctx(), r.id);
}

impl NewWorkspace {
    fn ui(&mut self, ui: &mut Ui, app: &mut App) -> bool {
        label(ui, "Name");
        field(ui, "name", &mut self.name, "my-workspace", true);
        label(ui, "Where");
        field(ui, "place", &mut self.place, "~", false);
        label(ui, "Start with");
        pick_project(ui, &app.templates, Engine::Buck2, &mut self.spec, true);
        let root = dirs::expand(self.place.trim()).join(self.name.trim());
        let usual = ops::first_project(Path::new(self.name.trim()));
        if !self.spec.is_empty() {
            label(ui, "In the folder");
            field(ui, "first", &mut self.first, &usual, false);
        }
        let first = Some(self.first.trim()).filter(|f| !f.is_empty()).unwrap_or(&usual);
        ui.add_space(2.0);
        let (text, color) = match self.error.is_empty() {
            true => (dirs::shorten(&root), theme::FAINT),
            false => (self.error.clone(), theme::RED),
        };
        ui.add(Text::new(RichText::new(text).size(12.5).color(color)).wrap());
        let ready = !self.name.trim().is_empty();
        let (go, cancel) = buttons(ui, "Create", ready);
        if go {
            let project = Some((first, self.spec.as_str())).filter(|(_, s)| !s.is_empty());
            match ops::new_workspace(&root, app.templates.clone(), project) {
                Ok((ws, plan)) => {
                    app.open_folder(&ws.root);
                    app.say(format!("Workspace ready in {}", dirs::shorten(&ws.root)));
                    if let Some(p) = &plan.open {
                        app.open(p);
                    }
                    return false;
                }
                Err(e) => self.error = e,
            }
        }
        !cancel
    }
}

impl AddTemplate {
    /// Fetching can take a while, so that is for another thread.
    fn update(&mut self, ctx: &Context, t: &Template, agreed: Option<String>) {
        if self.updating.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let (ctx, old) = (ctx.clone(), t.clone());
        std::thread::spawn(move || {
            let _ = tx.send(template::update(&old, agreed.as_deref()));
            ctx.request_repaint();
        });
        self.updating = Some((t.clone(), rx));
        self.note = format!("Updating {}", t.name);
        self.error.clear();
    }

    fn commands(ui: &mut Ui, t: &Template) {
        let all = t.commands();
        if all.is_empty() {
            ui.label("It runs no programs.");
            return;
        }
        ui.label("It runs these programs when you open or format its files:");
        for c in all {
            ui.label(RichText::new(format!("    {c}")).font(theme::mono(12.0)).color(theme::AMBER));
        }
    }

    fn ui(&mut self, ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) -> bool {
        if let Some(a) = &self.added {
            ui.label(
                RichText::new(format!("{} is here", a.template.name))
                    .font(theme::bold(14.0))
                    .color(theme::TEXT),
            );
            ui.label(&a.template.description);
            ui.add_space(6.0);
            AddTemplate::commands(ui, &a.template);
            for w in &a.template.warnings {
                ui.label(RichText::new(w).color(theme::AMBER));
            }
            ui.add_space(12.0);
            let mut done = None;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary(ui, None, "Use it", true).clicked() {
                    done = Some(true);
                }
                if ui.add(Button::new("Remove it again").min_size(vec2(76.0, 30.0))).clicked() {
                    done = Some(false);
                }
            });
            if let Some(keep) = done {
                if !keep && let Err(e) = fs::remove_dir_all(&a.dir) {
                    app.fail(e.to_string());
                }
                self.added = None;
                self.source.clear();
                app.reload_templates();
            }
            return true;
        }
        let done = self.updating.as_ref().and_then(|(t, w)| Some((t.clone(), w.try_recv().ok()?)));
        if let Some((t, r)) = done {
            self.updating = None;
            self.note.clear();
            match r {
                Ok(Updated::Done(n)) => self.note = n,
                Ok(Updated::Asks { commands, version }) => {
                    self.asks = Some((t, commands, version));
                }
                Err(e) => self.error = e,
            }
            app.reload_templates();
        }
        if let Some((t, commands, version)) = &self.asks {
            ui.label(
                RichText::new(format!("The new {} wants to run more", t.name))
                    .font(theme::bold(14.0))
                    .color(theme::TEXT),
            );
            ui.add_space(6.0);
            ui.label("It has these programs, and the one you have does not:");
            for c in commands {
                let text = RichText::new(format!("    {c}"));
                ui.add(Text::new(text.font(theme::mono(12.0)).color(theme::AMBER)).wrap());
            }
            ui.add_space(12.0);
            let mut answer = None;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary(ui, None, "Update", true).clicked() {
                    answer = Some(true);
                }
                if ui.add(Button::new("Keep mine").min_size(vec2(76.0, 30.0))).clicked() {
                    answer = Some(false);
                }
            });
            if let Some(yes) = answer {
                let (t, version) = (t.clone(), version.clone());
                self.asks = None;
                if yes {
                    self.update(ui.ctx(), &t, Some(version));
                }
            }
            return true;
        }
        if let Some(r) = self.working.as_ref().and_then(|w| w.try_recv().ok()) {
            self.working = None;
            match r {
                Ok(a) => self.added = Some(a),
                Err(e) => self.error = e,
            }
        }
        let busy = self.working.is_some();
        ui.horizontal(|ui| {
            let id = ui.scope_id().with("source");
            let r = ui.add_enabled(
                !busy,
                TextEdit::singleline(&mut self.source)
                    .id(id)
                    .hint_text("github:someone/something")
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(ui.available_width() - 90.0),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let text = if busy { "Fetching" } else { "Add" };
            let ready = !busy && !self.source.trim().is_empty();
            if widgets::primary(ui, None, text, ready).clicked() || (enter && ready) {
                let (tx, rx) = channel();
                let (source, ctx) = (self.source.trim().to_string(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let _ = tx.send(template::add(&source));
                    ctx.request_repaint();
                });
                self.working = Some(rx);
                self.error.clear();
            }
        });
        for (text, color) in [(&self.error, theme::RED), (&self.note, theme::TEXT3)] {
            if !text.is_empty() {
                ui.add(Text::new(RichText::new(text).color(color)).wrap());
            }
        }
        ui.add_space(8.0);
        let mut close = false;
        ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
            for t in &app.templates.clone().all {
                Frame::new()
                    .fill(theme::PANEL)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new(&t.name)
                                        .font(theme::bold(13.5))
                                        .color(theme::TEXT),
                                );
                                ui.label(
                                    RichText::new(&t.description).size(12.0).color(theme::TEXT3),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let sure = self.sure.as_ref() == Some(&t.dir);
                                if ui.button(if sure { "Really?" } else { "Remove" }).clicked() {
                                    if sure {
                                        if let Err(e) = fs::remove_dir_all(&t.dir) {
                                            self.error = e.to_string();
                                        }
                                        app.reload_templates();
                                    } else {
                                        self.sure = Some(t.dir.clone());
                                    }
                                }
                                if t.dir.join(".git").exists() && ui.button("Update").clicked() {
                                    self.update(ui.ctx(), t, None);
                                }
                                if ui.button("Edit").clicked() {
                                    // People who fix colours want this one too.
                                    if let [l] = &t.languages[..]
                                        && let Some(s) = &l.syntax_file
                                    {
                                        acts.push(Act::Open(t.dir.join(s)));
                                    }
                                    acts.push(Act::Open(t.dir.join(template::MANIFEST)));
                                    close = true;
                                }
                            });
                        });
                    });
            }
        });
        !close
    }
}

pub fn show(ctx: &Context, app: &mut App, acts: &mut Vec<Act>) {
    let Some(mut d) = app.dialog.take() else { return };
    let (title, sub) = d.title();
    let width: f32 = match &d {
        Dialog::NewProject(_) | Dialog::NewWorkspace(_) => 680.0,
        Dialog::AddPackage(a) if a.missing.is_none() && !a.from.info.is_empty() => 920.0,
        Dialog::Unsaved { .. } | Dialog::Conflict { .. } | Dialog::EndProgram { .. } => 440.0,
        Dialog::DebugInfo { .. } | Dialog::Condition { .. } => 440.0,
        _ => 540.0,
    };
    let width = width.min(ctx.content_rect().width() - 60.0);
    let frame = Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
        .corner_radius(12)
        .shadow(ctx.global_style().visuals.window_shadow)
        .inner_margin(20);
    let r = Modal::new(Id::unique(("dialog", &title))).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        let (head, _) = ui.allocate_exact_size(
            vec2(width, if sub.is_empty() { 26.0 } else { 44.0 }),
            Sense::hover(),
        );
        widgets::text_at(ui, head.min, Align2::LEFT_TOP, &title, theme::bold(17.0), theme::TEXT);
        let sub = widgets::fit(ui, &sub, theme::ui(12.5), theme::TEXT3, width - 30.0);
        ui.painter().galley(head.min + vec2(0.0, 24.0), sub, theme::TEXT3);
        let x = Rect::from_min_size(pos2(head.right() - 22.0, head.top() - 2.0), vec2(26.0, 26.0));
        let mut corner = ui.new_child(eframe::egui::UiBuilder::new().max_rect(x));
        let close = widgets::icon_button(&mut corner, icons::X, "Close").clicked();
        ui.add_space(6.0);
        d.ui(ui, app, acts) && !close
    });
    let open = r.inner && !r.should_close();
    // The dialog may have opened another one in its place.
    if open && app.dialog.is_none() {
        app.dialog = Some(d);
    } else if !open {
        // Forget which field had the keyboard, for next time.
        ctx.data_mut(|m| m.remove_by_type::<bool>());
        app.focus_editor = true;
    }
}
