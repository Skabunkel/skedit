//! The editor's state, and what every command does to it.

use crate::checks::{Checks, Fixing};
use crate::commands::Cmd;
use crate::debug::{How, Running};
use crate::dialogs::Dialog;
use crate::doc::{self, Doc};
use crate::graph::GraphView;
use crate::lang::{From, Servers};
use crate::languages::Languages;
use crate::launch::{self, Mailbox, Want};
use crate::palette::{Palette, Spot};
use crate::panel::{Panel, Slot};
use crate::refactor::{Asked, Renaming, Wide};
use crate::symbols::Symbols;
use crate::theme;
use crate::tree::Tree;
use eframe::egui::{Context, Pos2, UserAttentionType, ViewportCommand};
use skedit_core::buffer::Search;
use skedit_core::build::{self, Job, Output, Verb};
use skedit_core::dap::Step;
use skedit_core::engine::Engine;
use skedit_core::lsp::{Completion, Event};
use skedit_core::ops::{self, Plan};
use skedit_core::packages::{self, Change};
use skedit_core::template::{Kind, Packages, SETTINGS_EXAMPLE, Settings, Templates};
use skedit_core::workspace::{Label, Target, Workspace, main_target};
use skedit_core::{dirs, recent};
use std::collections::HashMap;
use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Projects,
    Files,
    Build,
    Debug,
}

/// What the last build said about a target.
#[derive(Clone, Copy, PartialEq)]
pub enum Built {
    Running,
    Ok(Duration),
    Failed,
    /// Built, but its sources have changed since.
    Stale,
}

pub struct Message {
    pub text: String,
    pub error: bool,
    pub since: Instant,
}

/// Something a panel wants done once it has finished drawing.
pub enum Act {
    Cmd(Cmd),
    Open(PathBuf),
    OpenAt(PathBuf, u64, u64),
    Tab(usize),
    CloseTab(usize),
    CloseOthers(usize),
    Dialog(Dialog),
    Build(Verb, Vec<Label>),
    Select(Label),
    EditBuildFile(Label),
    RemoveDep(Label, Label),
    Packages(Box<Packages>, Change),
    Exclude(PathBuf, Label),
    Include(PathBuf),
    Copy(String),
    ShowInFiles(PathBuf),
    ShowInProjects(PathBuf),
    /// Go to a line of an open file.
    Line(Option<PathBuf>, u64, u64),
    /// Somewhere picked from a list.
    Spot(Spot),
    ReplaceOne,
    ReplaceAll,
    Search(bool),
    OpenFolder(PathBuf),
    NewTerminal(Option<PathBuf>),
    CloseTerminal(u64),
    /// Brings a line of a terminal to the top.
    ScrollTerminal(u64, i64),
    Launch(How, Label),
    /// Adds or removes one.
    Breakpoint(PathBuf, u32),
    Watch(String),
    /// Finds out what is on a list of packages, unless we know.
    Learn(Box<Packages>),
    /// Opens a page in the browser.
    Browse(String),
    /// Runs what a terminal ran once more.
    Restart(u64),
    /// Opens what a word in a terminal is about. The folder is where it was said.
    Follow(String, Option<PathBuf>),
    /// Looks on GitHub for a language.
    FindLanguage(String),
    /// Picks the template that decides about files like this one.
    Choose(PathBuf, String),
    /// Goes to something that was found in a file, by where it starts.
    Problem(PathBuf, u64),
}

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub replacing: bool,
    pub needle: String,
    pub with: String,
    pub exact_case: bool,
    pub focus: bool,
    /// A search still under way: position, backwards, wrapped already.
    pub job: Option<(u64, bool, bool)>,
    pub missing: bool,
}

pub struct Completing {
    /// The request we are waiting for.
    pub id: Option<i64>,
    pub utf8: bool,
    pub items: Vec<Completion>,
    pub shown: Vec<usize>,
    pub selected: usize,
}

#[derive(Default)]
pub struct Hover {
    /// The text it is about.
    pub of: u64,
    /// Where the pointer rests, and since when.
    pub at: Option<(u64, Pos2, f64)>,
    pub id: Option<i64>,
    pub text: Option<String>,
}

/// A file, line and column, the last two counting from one.
pub type Place = (PathBuf, u32, u32);

/// Getting packages, in the background.
pub struct Fetch {
    said: Receiver<Said>,
    stop: Arc<AtomicBool>,
}

enum Said {
    Line(String),
    Done(Result<String, String>),
}

#[derive(Default)]
pub struct OutputPanel {
    pub title: String,
    pub lines: Vec<(String, Option<Place>)>,
    pub started: Option<Instant>,
    pub result: Option<(bool, Duration)>,
}

pub struct App {
    pub ctx: Context,
    pub settings: Settings,
    pub templates: Arc<Templates>,
    pub ws: Option<Workspace>,
    /// The folder that was opened. The workspace can be a folder above it.
    pub folder: Option<PathBuf>,
    /// Still reading it for the first time.
    pub opening: bool,
    pub docs: Vec<Doc>,
    pub active: usize,
    pub view: View,
    /// Whether the panel beside the rail is showing.
    pub sidebar: bool,
    pub projects_tree: Tree,
    pub files_tree: Tree,
    pub build_tree: Tree,
    /// Folder contents for the file view, and when they were read.
    pub listings: HashMap<PathBuf, (Instant, Vec<(String, bool)>)>,
    pub all_files: bool,
    /// Files in a project folder that nothing builds, by project folder.
    pub orphans: HashMap<String, Vec<String>>,
    pub project_filter: String,
    pub selected: Option<Label>,
    pub graph: GraphView,
    pub output: OutputPanel,
    pub panel: Panel,
    pub running: Running,
    pub job: Option<Job>,
    pub fetch: Option<Fetch>,
    pub built: HashMap<Label, Built>,
    pub dialog: Option<Dialog>,
    pub palette: Option<Palette>,
    pub find: Find,
    pub servers: Servers,
    pub checks: Checks,
    pub fixing: Option<Fixing>,
    pub renaming: Option<Renaming>,
    /// A question to a server about more than one place.
    pub asked: Option<Asked>,
    pub wide: Option<Wide>,
    /// The file that was last checked for being looked at.
    pub looked_at: Option<PathBuf>,
    pub completing: Option<Completing>,
    pub hover: Hover,
    /// A go to definition we are waiting for.
    pub jumping: Option<i64>,
    /// Where that was asked, for when the server does not know.
    jumping_from: u64,
    pub symbols: Symbols,
    pub message: Option<Message>,
    pub focus_editor: bool,
    scan: Option<Receiver<Workspace>>,
    watched: Vec<(PathBuf, Option<doc::Stamp>)>,
    last_look: Instant,
    pub quitting: bool,
    pub palette_was_open: bool,
    /// The tab last scrolled into view, and how many there were.
    pub shown_tab: Option<(usize, usize)>,
    /// Where the word being completed starts, and in which tab.
    pub completing_at: Option<(u64, usize)>,
    pub recent: Option<Vec<recent::Recent>>,
    mailbox: Option<Mailbox>,
    guests: Vec<Guest>,
}

/// Files somebody waits for us to be done with.
struct Guest {
    files: Vec<PathBuf>,
    /// Who waits. `None` is whoever started this window.
    stream: Option<TcpStream>,
}

