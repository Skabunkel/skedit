//! The window with all languages: what is here, what others share, and a profile.

use crate::app::{Act, App};
use crate::{icons, theme, widgets};
use eframe::egui::{
    Align, Button, Context, Frame, Key, Label as Text, Layout, Margin, RichText, ScrollArea,
    Stroke, TextEdit, Ui, vec2,
};
use skedit_core::dirs;
use skedit_core::share::{self, Fetched, Hit, Plan, Profile, Updated, clean};
use skedit_core::template::{self, Origin, Template};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

type Res<T> = Result<T, String>;

/// None is the profile.
type Which = Option<Box<Template>>;

enum Done {
    Found(Res<Vec<Hit>>),
    Fetched(Res<Box<Fetched>>),
    Plan(Res<Box<Plan>>),
    Updated(Which, Res<Updated>),
}

/// Something to say yes or no to.
enum Ask {
    Add(Box<Fetched>),
    Use(Box<Plan>),
    /// An update that runs these programs, for this version.
    Update(Which, Vec<String>, String),
    /// How to publish a profile that was just made.
    Publish(PathBuf),
}

struct Mine {
    profile: Res<Profile>,
    missing: Vec<String>,
    only_here: Option<&'static str>,
}

#[derive(Default)]
pub struct Languages {
    text: String,
    working: Option<(String, Receiver<Done>)>,
    ask: Option<Ask>,
    /// What was searched for, and what came back.
    hits: Option<(String, Vec<Hit>)>,
    mine: Option<Mine>,
    /// Whether `mine` was looked up. That takes a moment, so not every frame.
    looked: bool,
    focused: bool,
    error: String,
    note: String,
    /// Waiting for a second click on "Remove".
    sure: Option<PathBuf>,
}

fn name_of(w: &Which) -> &str {
    w.as_ref().map_or("your profile", |t| &t.name)
}

fn programs(ui: &mut Ui, all: &[String]) {
    for c in all {
        let text = RichText::new(format!("    {}", clean(c)));
        ui.add(Text::new(text.font(theme::mono(12.0)).color(theme::AMBER)).wrap());
    }
}

fn about(ui: &mut Ui, t: &Template) {
    ui.label(RichText::new(clean(&t.name)).font(theme::bold(13.5)).color(theme::TEXT));
    if !t.description.is_empty() {
        ui.add(Text::new(RichText::new(clean(&t.description)).color(theme::TEXT3)).wrap());
    }
    let all = t.commands();
    if all.is_empty() {
        ui.label("It runs no programs.");
    } else {
        ui.label("It runs these programs when you open, check or format its files:");
        programs(ui, &all);
    }
    for w in &t.warnings {
        ui.add(Text::new(RichText::new(clean(w)).color(theme::AMBER)).wrap());
    }
    ui.add_space(8.0);
}

/// Two buttons at the bottom right. True is the one that does something.
fn answer(ui: &mut Ui, yes: &str, no: &str) -> Option<bool> {
    ui.add_space(8.0);
    let mut out = None;
    let size = vec2(ui.available_width(), 32.0);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        if widgets::primary(ui, None, yes, true).clicked() {
            out = Some(true);
        }
        if ui.add(Button::new(no).min_size(vec2(76.0, 30.0))).clicked() {
            out = Some(false);
        }
    });
    out
}

fn head(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::bold(14.0)).color(theme::TEXT));
    ui.add_space(4.0);
}

fn card(ui: &mut Ui, title: &str, sub: &str, buttons: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            let size = vec2(ui.available_width(), 36.0);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_size(size);
                buttons(ui);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let title = RichText::new(title).font(theme::bold(13.5)).color(theme::TEXT);
                    ui.add(Text::new(title).truncate());
                    let sub = RichText::new(sub).size(12.0).color(theme::TEXT3);
                    ui.add(Text::new(sub).truncate());
                });
            });
        });
}

impl Languages {
    /// Opens with a search, for someone who has a file nobody knows.
    pub fn looking_for(text: &str, ctx: &Context) -> Languages {
        let mut l = Languages { text: text.into(), ..Languages::default() };
        l.go(ctx);
        l
    }