impl App {
    /// With `wait`, someone started us for just these files, and we are done when
    /// they are closed.
    pub fn new(ctx: &Context, open: &[Want], wait: bool) -> App {
        let settings = Settings::load();
        let mut problems = theme::apply(ctx, &settings);
        problems.extend(settings.problems.clone());
        let templates = Templates::load();
        problems.extend(templates.errors.clone());
        let mut app = App {
            ctx: ctx.clone(),
            settings,
            templates: Arc::new(templates),
            ws: None,
            folder: None,
            opening: false,
            docs: vec![],
            active: 0,
            view: View::Files,
            sidebar: true,
            projects_tree: Tree::default(),
            files_tree: Tree::default(),
            build_tree: Tree::default(),
            listings: HashMap::new(),
            all_files: false,
            orphans: HashMap::new(),
            project_filter: String::new(),
            selected: None,
            graph: GraphView::default(),
            output: OutputPanel::default(),
            panel: Panel::default(),
            running: Running::default(),
            job: None,
            fetch: None,
            built: HashMap::new(),
            dialog: None,
            palette: None,
            find: Find::default(),
            servers: Servers::default(),
            checks: Checks::default(),
            fixing: None,
            renaming: None,
            asked: None,
            wide: None,
            looked_at: None,
            completing: None,
            hover: Hover::default(),
            jumping: None,
            jumping_from: 0,
            symbols: Symbols::default(),
            message: None,
            focus_editor: false,
            scan: None,
            watched: vec![],
            last_look: Instant::now(),
            quitting: false,
            palette_was_open: false,
            shown_tab: None,
            completing_at: None,
            recent: None,
            mailbox: None,
            guests: vec![],
        };
        app.open_all(open);
        if wait {
            app.guests.push(Guest { files: app.open_paths(), stream: None });
        }
        // Without this, every file gets a window of its own. No reason to fail.
        app.mailbox = Mailbox::open(ctx).ok();
        if !problems.is_empty() {
            app.fail(problems.join("\n"));
        }
        app
    }

    fn open_paths(&self) -> Vec<PathBuf> {
        self.docs.iter().filter_map(|d| d.path.clone()).collect()
    }

    /// Opens what was asked for on the command line. Files do not have to exist.
    fn open_all(&mut self, files: &[Want]) {
        for w in files {
            if w.path.is_dir() {
                let dir = dirs::real(&w.path).ok();
                if dir.is_none() || self.folder != dir {
                    self.open_folder(&w.path);
                }
                continue;
            }
            if self.folder.is_none()
                && self.docs.is_empty()
                && let Some(dir) = launch::folder_of(&w.path)
            {
                self.open_folder(&dir);
            }
            if let Some(i) = self.docs.iter().position(|d| d.path.as_ref() == Some(&w.path)) {
                self.active = i;
            } else if !w.path.exists() {
                let mut d = Doc::unsaved(&w.path);
                let lang = self.language_of(Some(&w.path));
                d.set_language(lang.as_ref(), self.plain_above(), &self.templates);
                self.docs.push(d);
                self.active = self.docs.len() - 1;
                self.focus_editor = true;
            } else if self.open(&w.path)
                && let (Some((line, col)), Some(d)) = (w.at, self.doc())
            {
                d.go_to_line(line - 1, col.max(1) - 1);
            }
        }
    }

    /// Takes files from other `skedit`s, and tells those that wait when theirs
    /// are closed.
    fn poll_mail(&mut self) {
        if let Some(m) = &self.mailbox {
            m.set_folder(self.folder.as_ref());
        }
        while let Some(a) = self.mailbox.as_ref().and_then(Mailbox::next) {
            self.open_all(&a.files);
            if a.waiting.is_some() {
                let real = |w: &Want| dirs::real(&w.path).unwrap_or(w.path.clone());
                let files = a.files.iter().map(real).collect();
                self.guests.push(Guest { files, stream: a.waiting });
            }
            for c in [
                ViewportCommand::Minimized(false),
                ViewportCommand::Focus,
                // Where programs cannot take the focus, this makes us blink.
                ViewportCommand::RequestUserAttention(UserAttentionType::Informational),
            ] {
                self.ctx.send_viewport_cmd(c);
            }
        }
        if self.guests.is_empty() {
            return;
        }
        let open = self.open_paths();
        let (stay, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.guests)
            .into_iter()
            .partition(|g| g.files.iter().any(|f| open.contains(f)));
        self.guests = stay;
        // Anything else that got opened in the meantime keeps the window.
        if gone.iter().any(|g| g.stream.is_none()) && self.docs.is_empty() {
            self.quit();
        }
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.message = Some(Message { text: text.into(), error: false, since: Instant::now() });
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        self.message = Some(Message { text: text.into(), error: true, since: Instant::now() });
    }

    fn report<T>(&mut self, r: Result<T, String>) -> Option<T> {
        r.map_err(|e| self.fail(e)).ok()
    }

    // ---- folders and files

    pub fn open_folder(&mut self, dir: &Path) {
        let Ok(dir) = dirs::real(dir) else {
            return self.fail(format!("{} does not exist", dir.display()));
        };
        self.close_folder();
        self.folder = Some(dir);
        self.view = View::Files;
        self.sidebar = true;
        self.opening = true;
        self.rescan();
        // Most of the time this is over before anyone notices. When it is not,
        // the window should not wait for it.
        let ws = self.scan.as_ref().and_then(|s| s.recv_timeout(Duration::from_millis(250)).ok());
        if let Some(ws) = ws {
            self.scan = None;
            self.set_workspace(ws);
        }
    }

    /// The first look at a folder is done: decide what it is.
    fn opened(&mut self, ws: &Workspace) {
        self.opening = false;
        // No projects in sight means this is just a folder with files.
        if ws.has_projects() {
            self.view = View::Projects;
            self.folder = Some(ws.root.clone());
        }
        let Some(root) = self.folder.clone() else { return };
        recent::remember(&root);
        self.recent = None;
        self.ctx.send_viewport_cmd(ViewportCommand::Title(format!(
            "{} - skedit",
            root.file_name().unwrap_or_default().to_string_lossy()
        )));
    }

    pub fn close_folder(&mut self) {
        self.servers.stop_all();
        self.checks.clear();
        self.looked_at = None;
        (self.asked, self.wide) = (None, None);
        self.docs.retain(|d| d.buffer.is_dirty());
        self.active = 0;
        self.ws = None;
        self.folder = None;
        self.forget_listings();
        self.built.clear();
        self.selected = None;
        self.scan = None;
        self.graph = GraphView::default();
        self.projects_tree = Tree::default();
        self.files_tree = Tree::default();
        self.build_tree = Tree::default();
    }

    fn set_workspace(&mut self, ws: Workspace) {
        let first = self.opening;
        if first {
            self.opened(&ws);
        }
        self.watched = ws.watched().into_iter().map(|p| (p.clone(), doc::stamp(&p))).collect();
        if self.selected.as_ref().is_some_and(|l| ws.target(l).is_none()) {
            self.selected = None;
        }
        self.servers.project_changed(&ws);
        self.ws = Some(ws);
        self.graph.stale = true;
        self.refresh_languages();
        self.index();
        if first {
            self.selected =
                self.ws.as_ref().and_then(|w| w.shown().next()).map(|(_, t)| t.label.clone());
            self.follow_active();
            self.load_breakpoints();
        }
    }

    /// A file can change language when it changes hands, and a language can change
    /// when someone works on its syntax file.
    fn refresh_languages(&mut self) {
        for i in 0..self.docs.len() {
            let new = self.language_of(self.docs[i].path.as_deref());
            let same = match (&new, &self.docs[i].language) {
                (Some(a), Some(b)) => a.name == b.name && Arc::ptr_eq(&a.syntax, &b.syntax),
                (None, None) => true,
                _ => false,
            };
            if !same {
                let limit = self.plain_above();
                self.docs[i].set_language(new.as_ref(), limit, &self.templates);
            }
        }
    }

    /// Reads the build files again without holding up the window.
    pub fn rescan(&mut self) {
        self.forget_listings();
        let Some(dir) = self.folder.clone() else { return };
        let (tx, rx) = channel();
        let (templates, ctx) = (self.templates.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Workspace::open(&dir, templates));
            ctx.request_repaint();
        });
        self.scan = Some(rx);
    }

    pub fn forget_listings(&mut self) {
        self.listings.clear();
        self.orphans.clear();
    }

    fn plain_above(&self) -> u64 {
        (self.settings.plain_above_mb * 1024.0 * 1024.0) as u64
    }

    fn language_of(&self, path: Option<&Path>) -> Option<skedit_core::template::Language> {
        let path = path?;
        match &self.ws {
            Some(ws) => ws.language(path).cloned(),
            None => self.templates.language(path).cloned(),
        }
    }

    pub fn doc(&mut self) -> Option<&mut Doc> {
        self.docs.get_mut(self.active)
    }

    pub fn open(&mut self, path: &Path) -> bool {
        let path = dirs::real(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(i) = self.docs.iter().position(|d| d.path.as_ref() == Some(&path)) {
            self.active = i;
        } else {
            match Doc::open(&path) {
                Ok(mut d) => {
                    let lang = self.language_of(Some(&path));
                    d.set_language(lang.as_ref(), self.plain_above(), &self.templates);
                    self.docs.push(d);
                    self.active = self.docs.len() - 1;
                }
                Err(e) => {
                    self.fail(format!("{}: {e}", path.display()));
                    return false;
                }
            }
        }
        if self.view == View::Build {
            self.view = View::Projects;
        }
        self.focus_editor = true;
        self.completing = None;
        self.follow_active();
        true
    }

    pub fn open_at(&mut self, path: &Path, line: u64, col: u64) {
        if self.open(path)
            && let Some(d) = self.doc()
        {
            d.go_to_line(line, col);
        }
    }

    pub fn save(&mut self, i: usize) -> bool {
        let format = self.settings.format_on_save;
        if format {
            self.format_doc(i);
        }
        let Some(d) = self.docs.get_mut(i) else { return false };
        let Some(path) = d.path.clone() else {
            self.active = i;
            self.dialog = Some(Dialog::save_as(self));
            return false;
        };
        if d.conflict {
            self.dialog = Some(Dialog::Conflict { path });
            return false;
        }
        if let Err(e) = d.save() {
            self.fail(format!("could not save {}: {e}", path.display()));
            return false;
        }
        self.after_save(&path);
        true
    }

    pub fn save_as(&mut self, i: usize, to: &Path) -> Result<(), String> {
        if to.exists() {
            return Err(format!("{} already exists", dirs::shorten(to)));
        }
        let lang = self.language_of(Some(to));
        let limit = self.plain_above();
        let d = self.docs.get_mut(i).ok_or("that file is no longer open")?;
        d.buffer.save(to).map_err(|e| e.to_string())?;
        let path = dirs::real(to).unwrap_or_else(|_| to.into());
        d.name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        d.stamp = doc::stamp(&path);
        d.path = Some(path.clone());
        d.set_language(lang.as_ref(), limit, &self.templates);
        self.forget_listings();
        self.after_save(&path);
        Ok(())
    }

    /// Makes the open file's target the current one, and shows the file in
    /// whichever tree is on screen.
    fn follow_active(&mut self) {
        let Some(p) = self.docs.get(self.active).and_then(|d| d.path.clone()) else { return };
        if let Some(ws) = &self.ws {
            let mut of: Vec<Label> = ws.owners(&p).iter().map(|(_, t)| t.label.clone()).collect();
            if let Some(p) = ws.projects.iter().find(|q| q.build_file == p && !q.targets.is_empty())
            {
                of.push(main_target(p).label.clone());
                of.extend(p.targets.iter().map(|t| t.label.clone()));
            }
            if !self.selected.as_ref().is_some_and(|l| of.contains(l)) {
                self.selected = of.into_iter().next().or(self.selected.take());
            }
        }
        match self.view {
            View::Projects => self.reveal_source(&p),
            View::Files => self.reveal_file(&p),
            View::Build | View::Debug => {}
        }
    }

    pub fn after_save(&mut self, path: &Path) {
        self.servers.saved(path);
        if self.settings.check_on_save {
            self.check_file(path);
        }
        if path == dirs::settings_file() {
            self.settings = Settings::load();
            let mut problems = theme::apply(&self.ctx, &self.settings);
            problems.extend(self.settings.problems.clone());
            match problems.is_empty() {
                true => self.say("Settings applied"),
                false => self.fail(problems.join("\n")),
            }
        }
        if path.starts_with(dirs::project_templates())
            || path.starts_with(dirs::language_templates())
        {
            self.reload_templates();
        }
        let Some(ws) = &self.ws else { return };
        // Whatever is built from this file is out of date, and so is everything
        // built from that.
        let mut old: Vec<Label> = ws.owners(path).iter().map(|(_, t)| t.label.clone()).collect();
        let mut i = 0;
        while i < old.len() {
            for t in ws.dependents(&old[i]) {
                if !old.contains(&t.label) {
                    old.push(t.label.clone());
                }
            }
            i += 1;
        }
        for l in old {
            if let Some(b @ Built::Ok(_)) = self.built.get_mut(&l) {
                *b = Built::Stale;
            }
        }
        if ws.is_build_file(path) {
            // Some servers read these too.
            self.servers.files_changed(&[path.to_path_buf()]);
            self.rescan();
        } else {
            self.index();
        }
    }

    pub fn reload_templates(&mut self) {
        let mut t = Templates::load();
        t.mend(&self.templates);
        if !t.errors.is_empty() {
            self.fail(t.errors.join("\n"));
        }
        self.templates = Arc::new(t);
        if self.ws.is_none() {
            self.refresh_languages();
        }
        self.rescan();
    }

    pub fn close_tab(&mut self, i: usize) {
        if self.docs.get(i).is_some_and(|d| d.buffer.is_dirty()) {
            self.active = i;
            self.dialog = Some(Dialog::Unsaved { tabs: vec![i], quit: false });
            return;
        }
        self.drop_tab(i);
    }

    pub fn drop_tab(&mut self, i: usize) {
        if i >= self.docs.len() {
            return;
        }
        let d = self.docs.remove(i);
        self.checks.closed(&d);
        if let Some(p) = &d.path {
            self.servers.closed(p);
        }
        if self.active > i || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.completing = None;
        self.focus_editor = true;
    }

    fn quit(&mut self) {
        let dirty: Vec<usize> =
            (0..self.docs.len()).filter(|i| self.docs[*i].buffer.is_dirty()).collect();
        if dirty.is_empty() {
            self.quitting = true;
            self.ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            self.dialog = Some(Dialog::Unsaved { tabs: dirty, quit: true });
        }
    }

    // ---- projects

    /// The target a command without an obvious subject is about: that of the
    /// file or tree row that was picked last.
    pub fn current_target(&self) -> Option<Label> {
        let ws = self.ws.as_ref()?;
        self.selected.clone().or_else(|| ws.shown().next().map(|(_, t)| t.label.clone()))
    }

    pub fn target(&self, l: &Label) -> Option<&Target> {
        self.ws.as_ref()?.target(l).map(|(_, t)| t)
    }

    /// Carries out an operation. Open files with unsaved changes in the way are
    /// saved first, so nothing typed gets lost.
    pub fn run(&mut self, op: impl Fn(&Workspace) -> Result<Plan, String>) -> Result<(), String> {
        let ws = self.ws.as_ref().ok_or("open a workspace first")?;
        let mut plan = op(ws)?;
        let touched: Vec<PathBuf> = plan.touches().cloned().collect();
        let hit = |d: &&mut Doc| {
            let under = |p: &PathBuf| touched.iter().any(|t| p.starts_with(t));
            d.buffer.is_dirty() && d.path.as_ref().is_some_and(under)
        };
        let mut saved = false;
        for d in self.docs.iter_mut().filter(hit) {
            if d.conflict {
                return Err(format!("{} changed on disk. Sort that out first", d.name));
            }
            d.save().map_err(|e| format!("could not save {}: {e}", d.name))?;
            saved = true;
        }
        if saved && let Some(ws) = &mut self.ws {
            ws.reload();
            plan = op(ws)?;
        }
        plan.apply()?;
        self.applied(&plan);
        Ok(())
    }

    pub fn applied(&mut self, plan: &Plan) {
        for d in &mut self.docs {
            let Some(old) = d.path.clone() else { continue };
            for (from, to) in &plan.moves {
                if let Ok(rest) = old.strip_prefix(from) {
                    let new = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
                    self.servers.closed(&old);
                    d.name = new.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    d.path = Some(new);
                    d.stamp = d.path.as_deref().and_then(doc::stamp);
                }
            }
        }
        let deleted = |d: &Doc| {
            d.path.as_ref().is_some_and(|p| plan.deletes.iter().any(|x| p.starts_with(x)))
        };
        while let Some(i) = self.docs.iter().position(deleted) {
            self.drop_tab(i);
        }
        for d in &mut self.docs {
            if d.path.as_ref().is_some_and(|p| plan.writes.contains_key(p)) {
                let _ = d.reload();
            }
        }
        let mut changed: Vec<PathBuf> = plan.writes.keys().chain(&plan.deletes).cloned().collect();
        changed.extend(plan.moves.iter().flat_map(|(a, b)| [a.clone(), b.clone()]));
        self.forget_listings();
        if let Some(mut ws) = self.ws.take() {
            ws.reload();
            self.set_workspace(ws);
        }
        self.servers.files_changed(&changed);
        self.say(plan.notes.join("\n"));
        if let Some(p) = &plan.open {
            self.open(p);
        }
    }

    pub fn try_run(&mut self, op: impl Fn(&Workspace) -> Result<Plan, String>) {
        let r = self.run(op);
        self.report(r);
    }

    // ---- building

    pub fn build(&mut self, verb: Verb, targets: Vec<Label>) {
        self.start_job(targets.clone(), move |ws, ctx| {
            Job::start(ws, verb, targets, move || ctx.request_repaint())
        });
    }

    /// Starts something that builds. False when it did not, and then that was said.
    pub fn start_job(
        &mut self,
        targets: Vec<Label>,
        make: impl FnOnce(&Workspace, Context) -> Result<Job, String>,
    ) -> bool {
        let r = self.try_job(targets, make);
        r.map_err(|e| self.fail(e)).is_ok()
    }

    fn try_job(
        &mut self,
        targets: Vec<Label>,
        make: impl FnOnce(&Workspace, Context) -> Result<Job, String>,
    ) -> Result<(), String> {
        if !self.save_all() {
            return Err("Not everything could be saved".into());
        }
        if self.busy() {
            return Err("Something is being built already. Stop it first".into());
        }
        let ws = self.ws.as_ref().ok_or("Open a workspace first")?;
        if !ws.buildable {
            let what = match ws.engine {
                Engine::Buck2 => ".buckconfig",
                Engine::Bazel => "MODULE.bazel",
                Engine::Cargo => "Cargo.toml",
            };
            return Err(format!("This folder has no {what}, so it cannot be built"));
        }
        let job = make(ws, self.ctx.clone())?;
        let all: Vec<Label> = match targets.is_empty() {
            true => ws.shown().map(|(_, t)| t.label.clone()).collect(),
            false => targets,
        };
        for l in all {
            self.built.insert(l, Built::Running);
        }
        self.output.lines.clear();
        self.output.title = job.command.clone();
        self.output.result = None;
        self.output.started = Some(Instant::now());
        self.panel.show(Slot::Output);
        self.running.after = None;
        self.job = Some(job);
        Ok(())
    }

    /// Something is running that writes to the output panel.
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.fetch.is_some()
    }

    fn save_all(&mut self) -> bool {
        (0..self.docs.len()).all(|i| {
            let d = &self.docs[i];
            !d.buffer.is_dirty() || d.path.is_none() || self.save(i)
        })
    }

    /// Adds, removes or updates packages from elsewhere.
    pub fn change_packages(&mut self, from: Packages, what: Change) {
        if self.busy() {
            return self.fail("Something is running already. Stop it first");
        }
        if !self.save_all() {
            return;
        }
        let Some(mut ws) = self.ws.clone() else { return };
        let (tx, said) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.output = OutputPanel {
            title: match &what {
                Change::Add { name, .. } if packages::is_change(&ws, &from, &what) => {
                    format!("Changing the features of {name}")
                }
                Change::Add { name, .. } => format!("Adding {name} from {}", from.name),
                Change::Remove { name } => format!("Removing {name}"),
                Change::Update => format!("Updating everything from {}", from.name),
                Change::Sync => format!("Writing the rules for everything from {}", from.name),
            },
            started: Some(Instant::now()),
            ..OutputPanel::default()
        };
        self.panel.show(Slot::Output);
        self.fetch = Some(Fetch { said, stop: stop.clone() });
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let mut say = |l: String| {
                let _ = tx.send(Said::Line(l));
                ctx.request_repaint();
            };
            let done = packages::change(&mut ws, &from, &what, &stop, &mut say);
            let _ = tx.send(Said::Done(done));
            ctx.request_repaint();
        });
    }

    fn poll_fetch(&mut self) {
        let Some(f) = &self.fetch else { return };
        let mut done = None;
        for s in f.said.try_iter() {
            match s {
                Said::Line(l) => self.output.lines.push((l, None)),
                Said::Done(r) => done = Some(r),
            }
        }
        let Some(done) = done else { return };
        self.fetch = None;
        let took = self.output.started.map_or(Duration::ZERO, |s| s.elapsed());
        self.output.result = Some((done.is_ok(), took));
        self.look_at_disk();
        self.forget_listings();
        if let Some(mut ws) = self.ws.take() {
            ws.reload();
            self.set_workspace(ws);
        }
        match done {
            Ok(m) => {
                self.output.lines.push((m.clone(), None));
                self.say(m);
            }
            Err(e) => {
                self.output.lines.push(("Nothing was changed.".into(), None));
                self.fail(e);
            }
        }
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        let mut ended = false;
        while let Ok(o) = job.output.try_recv() {
            match o {
                Output::Line(l) => {
                    if let Some(t) = build::failed_target(self.ws.as_ref(), &l) {
                        self.built.insert(t, Built::Failed);
                    }
                    let at = self.ws.as_ref().and_then(|ws| build::location(ws, &l));
                    self.output.lines.push((l, at));
                    // Enough for any error worth reading.
                    if self.output.lines.len() > 20_000 {
                        self.output.lines.drain(..5_000);
                    }
                }
                Output::Program(p) => self.running.program = Some(p),
                Output::End => ended = true,
            }
        }
        if !ended {
            return;
        }
        let Some(job) = self.job.take() else { return };
        let took = self.output.started.map_or(Duration::ZERO, |s| s.elapsed());
        let (verb, targets) = (job.verb, job.targets.clone());
        let ok = job.finish();
        self.output.result = Some((ok, took));
        if ok && let Some(ws) = &self.ws {
            // Building something builds all it needs.
            for l in targets.iter().flat_map(|t| ws.closure(t)).filter(|l| ws.target(l).is_some()) {
                self.built.insert(l, Built::Ok(took));
            }
        }
        let single = targets.len() == 1;
        self.built.retain(|_, b| *b != Built::Running || ok || single);
        for b in self.built.values_mut().filter(|b| **b == Built::Running) {
            *b = if ok { Built::Ok(took) } else { Built::Failed };
        }
        let what = match verb {
            Verb::Build => "Build",
            Verb::Test => "Tests",
            Verb::Run => "Build",
        };
        match ok {
            true if verb == Verb::Run => self.start_program(),
            true => self.say(format!("{what} finished in {:.1}s", took.as_secs_f32())),
            // The output is on screen and says why.
            false => self.say(format!("{what} failed")),
        }
    }

    // ---- background work

    /// Runs before anything is drawn.
    pub fn poll(&mut self) {
        self.poll_mail();
        self.poll_job();
        self.poll_fetch();
        self.poll_terminals();
        self.poll_debugger();
        self.poll_checks();
        if self.servers.learned() {
            self.rescan();
        }
        self.indexed();
        if let Some(d) = self.docs.get_mut(self.active)
            && d.just_gave_up()
        {
            let l = d.language.as_ref().map_or("", |l| &l.name).to_string();
            self.fail(format!("The rules for {l} take too long on this file. It has no colours."));
        }
        if let Some(ws) = self.scan.as_ref().and_then(|s| s.try_recv().ok()) {
            self.scan = None;
            self.set_workspace(ws);
        }
        for d in &mut self.docs {
            if d.buffer.loading().is_some() {
                d.buffer.poll();
            }
        }
        for (from, e) in self.servers.poll() {
            if let Some(e) = self.hear_meaning(from.utf8, e)
                && let Some(e) = self.hear_refactor(&from, e)
            {
                self.answer(&from, e);
            }
        }
        if self.settings.language_servers
            && let (Some(ws), Some(d)) = (&self.ws, self.docs.get_mut(self.active))
        {
            self.servers.sync(&self.ctx, ws, d);
        }
        self.catch_up();
        self.ask_meaning();
        self.poll_search();

        let gained =
            self.ctx.input(|i| i.events.contains(&eframe::egui::Event::WindowFocused(true)));
        if gained || self.last_look.elapsed() > Duration::from_secs(2) {
            self.last_look = Instant::now();
            self.look_at_disk();
            if self.ctx.input(|i| i.focused) {
                self.ctx.request_repaint_after(Duration::from_secs(2));
            }
        }
    }

    /// Notices files that changed behind our back.
    fn look_at_disk(&mut self) {
        let mut reloaded = Vec::new();
        for d in &mut self.docs {
            let Some(p) = &d.path else { continue };
            let now = doc::stamp(p);
            if now.is_none() || now == d.stamp || d.conflict || d.buffer.loading().is_some() {
                continue;
            }
            if d.buffer.is_dirty() {
                d.conflict = true;
                reloaded.push(format!("{} changed on disk while you were editing it", d.name));
            } else {
                let _ = d.reload();
            }
        }
        if !reloaded.is_empty() {
            self.fail(reloaded.join("\n"));
        }
        self.orphans.clear();
        // Thousands of build files would make this slow. There, use Refresh.
        let changed =
            self.watched.len() < 3000 && self.watched.iter().any(|(p, s)| doc::stamp(p) != *s);
        if changed && self.scan.is_none() {
            self.rescan();
        }
    }

    // ---- language servers

    fn answer(&mut self, from: &From, e: Event) {
        let utf8 = from.utf8;
        match e {
            Event::Hover { id, text } if self.hover.id == Some(id) => self.hover.text = Some(text),
            Event::Definition { id, path, pos } if self.jumping == Some(id) => {
                self.jumping = None;
                // Whoever is there already wants to know the other direction.
                let at = self.jumping_from;
                if let Some(d) = self.docs.get(self.active)
                    && d.path.as_ref() == Some(&path)
                    && d.offset_of(pos, utf8) == d.word_at(at).start
                {
                    return self.find_uses(at);
                }
                if self.open(&path)
                    && let Some(d) = self.doc()
                {
                    let at = d.offset_of(pos, utf8);
                    let (line, col) = d.line_col(at);
                    d.go_to_line(line, col);
                }
            }
            Event::Completions { id, items } => {
                if let Some(c) = self.completing.as_mut().filter(|c| c.id == Some(id)) {
                    c.items = items;
                    c.utf8 = utf8;
                    c.id = None;
                    self.filter_completions();
                }
            }
            Event::Nothing { id, .. } => {
                if self.jumping == Some(id) {
                    self.jumping = None;
                    self.definition_by_name(self.jumping_from);
                }
                if self.completing.as_ref().is_some_and(|c| c.id == Some(id)) {
                    self.completing = None;
                }
            }
            _ => {}
        }
    }

    pub fn ask_completions(&mut self) {
        let Some(d) = self.docs.get_mut(self.active) else { return };
        if let Some(ws) = &self.ws {
            self.servers.sync(&self.ctx, ws, d);
        }
        let id = self.servers.ask(d, d.cursor, |c, p, at| c.complete(p, at));
        if id.is_none() {
            return self.complete_by_name();
        }
        // Keep showing what we have until something better arrives.
        match &mut self.completing {
            Some(c) => c.id = id,
            None => {
                self.completing =
                    Some(Completing { id, utf8: true, items: vec![], shown: vec![], selected: 0 });
            }
        }
    }

    pub fn filter_completions(&mut self) {
        let Some(d) = self.docs.get(self.active) else { return };
        let word = d.buffer.text(d.typed_word()).to_lowercase();
        let Some(c) = &mut self.completing else { return };
        let mut hits: Vec<(u8, usize)> = Vec::new();
        for (i, item) in c.items.iter().enumerate() {
            let label = item.label.to_lowercase();
            if label.starts_with(&word) {
                hits.push((0, i));
            } else if crate::palette::fuzzy(&word, &label).is_some() {
                hits.push((1, i));
            }
        }
        hits.sort();
        c.shown = hits.into_iter().map(|(_, i)| i).take(200).collect();
        c.selected = 0;
        // Nothing left, or the word is already complete.
        let done = c.shown.is_empty()
            || (c.shown.len() == 1 && c.items[c.shown[0]].insert.to_lowercase() == word);
        if done && c.id.is_none() {
            self.completing = None;
        }
    }

    pub fn accept_completion(&mut self) {
        let Some(c) = self.completing.take() else { return };
        let Some(item) = c.shown.get(c.selected).map(|i| &c.items[*i]) else { return };
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let word = d.typed_word();
        let start = item.range.map_or(word.start, |(a, _)| d.offset_of(a, c.utf8).min(word.start));
        // The server's range is from before the last few keys. The cursor is now.
        d.replace_range(start..d.cursor, &item.insert);
    }

    pub fn definition_at(&mut self, at: u64) {
        let Some(d) = self.docs.get(self.active) else { return };
        // In a build file, a label is a place to go.
        if let Some(ws) = &self.ws
            && let Some(path) = &d.path
            && let Some(p) = ws.projects.iter().find(|p| p.build_file == *path)
        {
            let (line, col) = d.line_col(at);
            let text = d.line_text(line);
            let col = (col as usize).min(text.len());
            let quoted = text[..col].rfind('"').and_then(|a| {
                let b = text[col..].find('"')? + col;
                Some(text[a + 1..b].to_string())
            });
            if let Some(s) = quoted {
                let here =
                    Label { cell: p.cell.clone(), package: p.package.clone(), name: String::new() };
                if let Some((to, t)) = ws.target(&Label::parse(&s, &here)) {
                    let (file, line) = (to.build_file.clone(), t.line as u64 - 1);
                    return self.open_at(&file, line, 0);
                }
                let file = ws.root.join(&p.dir).join(&s);
                if file.is_file() {
                    self.open(&file);
                    return;
                }
            }
        }
        // We know what the build knows, and that is all there is to an include.
        if let Some(path) = self.linked(at, true) {
            self.open(&path);
            return;
        }
        let Some(d) = self.docs.get(self.active) else { return };
        self.jumping = self.servers.ask(d, at, |c, p, pos| c.definition(p, pos));
        self.jumping_from = at;
        if self.jumping.is_none() {
            self.definition_by_name(at);
        }
    }

    // ---- formatting

    pub fn format_doc(&mut self, i: usize) {
        let Some(d) = self.docs.get_mut(i) else { return };
        if d.plain || !d.can_edit() {
            return;
        }
        let old = d.buffer.text(0..d.buffer.len());
        let Some(path) = d.path.clone() else { return };
        let of = |ws: &Workspace| ws.engine != Engine::Cargo && ws.is_build_file(&path);
        let is_build = self.ws.as_ref().is_some_and(of);
        let starlark = d.language.as_ref().is_some_and(|l| l.name == "Starlark");
        let new = if is_build || starlark {
            skedit_core::starlark::format(&old).map_err(|e| format!("{}:{e}", d.name))
        } else {
            let cmd = d.language.as_ref().map(|l| l.formatter.clone()).unwrap_or_default();
            if cmd.is_empty() {
                return;
            }
            let file = path.display().to_string();
            let cmd: Vec<String> =
                cmd.iter().map(|a| skedit_core::template::fill(a, &[("file", &file)])).collect();
            pipe(&cmd, path.parent(), &old)
        };
        match new {
            Ok(new) => d.replace_all(&new),
            Err(e) => self.fail(e),
        }
    }

    // ---- searching

    pub fn search(&mut self, back: bool) {
        self.find.missing = false;
        if self.find.needle.is_empty() {
            return;
        }
        if let Some(d) = self.docs.get(self.active) {
            let r = d.selection();
            self.find.job = Some((if back { r.start } else { r.end }, back, false));
        }
        self.poll_search();
    }

    /// Searches a slice of the file per frame, so even a huge one stays responsive.
    fn poll_search(&mut self) {
        let Some((at, back, wrapped)) = self.find.job else { return };
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let (needle, fold) = (&self.find.needle, !self.find.exact_case);
        let budget = 32 * 1024 * 1024;
        let step = match back {
            true => d.buffer.rfind(needle, at, fold, budget),
            false => d.buffer.find(needle, at, fold, budget),
        };
        self.find.job = match step {
            Search::Found(r) => {
                d.select(r);
                None
            }
            Search::Continue(at) => Some((at, back, wrapped)),
            Search::NotFound if !wrapped => {
                Some((if back { d.buffer.len() } else { 0 }, back, true))
            }
            Search::NotFound => {
                self.find.missing = true;
                None
            }
        };
        if self.find.job.is_some() {
            self.ctx.request_repaint();
        }
    }

    pub fn replace_one(&mut self) {
        let (needle, with, exact) =
            (self.find.needle.clone(), self.find.with.clone(), self.find.exact_case);
        if let Some(d) = self.docs.get_mut(self.active).filter(|d| d.can_edit()) {
            let here = d
                .selected_word()
                .is_some_and(|s| if exact { s == needle } else { s.eq_ignore_ascii_case(&needle) });
            if here {
                d.replace_range(d.selection(), &with);
            }
        }
        self.search(false);
    }

    pub fn replace_everywhere(&mut self) {
        let (needle, with, fold) =
            (self.find.needle.clone(), self.find.with.clone(), !self.find.exact_case);
        let Some(d) = self.docs.get_mut(self.active).filter(|d| d.can_edit()) else { return };
        if needle.is_empty() {
            return;
        }
        if d.buffer.len() > 64 * 1024 * 1024 {
            return self.fail("This file is too large to replace everything at once");
        }
        let (mut at, mut n, mut last) = (0, 0, 0);
        let mut out = String::new();
        while let Search::Found(r) = d.buffer.find(&needle, at, fold, u64::MAX) {
            out.push_str(&d.buffer.text(last..r.start));
            out.push_str(&with);
            (at, last) = (r.end, r.end);
            n += 1;
        }
        if n > 0 {
            out.push_str(&d.buffer.text(last..d.buffer.len()));
            d.replace_all(&out);
        }
        self.say(format!("Replaced {n}"));
    }

    // ---- commands

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Cmd(c) => self.command(c),
            Act::Open(p) => drop(self.open(&p)),
            Act::OpenAt(p, l, c) => self.open_at(&p, l, c),
            Act::Tab(i) => {
                self.active = i;
                self.focus_editor = true;
                self.completing = None;
                self.follow_active();
            }
            Act::CloseTab(i) => self.close_tab(i),
            Act::CloseOthers(keep) => {
                for i in (0..self.docs.len()).rev() {
                    if i != keep && !self.docs[i].buffer.is_dirty() {
                        self.drop_tab(i);
                    }
                }
            }
            Act::Dialog(d) => self.dialog = Some(d),
            Act::Build(v, t) => self.build(v, t),
            Act::Select(l) => self.selected = Some(l),
            Act::EditBuildFile(l) => {
                let at = self.ws.as_ref().and_then(|ws| ws.target(&l));
                if let Some((file, line)) =
                    at.map(|(p, t)| (p.build_file.clone(), t.line as u64 - 1))
                {
                    self.open_at(&file, line, 0);
                }
            }
            Act::Launch(how, l) => self.launch(how, l),
            Act::Breakpoint(p, line) => self.toggle_breakpoint(&p, line),
            Act::Browse(url) => self.browse(&url),
            Act::Learn(from) => {
                if let Some(ws) = &self.ws {
                    self.servers.learn_from(&self.ctx, ws, &from);
                }
            }
            Act::Watch(w) => {
                if !self.running.watches.contains(&w) {
                    self.running.watches.push(w);
                }
            }
            Act::NewTerminal(dir) => self.new_terminal(dir),
            Act::CloseTerminal(id) => {
                let busy = self.panel.terminals.iter().find(|t| t.id == id && t.busy());
                match busy.map(|t| t.title()) {
                    Some(name) => self.dialog = Some(Dialog::EndProgram { id, name }),
                    None => self.panel.close(id),
                }
            }
            Act::ScrollTerminal(id, line) => {
                if let Some(t) = self.panel.terminals.iter().find(|t| t.id == id) {
                    t.screen.lock().show(line);
                }
            }
            Act::Restart(id) => {
                let old = self.panel.terminals.iter().find(|t| t.id == id);
                if let Some((how, l)) = old.and_then(|t| t.origin.clone()) {
                    self.launch(how, l);
                } else if let Some((spec, name)) = old.map(|t| (t.spec.clone(), t.name.clone())) {
                    self.panel.close(id);
                    self.start_terminal(spec, name);
                }
            }
            Act::Follow(word, dir) => self.follow(&word, dir.as_deref()),
            Act::Packages(from, what) => self.change_packages(*from, what),
            Act::RemoveDep(a, b) => self.try_run(|ws| ops::remove_dep(ws, &a, &b)),
            Act::Exclude(p, l) => self.try_run(|ws| ops::remove(ws, &p, Some(&l), false)),
            Act::Include(p) => self.try_run(|ws| {
                let to =
                    ops::best_target(ws, &p).ok_or("no project here takes this kind of file")?;
                ops::add_file(ws, &to.label, &p, None)
            }),
            Act::Copy(s) => self.ctx.copy_text(s),
            Act::ShowInFiles(p) => {
                self.view = View::Files;
                self.sidebar = true;
                self.reveal_file(&p);
            }
            Act::ShowInProjects(p) => {
                self.view = View::Projects;
                self.sidebar = true;
                self.reveal_source(&p);
            }
            Act::Spot(p) => self.go_to_place(&p),
            Act::Line(path, line, col) => {
                if let Some(d) = self.docs.iter_mut().find(|d| d.path == path) {
                    d.go_to_line(line, col);
                    self.focus_editor = true;
                }
            }
            Act::FindLanguage(what) => {
                let l = Languages::looking_for(&what, &self.ctx);
                self.dialog = Some(Dialog::Languages(Box::new(l)));
            }
            Act::Choose(path, name) => {
                let mut t = (*self.templates).clone();
                if let Err(e) = t.choose(&path, &name) {
                    self.fail(format!("Could not remember that: {e}"));
                }
                self.reload_templates();
            }
            Act::Problem(path, at) => self.go_to_problem(&path, at),
            Act::ReplaceOne => self.replace_one(),
            Act::ReplaceAll => self.replace_everywhere(),
            Act::Search(back) => self.search(back),
            Act::OpenFolder(p) => self.open_folder(&p),
        }
    }

    pub fn command(&mut self, c: Cmd) {
        match c {
            Cmd::NewFile if self.folder.is_none() => {
                self.docs.push(Doc::untitled(self.docs.len() + 1));
                self.act(Act::Tab(self.docs.len() - 1));
            }
            Cmd::NewFile => self.dialog = Some(Dialog::new_file(self, None)),
            Cmd::NewProject => match self.ws.as_ref().is_some_and(|w| w.has_projects()) {
                true => self.dialog = Some(Dialog::new_project(self, "")),
                false => self.dialog = Some(Dialog::new_workspace(self)),
            },
            Cmd::NewWorkspace => self.dialog = Some(Dialog::new_workspace(self)),
            Cmd::OpenFolder => self.dialog = Some(Dialog::open_folder(self)),
            Cmd::CloseFolder => self.close_folder(),
            Cmd::Save => drop(self.save(self.active)),
            Cmd::SaveAll => {
                for i in 0..self.docs.len() {
                    if self.docs[i].buffer.is_dirty() && !self.save(i) {
                        break;
                    }
                }
            }
            Cmd::CloseTab => self.close_tab(self.active),
            Cmd::Quit => self.quit(),
            Cmd::Find | Cmd::Replace => {
                self.find.open = true;
                self.find.replacing = c == Cmd::Replace;
                self.find.focus = true;
                if let Some(w) = self.docs.get(self.active).and_then(Doc::selected_word) {
                    self.find.needle = w;
                }
            }
            Cmd::FormatDocument => self.format_doc(self.active),
            Cmd::RecentWorkspaces => self.dialog = Some(Dialog::recent(self)),
            Cmd::Languages => self.dialog = Some(Dialog::Languages(Box::default())),
            Cmd::Settings => {
                let path = dirs::settings_file();
                if !path.exists() {
                    let made = ops::write_atomic(&path, SETTINGS_EXAMPLE.as_bytes());
                    if let Err(e) = made {
                        return self.fail(format!("{}: {e}", path.display()));
                    }
                }
                self.open(&path);
            }
            Cmd::ViewFiles | Cmd::ViewProjects => {
                self.view = if c == Cmd::ViewFiles { View::Files } else { View::Projects };
                self.sidebar = true;
                self.follow_active();
            }
            Cmd::ViewDebug => (self.view, self.sidebar) = (View::Debug, true),
            Cmd::ViewBuild => {
                self.view = View::Build;
                self.sidebar = true;
            }
            Cmd::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                // Typing goes on in the file, also when it was the tree that
                // had the keyboard.
                self.focus_editor = self.view != View::Build && !self.docs.is_empty();
            }
            Cmd::TogglePanel if self.panel.open => {
                self.panel.open = false;
                self.focus_editor = true;
            }
            Cmd::TogglePanel => {
                // Whoever wants to see nothing at all gets a terminal instead.
                let empty = self.output.started.is_none() && self.panel.terminals.is_empty();
                if empty { self.new_terminal(None) } else { self.panel.show(self.panel.slot) }
            }
            Cmd::NewTerminal => self.new_terminal(None),
            Cmd::ToggleAllFiles => self.all_files = !self.all_files,
            Cmd::Refresh => {
                self.servers.failed.clear();
                self.reload_templates();
            }
            Cmd::Palette => self.palette = Some(Palette::commands()),
            Cmd::QuickOpen => self.palette = Some(Palette::files(self)),
            Cmd::GoToLine => self.palette = Some(Palette::line()),
            Cmd::GoToDefinition => {
                if let Some(at) = self.doc().map(|d| d.cursor) {
                    self.definition_at(at);
                }
            }
            Cmd::FindUses => {
                if let Some(at) = self.doc().map(|d| d.cursor) {
                    self.find_uses(at);
                }
            }
            Cmd::Undo | Cmd::Redo if self.undo_wide(c == Cmd::Redo) => {}
            Cmd::Rename => self.start_rename(),
            Cmd::InlayHints => {
                self.settings.inlay_hints = !self.settings.inlay_hints;
                self.say(match self.settings.inlay_hints {
                    true => "Showing types between the code",
                    false => "No types between the code. settings.star can make that stay",
                });
            }
            Cmd::GoToSymbol => self.symbols_here(),
            Cmd::GoToAnySymbol => self.symbols_anywhere(),
            Cmd::WhyColour => {
                if let Some(why) = self.doc().and_then(|d| d.why(d.cursor)) {
                    self.say(why);
                }
            }
            Cmd::NextTab | Cmd::PrevTab if !self.docs.is_empty() => {
                let n = self.docs.len();
                let step = if c == Cmd::NextTab { 1 } else { n - 1 };
                self.act(Act::Tab((self.active + step) % n));
            }
            Cmd::NextTab | Cmd::PrevTab => {}
            Cmd::QuickFix => self.quick_fix(),
            Cmd::NextProblem => self.next_problem(false),
            Cmd::PrevProblem => self.next_problem(true),
            Cmd::CheckAll => self.check_all(),
            Cmd::ShowProblems => match self.panel.open && self.panel.slot == Slot::Problems {
                true => self.panel.open = false,
                false => self.panel.show(Slot::Problems),
            },
            Cmd::Complete => self.ask_completions(),
            Cmd::AddFile => self.about_target(Dialog::include),
            Cmd::AddDependency => self.about_target(|_, l| Dialog::add_dep(l)),
            Cmd::AddPackage => {
                let of = |l: &Label| {
                    let ws = self.ws.as_ref()?;
                    Some((ws.registry(ws.target(l)?.1)?.clone(), Some(l.clone())))
                };
                match self.current_target().as_ref().and_then(of) {
                    Some((from, to)) => self.dialog = Some(Dialog::add_package(from, to)),
                    None => self.fail("No template says where this project gets packages from"),
                }
            }
            Cmd::EditBuildFile => {
                if let Some(l) = self.current_target() {
                    self.act(Act::EditBuildFile(l));
                }
            }
            Cmd::BuildProject => self.build_current(Verb::Build),
            Cmd::TestProject => self.build_current(Verb::Test),
            Cmd::RunProject => self.launch_current(How::Run),
            Cmd::WatchMemory => self.launch_current(How::Memory),
            Cmd::DebugProject => match self.running.debug.as_mut().filter(|d| !d.session.ended()) {
                Some(d) => d.session.go(),
                None => self.launch_current(How::Debug),
            },
            Cmd::StepOver => self.step(Step::Over),
            Cmd::StepInto => self.step(Step::Into),
            Cmd::StepOut => self.step(Step::Out),
            Cmd::Pause => {
                if let Some(d) = &mut self.running.debug {
                    d.session.pause();
                }
            }
            Cmd::ToggleBreakpoint => {
                if let Some(d) = self.docs.get(self.active)
                    && let Some(p) = d.path.clone()
                {
                    let line = d.buffer.line_of(d.cursor) as u32;
                    self.toggle_breakpoint(&p, line);
                }
            }
            Cmd::ShowPerformance => match self.running.perf {
                Some(_) => self.panel.show(Slot::Performance),
                None => self.say("Run a program first. This shows what it costs"),
            },
            Cmd::BuildAll => self.build(Verb::Build, vec![]),
            Cmd::TestAll => self.build(Verb::Test, vec![]),
            Cmd::StopBuild if !self.busy() => {
                if !self.stop_program() {
                    self.say("Nothing is running");
                }
            }
            Cmd::StopBuild => {
                self.running.after = None;
                if let Some(j) = &mut self.job {
                    j.stop();
                }
                if let Some(f) = &self.fetch {
                    f.stop.store(true, Ordering::Relaxed);
                }
            }
            Cmd::FormatBuildFiles => {
                let files = |ws: &Workspace| {
                    let ours = ws.projects.iter().filter(|p| p.packages.is_none());
                    ours.map(|p| p.build_file.clone()).collect::<Vec<_>>()
                };
                self.try_run(|ws| {
                    let mut plan = ops::format(ws, &files(ws))?;
                    if plan.notes.is_empty() {
                        plan.notes.push("Build files are already tidy".into());
                    }
                    Ok(plan)
                });
            }
            _ => {
                let Some(d) = self.docs.get_mut(self.active) else { return };
                match c {
                    Cmd::Undo => d.undo(),
                    Cmd::Redo => d.redo(),
                    Cmd::ToggleComment => d.toggle_comment(),
                    Cmd::SelectAll => (d.anchor, d.cursor) = (0, d.buffer.len()),
                    Cmd::SelectLine => d.select_line(),
                    Cmd::DuplicateLine => d.duplicate_lines(),
                    Cmd::MoveLineUp => d.move_lines(false),
                    Cmd::MoveLineDown => d.move_lines(true),
                    Cmd::Indent => d.indent_lines(),
                    Cmd::Dedent => d.dedent_lines(),
                    _ => {}
                }
            }
        }
    }

    fn about_target(&mut self, f: impl FnOnce(&App, Label) -> Dialog) {
        match self.current_target() {
            Some(l) => self.dialog = Some(f(self, l)),
            None => self.fail("There is no project to do that to"),
        }
    }

    /// The program that Run and Debug are about.
    pub fn program_to_run(&self) -> Option<Label> {
        // In a library that nothing around it runs, it is about the last one.
        // The point of having a debugger is often a test that fails.
        let test = |l: &Label| {
            let cargo = self.ws.as_ref().is_some_and(|ws| ws.engine == Engine::Cargo);
            cargo && self.target(l).is_some_and(|t| t.kind == Kind::Test)
        };
        if let Some(l) = self.current_target().filter(test) {
            return Some(l);
        }
        let last = || self.running.last.clone().filter(|l| self.target(l).is_some());
        self.fitting(Verb::Run).or_else(last)
    }

    fn launch_current(&mut self, how: How) {
        match self.program_to_run() {
            Some(l) => self.launch(how, l),
            None if self.ws.is_none() => self.fail("Open a workspace first"),
            None => self.fail("Which program? Right-click one and pick Run"),
        }
    }

    fn fitting(&self, verb: Verb) -> Option<Label> {
        let ws = self.ws.as_ref()?;
        let want = match verb {
            Verb::Build => None,
            // With Cargo, tests are in the code of everything.
            Verb::Test if ws.engine == Engine::Cargo => None,
            Verb::Test => Some(Kind::Test),
            Verb::Run => Some(Kind::Binary),
        };
        let current = self.current_target();
        let fits = |t: &Target| want.is_none_or(|k| t.kind == k);
        let label = current.as_ref().and_then(|l| {
            let (p, t) = ws.target(l)?;
            // Testing a library means running the test next to it.
            let near = if fits(t) { Some(t) } else { p.targets.iter().find(|t| fits(t)) };
            near.map(|t| t.label.clone())
        });
        // With one program around, "run" is not ambiguous.
        let mut all = ws.shown().filter(|(_, t)| fits(t)).map(|(_, t)| t.label.clone());
        label.or_else(|| all.next().filter(|_| all.next().is_none()))
    }

    fn build_current(&mut self, verb: Verb) {
        match self.fitting(verb) {
            Some(l) => self.build(verb, vec![l]),
            None if self.ws.is_none() => self.fail("Open a workspace first"),
            None => self.fail(format!("There is nothing to {} here", verb.name())),
        }
    }
}

/// Sends text through a program.
fn pipe(cmd: &[String], dir: Option<&Path>, text: &str) -> Result<String, String> {
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let mut child = c.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{} is not installed", cmd[0]),
        _ => format!("{}: {e}", cmd[0]),
    })?;
    let stdin = child.stdin.take();
    let input = text.to_string();
    // Written from another thread: a full pipe on both ends would lock up.
    let writer = std::thread::spawn(move || stdin.map(|mut s| s.write_all(input.as_bytes())));
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{}: {}", cmd[0], err.lines().take(4).collect::<Vec<_>>().join("\n")));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("{} returned something odd", cmd[0]))
}