    /// The network takes its time, so all of that is for another thread.
    fn start(&mut self, ctx: &Context, what: String, f: impl FnOnce() -> Done + Send + 'static) {
        if self.working.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.working = Some((what, rx));
        self.error.clear();
        self.note.clear();
    }

    fn fetch(&mut self, ctx: &Context, source: String) {
        let what = format!("Getting {source}");
        self.start(ctx, what, move || Done::Fetched(share::fetch(&source).map(Box::new)));
    }

    fn update(&mut self, ctx: &Context, which: Which, agreed: Option<String>) {
        let what = format!("Updating {}", name_of(&which));
        self.start(ctx, what, move || {
            let agreed = agreed.as_deref();
            let r = match (&which, Profile::mine()) {
                (Some(t), _) => share::update(t, agreed),
                (None, Some(p)) => p.and_then(|p| p.update(agreed)),
                (None, None) => Err("there is no profile".into()),
            };
            Done::Updated(which, r)
        });
    }

    /// Does what the text says: an address, a person's profile, or words.
    fn go(&mut self, ctx: &Context) {
        let text = self.text.trim().to_string();
        if text.is_empty() {
            self.hits = None;
        } else if text.strip_prefix("github:").is_some_and(|t| !t.contains('/')) {
            let what = format!("Getting the profile of {text}");
            self.start(ctx, what, move || Done::Plan(share::fetch_profile(&text).map(Box::new)));
        } else if text.contains([':', '/', '\\']) || text.starts_with('~') {
            self.fetch(ctx, text);
        } else {
            let what = "Looking on GitHub".to_string();
            self.hits = Some((text.clone(), vec![]));
            self.start(ctx, what, move || Done::Found(share::find(&text)));
        }
    }

    fn take(&mut self, done: Done, app: &mut App) {
        match done {
            Done::Found(Ok(all)) => {
                if let Some((_, hits)) = &mut self.hits {
                    *hits = all;
                }
            }
            Done::Fetched(Ok(f)) => self.ask = Some(Ask::Add(f)),
            Done::Plan(Ok(p)) => self.ask = Some(Ask::Use(p)),
            Done::Updated(which, Ok(Updated::Asks { commands, version })) => {
                self.ask = Some(Ask::Update(which, commands, version));
            }
            Done::Updated(_, Ok(Updated::Done(said))) => {
                self.note = said;
                self.changed(app);
            }
            Done::Found(Err(e)) => {
                self.hits = None;
                self.error = e;
            }
            Done::Fetched(Err(e)) | Done::Plan(Err(e)) | Done::Updated(_, Err(e)) => self.error = e,
        }
    }

    fn changed(&mut self, app: &mut App) {
        self.looked = false;
        app.reload_templates();
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) -> bool {
        if let Some(done) = self.working.as_ref().and_then(|(_, w)| w.try_recv().ok()) {
            self.working = None;
            self.take(done, app);
        }
        if let Some(ask) = self.ask.take() {
            self.ask = self.asking(ui, ask, app, acts);
            return true;
        }
        if !self.looked {
            self.looked = true;
            self.mine = Profile::mine().map(|profile| Mine {
                missing: profile.as_ref().map_or(vec![], |p| p.missing(&app.templates)),
                only_here: profile.as_ref().ok().and_then(Profile::only_here),
                profile,
            });
        }
        let busy = self.working.is_some();
        ui.horizontal(|ui| {
            let id = ui.scope_id().with("text");
            let r = ui.add_enabled(
                !busy,
                TextEdit::singleline(&mut self.text)
                    .id(id)
                    .hint_text("zig, @someone, or github:someone/something")
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(ui.available_width() - 90.0),
            );
            if !std::mem::replace(&mut self.focused, true) {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let address = self.text.contains([':', '/', '\\', '~']);
            let text = if address { "Get" } else { "Search" };
            let ready = !busy && !self.text.trim().is_empty();
            if widgets::primary(ui, None, text, ready).clicked() || (enter && ready) {
                self.go(ui.ctx());
            }
        });
        let wait = self.working.as_ref().map_or("", |(what, _)| what);
        for (text, color) in
            [(self.error.as_str(), theme::RED), (&self.note, theme::TEXT3), (wait, theme::CORAL)]
        {
            if !text.is_empty() {
                ui.add(Text::new(RichText::new(text).color(color)).wrap());
            }
        }
        ui.add_space(8.0);
        let mut open = true;
        ScrollArea::vertical().max_height(420.0).min_scrolled_height(420.0).show(ui, |ui| {
            self.found(ui, acts);
            self.profile(ui, app, acts, &mut open);
            widgets::section(ui, "On this computer");
            for t in &app.templates.clone().all {
                self.installed(ui, app, t, acts, &mut open);
            }
        });
        open
    }

    fn found(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some((text, hits)) = self.hits.clone() else { return };
        widgets::section(ui, "On GitHub");
        if hits.is_empty() && self.working.is_none() {
            let text = format!("Nobody shares anything like \"{text}\" yet");
            ui.label(RichText::new(text).color(theme::TEXT3));
        }
        for h in hits {
            let stars = if h.stars > 0 { format!("   ★ {}", h.stars) } else { String::new() };
            let title = format!("{}{stars}", h.source.trim_start_matches("github:"));
            card(ui, &title, &h.about, |ui| {
                if ui.add_enabled(self.working.is_none(), Button::new("Add")).clicked() {
                    self.fetch(ui.ctx(), h.source.clone());
                }
                if !h.link.is_empty()
                    && widgets::icon_button(ui, icons::EXTERNAL, "Look at it on GitHub").clicked()
                {
                    acts.push(Act::Browse(h.link.clone()));
                }
            });
        }
        ui.add_space(6.0);
    }

    fn profile(&mut self, ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>, open: &mut bool) {
        widgets::section(ui, "Your profile");
        let Some(m) = &self.mine else {
            let sub = "One repository with every language you use. Got one? Type github:you above";
            let mut make = false;
            card(ui, "None yet", sub, |ui| {
                let tip = "Your own languages move into it, and the ones from others are listed";
                make = ui.button("Make one").on_hover_text(tip).clicked();
            });
            if make {
                match share::new_profile(&app.templates) {
                    Ok(p) => self.ask = Some(Ask::Publish(p.dir)),
                    Err(e) => self.error = e,
                }
                self.changed(app);
            }
            ui.add_space(6.0);
            return;
        };
        let dir = dirs::profile();
        let from_git = dir.join(".git").exists();
        let sub = match (&m.profile, m.only_here) {
            (Err(e), _) => e.clone(),
            (_, Some(why)) => why.to_string(),
            (Ok(p), _) => crate::projects::plural(p.languages.len(), "language"),
        };
        let missing = m.missing.clone();
        let mut update = false;
        let mut publish = false;
        card(ui, &dirs::shorten(&dir), &sub, |ui| {
            if ui.button("Edit").clicked() {
                acts.push(Act::Open(dir.join(share::PROFILE)));
                *open = false;
            }
            if from_git {
                update = ui.button("Update").clicked();
            } else {
                publish = ui.button("Publish…").clicked();
            }
        });
        if update {
            self.update(ui.ctx(), None, None);
        }
        if publish {
            self.ask = Some(Ask::Publish(dir));
        }
        for l in missing {
            card(ui, &l, "In your profile, but not on this computer", |ui| {
                if ui.button("Add").clicked() {
                    self.fetch(ui.ctx(), l.clone());
                }
            });
        }
        ui.add_space(6.0);
    }

    fn installed(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        t: &Template,
        acts: &mut Vec<Act>,
        open: &mut bool,
    ) {
        // Those of the profile go away with it, or by taking them out there.
        let in_profile = t.dir.starts_with(dirs::profile());
        let name = match t.origin {
            Origin::Bundled => t.name.clone(),
            Origin::Own if in_profile => format!("{}   in your profile", clean(&t.name)),
            Origin::Own => format!("{}   yours", clean(&t.name)),
            Origin::Shared => format!("{}   shared", clean(&t.name)),
        };
        card(ui, &name, &clean(&t.description), |ui| {
            let sure = self.sure.as_ref() == Some(&t.dir);
            if !in_profile && ui.button(if sure { "Really?" } else { "Remove" }).clicked() {
                if sure {
                    if let Err(e) = fs::remove_dir_all(&t.dir) {
                        self.error = e.to_string();
                    }
                    self.changed(app);
                } else {
                    self.sure = Some(t.dir.clone());
                }
            }
            if t.origin == Origin::Shared && ui.button("Update").clicked() {
                self.update(ui.ctx(), Some(Box::new(t.clone())), None);
            }
            if ui.button("Edit").clicked() {
                // People who fix colours want this one too.
                if let [l] = &t.languages[..]
                    && let Some(s) = &l.syntax_file
                {
                    acts.push(Act::Open(t.dir.join(s)));
                }
                acts.push(Act::Open(t.dir.join(template::MANIFEST)));
                *open = false;
            }
        });
    }

    /// Shows a question, and returns it for as long as there is no answer.
    fn asking(&mut self, ui: &mut Ui, ask: Ask, app: &mut App, acts: &mut Vec<Act>) -> Option<Ask> {
        let scroll = || ScrollArea::vertical().max_height(400.0);
        match ask {
            Ask::Add(f) => {
                head(ui, &format!("Add {}?", clean(&f.source)));
                scroll().show(ui, |ui| about(ui, &f.template));
                match answer(ui, "Add it", "Not now") {
                    None => return Some(Ask::Add(f)),
                    Some(false) => {}
                    Some(true) => {
                        match f.install() {
                            Ok(t) => self.note = format!("{} is ready", t.name),
                            Err(e) => self.error = e,
                        }
                        self.text.clear();
                        self.changed(app);
                    }
                }
            }
            Ask::Use(p) => {
                head(ui, &format!("Use {} as your profile?", clean(&p.source)));
                scroll().show(ui, |ui| {
                    p.templates().for_each(|t| about(ui, t));
                    for t in &p.trouble {
                        let text = RichText::new(format!("Could not get: {}", clean(t)));
                        ui.add(Text::new(text.color(theme::AMBER)).wrap());
                    }
                });
                match answer(ui, "Use it", "Not now") {
                    None => return Some(Ask::Use(p)),
                    Some(false) => {}
                    Some(true) => {
                        match p.install() {
                            Ok(said) if said.is_empty() => self.note = "All of it is ready".into(),
                            Ok(said) => self.note = said.join("\n"),
                            Err(e) => self.error = e,
                        }
                        self.text.clear();
                        self.changed(app);
                    }
                }
            }
            Ask::Update(which, commands, version) => {
                head(ui, &format!("The new version of {} wants to run more", name_of(&which)));
                ui.label("It has these programs, and the one you have does not:");
                scroll().show(ui, |ui| programs(ui, &commands));
                match answer(ui, "Update", "Keep mine") {
                    None => return Some(Ask::Update(which, commands, version)),
                    Some(false) => {}
                    Some(true) => self.update(ui.ctx(), which, Some(version)),
                }
            }
            Ask::Publish(dir) => {
                head(ui, "Put your profile on GitHub");
                ui.label("Make an empty repository called skedit, then run this in a terminal:");
                ui.add_space(4.0);
                let steps = share::how_to_publish(&dir);
                let mono = RichText::new(steps.trim_end()).font(theme::mono(12.0));
                ui.add(Text::new(mono.color(theme::TEXT2)).wrap());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        acts.push(Act::Copy(steps.clone()));
                    }
                    if ui.button("Open github.com/new").clicked() {
                        acts.push(Act::Browse("https://github.com/new?name=skedit".into()));
                    }
                });
                let more = format!(
                    "A repository with the topic {} shows up when people search. \
                     Someone else, or you on another computer, types github:your-name here.",
                    share::TOPIC
                );
                ui.add_space(6.0);
                ui.add(Text::new(RichText::new(more).size(12.0).color(theme::TEXT3)).wrap());
                match answer(ui, "Done", "Later") {
                    None => return Some(Ask::Publish(dir)),
                    Some(_) => self.looked = false,
                }
            }
        }
        None
    }
}
