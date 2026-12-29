//! The window around everything: title bar, sidebars, tabs, status bar.

use crate::app::{Act, App, Hover, View};
use crate::commands::{self, Cmd, MENUS};
use crate::dialogs;
use crate::editor::{self, Look, Mark, PopupKey};
use crate::icons::{self, Icon};
use crate::theme;
use crate::widgets::{self, MenuItem, item, menu_line};
use crate::{checks, debug, files, graph, panel, perf, projects};
use eframe::egui::{
    self, Align, Align2, Area, CentralPanel, Context, CursorIcon, Frame, Id, Key, Layout, Margin,
    MenuBar, Order, Panel, Pos2, Rect, ResizeDirection, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui, ViewportCommand, pos2, vec2,
};
use skedit_core::engine::Engine;
use skedit_core::{dirs, recent};
use std::time::Duration;

impl App {
    pub fn draw(&mut self, ui: &mut Ui) {
        self.poll();
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        self.shortcuts(&ctx, &mut acts);

        let flat = |fill| Frame::new().fill(fill);
        Panel::top("title")
            .exact_size(38.0)
            .frame(flat(theme::PANEL))
            .show_separator_line(false)
            .show(ui, |ui| {
                self.title_bar(ui, &mut acts);
            });
        Panel::bottom("status")
            .exact_size(25.0)
            .frame(flat(theme::PANEL))
            .show_separator_line(false)
            .show(ui, |ui| {
                self.status_bar(ui, &mut acts);
            });
        if self.folder.is_some() {
            Panel::left("rail").exact_size(46.0).resizable(false).frame(flat(theme::PANEL)).show(
                ui,
                |ui| {
                    self.rail(ui, &mut acts);
                },
            );
        }
        if self.folder.is_some() && self.sidebar {
            Panel::left("side")
                .default_size(290.0)
                .size_range(180.0..=640.0)
                .frame(flat(theme::PANEL))
                .show(ui, |ui| match self.view {
                    View::Projects => projects::show(ui, self, &mut acts),
                    View::Files => files::show(ui, self, &mut acts),
                    View::Build => graph::side(ui, self, &mut acts),
                    View::Debug => debug::side(ui, self, &mut acts),
                });
        }
        if self.view == View::Build && self.selected.is_some() {
            let frame = flat(theme::PANEL).inner_margin(Margin::symmetric(16, 0));
            Panel::right("inspector")
                .default_size(320.0)
                .size_range(240.0..=520.0)
                .frame(frame)
                .show(ui, |ui| {
                    graph::inspector(ui, self, &mut acts);
                });
        }
        if self.panel.open {
            let frame = flat(theme::PANEL);
            Panel::bottom("output")
                .default_size(260.0)
                .size_range(90.0..=900.0)
                .resizable(true)
                .frame(frame)
                .show(ui, |ui| {
                    panel::show(ui, self, &mut acts);
                });
        }
        CentralPanel::default().frame(flat(theme::WINDOW)).show(ui, |ui| {
            if self.view == View::Build {
                graph::canvas(ui, self, &mut acts);
            } else if self.docs.is_empty() {
                self.welcome(ui, &mut acts);
            } else {
                self.editor(ui, &mut acts);
            }
        });

        self.toast(&ctx);
        if let Some(mut p) = self.palette.take()
            && p.show(&ctx, self, &mut acts)
        {
            self.palette = Some(p);
        } else if self.dialog.is_none()
            && acts.is_empty()
            && self.palette.is_none()
            && self.palette_was_open
        {
            self.focus_editor = true;
        }
        self.palette_was_open = self.palette.is_some();
        dialogs::show(&ctx, self, &mut acts);
        resize_edges(ui);
        for a in acts {
            self.act(a);
        }
        self.hold_time();
    }

    fn shortcuts(&mut self, ctx: &Context, acts: &mut Vec<Act>) {
        if self.dialog.is_some() || self.palette.is_some() {
            return;
        }
        let editing = ctx.memory(|m| m.has_focus(editor_id()));
        // A search box or filter has its own idea of select all and undo.
        let elsewhere = !editing && ctx.egui_wants_keyboard_input();
        let (terminal, debugging) = (self.panel.focused(ctx), self.debugging());
        acts.extend(
            commands::pressed(ctx, elsewhere, terminal, debugging).into_iter().map(Act::Cmd),
        );
        if terminal {
            return;
        }
        if self.find.open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F3)) {
            acts.push(Act::Search(false));
        }
        if self.find.open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F3)) {
            acts.push(Act::Search(true));
        }
    }

    fn title_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let bar = ui.max_rect();
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, theme::BORDER));
        let drag = ui.interact(bar, Id::unique("title drag"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        if drag.double_clicked() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add_space(8.0);
                let (mark, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                icons::paint_in(ui.painter(), icons::BOXES, mark, 17.0, theme::CORAL);
                MenuBar::new().ui(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                    for m in MENUS {
                        ui.menu_button(m, |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for c in commands::ALL.iter().filter(|c| c.menu == m) {
                                if c.line {
                                    menu_line(ui);
                                }
                                let entry = MenuItem::new(c.icon, c.label)
                                    .key(commands::key_text(ui.ctx(), c));
                                if item(ui, entry.enabled(self.can(c.cmd))) {
                                    acts.push(Act::Cmd(c.cmd));
                                }
                            }
                        });
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_space(6.0);
                    if widgets::icon_button(ui, icons::X, "Close").clicked() {
                        acts.push(Act::Cmd(Cmd::Quit));
                    }
                    if widgets::icon_button(ui, icons::SQUARE, "Maximize").clicked() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                    }
                    if widgets::icon_button(ui, icons::MINUS, "Minimize").clicked() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
                    }
                    ui.add_space(8.0);
                    if self.ws.as_ref().is_some_and(|w| w.buildable) {
                        self.build_buttons(ui, acts);
                    }
                });
            },
        );
        let name = match (&self.folder, self.docs.get(self.active)) {
            (Some(f), _) => f.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            (None, Some(d)) => d.name.clone(),
            _ => "skedit".into(),
        };
        // Only when there is room between the menus and the buttons.
        if bar.width() > 1150.0 {
            widgets::text_at(
                ui,
                bar.center(),
                Align2::CENTER_CENTER,
                &name,
                theme::ui(13.0),
                theme::TEXT3,
            );
        }
    }

    fn build_buttons(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        if self.busy() {
            if ui.add(egui::Button::new("Stop").min_size(vec2(64.0, 26.0))).clicked() {
                acts.push(Act::Cmd(Cmd::StopBuild));
            }
            ui.add(egui::Spinner::new().size(14.0).color(theme::CORAL));
            return;
        }
        let current = self.current_target();
        let kind = current.as_ref().and_then(|l| self.target(l)).map(|t| t.kind);
        if widgets::primary(ui, Some(icons::HAMMER), "Build", current.is_some()).clicked() {
            acts.push(Act::Cmd(Cmd::BuildProject));
        }
        let key = |c| commands::key_text(ui.ctx(), commands::info(c));
        let (run, test) =
            (format!("Run  {}", key(Cmd::RunProject)), format!("Test  {}", key(Cmd::TestProject)));
        let bug = format!("Debug  {}", key(Cmd::DebugProject));
        let stop = format!("Stop  {}", key(Cmd::StopBuild));
        let cargo = self.ws.as_ref().is_some_and(|ws| ws.engine == Engine::Cargo);
        if self.debugging() {
            // Five of them, in the order they have everywhere.
            let size = vec2(5.0 * 28.0, 28.0);
            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                debug::controls(ui, self, acts);
            });
        } else if kind == Some(skedit_core::template::Kind::Test) {
            if cargo && widgets::icon_button(ui, icons::BUG, &bug).clicked() {
                acts.push(Act::Cmd(Cmd::DebugProject));
            }
            if widgets::icon_button(ui, icons::FLASK, &test).clicked() {
                acts.push(Act::Cmd(Cmd::TestProject));
            }
        } else {
            if widgets::icon_button(ui, icons::BUG, &bug).clicked() {
                acts.push(Act::Cmd(Cmd::DebugProject));
            }
            if widgets::icon_button(ui, icons::PLAY, &run).clicked() {
                acts.push(Act::Cmd(Cmd::RunProject));
            }
            if self.program_runs() && widgets::icon_button(ui, icons::STOP, &stop).clicked() {
                acts.push(Act::Cmd(Cmd::StopBuild));
            }
        }
        perf::button(ui, self, acts);
        if let Some(l) = current {
            ui.add_space(6.0);
            let text = widgets::fit(ui, &l.to_string(), theme::mono(11.5), theme::TEXT3, 260.0);
            let (rect, r) = ui.allocate_exact_size(text.size() + vec2(16.0, 8.0), Sense::click());
            ui.painter().rect(
                rect,
                5,
                theme::RAISED,
                Stroke::new(1.0, theme::BORDER),
                egui::StrokeKind::Inside,
            );
            ui.painter().galley(rect.min + vec2(8.0, 4.0), text, theme::TEXT3);
            r.on_hover_text("What Build, Run and Test are about. Right-click for more")
                .context_menu(|ui| {
                    projects::target_menu(ui, self, &l, acts);
                });
        }
    }

    /// Whether a command makes sense right now. Grey in menus when not.
    fn can(&self, c: Cmd) -> bool {
        use Cmd::*;
        let doc = self.docs.get(self.active);
        match c {
            Save | CloseTab | Undo | Redo | Find | Replace | FormatDocument | ToggleComment
            | SelectAll | SelectLine | DuplicateLine | MoveLineUp | MoveLineDown | Indent
            | Dedent | GoToLine | GoToDefinition | FindUses | Rename | GoToSymbol | WhyColour
            | Complete | NextTab | PrevTab => doc.is_some(),
            SaveAll => self.docs.iter().any(|d| d.buffer.is_dirty()),
            CloseFolder | QuickOpen | GoToAnySymbol | ViewFiles | ViewProjects | ViewBuild
            | ViewDebug | ToggleSidebar | ToggleAllFiles | Refresh => self.folder.is_some(),
            AddPackage => self.ws.as_ref().is_some_and(|ws| {
                let l = self.current_target();
                l.and_then(|l| ws.registry(ws.target(&l)?.1)).is_some()
            }),
            AddFile | AddDependency | EditBuildFile | FormatBuildFiles => {
                self.current_target().is_some()
            }
            DebugProject if self.debugging() => {
                self.running.debug.as_ref().is_some_and(|d| d.session.stopped())
            }
            StepOver | StepInto | StepOut => {
                self.running.debug.as_ref().is_some_and(|d| d.session.stopped())
            }
            Pause => self
                .running
                .debug
                .as_ref()
                .is_some_and(|d| d.session.state == skedit_core::dap::State::Running),
            QuickFix => doc.is_some_and(|d| d.path.is_some()),
            CheckAll => self.ws.as_ref().is_some_and(|w| w.buildable),
            ToggleBreakpoint => doc.is_some_and(|d| d.path.is_some()),
            ShowPerformance => self.running.perf.is_some(),
            BuildProject | BuildAll | TestProject | TestAll | RunProject | DebugProject
            | WatchMemory => !self.busy() && self.ws.as_ref().is_some_and(|w| w.buildable),
            StopBuild => self.busy() || self.program_runs(),
            _ => true,
        }
    }

    fn rail(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(8.0);
        let button = |ui: &mut Ui, icon: Icon, tip: &str, on: bool| {
            let (rect, r) = ui.allocate_exact_size(vec2(46.0, 38.0), Sense::click());
            let inner = Rect::from_center_size(rect.center(), vec2(34.0, 34.0));
            if on {
                ui.painter().rect_filled(inner, 8, theme::CORAL_DIM);
            } else if r.hovered() {
                ui.painter().rect_filled(inner, 8, theme::HOVER);
            }
            let color = match (on, r.hovered()) {
                (true, _) => theme::CORAL,
                (_, true) => theme::TEXT,
                _ => theme::TEXT3,
            };
            icons::paint_in(ui.painter(), icon, rect, 19.0, color);
            r.on_hover_text(tip).clicked()
        };
        let tip = |c| {
            let i = commands::info(c);
            format!("{}  {}", i.label, commands::key_text(ui.ctx(), i))
        };
        let hide =
            format!("Hide  {}", commands::key_text(ui.ctx(), commands::info(Cmd::ToggleSidebar)));
        let tips = [
            tip(Cmd::ViewProjects),
            tip(Cmd::ViewFiles),
            tip(Cmd::ViewBuild),
            tip(Cmd::TogglePanel),
            tip(Cmd::Settings),
            tip(Cmd::ViewDebug),
        ];
        for (view, icon, cmd, tip) in [
            (View::Projects, icons::KANBAN, Cmd::ViewProjects, &tips[0]),
            (View::Files, icons::FILE, Cmd::ViewFiles, &tips[1]),
            (View::Build, icons::NETWORK, Cmd::ViewBuild, &tips[2]),
            (View::Debug, icons::BUG, Cmd::ViewDebug, &tips[5]),
        ] {
            // The icon of what is showing puts it away, and brings it back.
            let showing = self.view == view && self.sidebar;
            let (cmd, tip) = if showing { (Cmd::ToggleSidebar, &hide) } else { (cmd, tip) };
            // The graph itself stays on screen without its list.
            let on = showing || (self.view == view && view == View::Build);
            if button(ui, icon, tip, on) {
                acts.push(Act::Cmd(cmd));
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(8.0);
            if button(ui, icons::SETTINGS, &tips[4], false) {
                acts.push(Act::Cmd(Cmd::Settings));
            }
            if button(ui, icons::TERMINAL, &tips[3], self.panel.open) {
                acts.push(Act::Cmd(Cmd::TogglePanel));
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let bar = ui.max_rect();
        ui.painter().hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, theme::BORDER));
        let text = |s: String| RichText::new(s).font(theme::ui(12.0)).color(theme::TEXT3);
        let link = |ui: &mut Ui, s: String, tip: &str| {
            let r = ui.add(egui::Label::new(text(s)).sense(Sense::click()));
            r.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked()
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.add_space(14.0);
            if self.opening {
                ui.label(text("looking for projects…".into()));
            }
            if let Some(ws) = self.ws.as_ref().filter(|w| w.has_projects()) {
                let n = ws.targets().filter(|(p, _)| p.packages.is_none()).count();
                ui.label(text(format!("{} · {}", ws.engine.name(), projects::plural(n, "target"))));
            }
            let (e, w) = self.checks.count();
            for (n, what, color) in [(e, "error", theme::RED), (w, "warning", theme::AMBER)] {
                if n > 0 {
                    let label = egui::Label::new(text(projects::plural(n, what)).color(color));
                    let r = ui.add(label.sense(Sense::click())).on_hover_text("Show them");
                    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        acts.push(Act::Cmd(Cmd::ShowProblems));
                    }
                }
            }
            if self.checks.is_busy() {
                ui.label(text("checking…".into()));
            }
            if let Some(m) = self.message.as_ref().filter(|m| !m.error && m.since.elapsed() < Duration::from_secs(8)) {
                let line = m.text.lines().next().unwrap_or("");
                ui.add(egui::Label::new(text(line.into())).truncate());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(14.0);
                let Some(d) = self.docs.get(self.active) else { return };
                let (line, col) = d.line_col(d.cursor);
                let start = d.cursor - col;
                // Columns count characters, as people do.
                let col = if col < 100_000 { d.buffer.text(start..d.cursor).chars().count() as u64 } else { col };
                if link(ui, format!("Ln {}, Col {}", line + 1, col + 1), "Go to line") {
                    acts.push(Act::Cmd(Cmd::GoToLine));
                }
                let r = d.selection();
                if !r.is_empty() {
                    let n = r.end - r.start;
                    let n = if n < 100_000 { d.buffer.text(r).chars().count() as u64 } else { n };
                    ui.label(text(format!("{n} selected")));
                }
                let name = d.language.as_ref().map_or("Plain text", |l| &l.name).to_string();
                let r = ui.add(egui::Label::new(text(name)).sense(Sense::click()));
                let r = r.on_hover_cursor(CursorIcon::PointingHand);
                egui::Popup::menu(&r).show(|ui| {
                    if let Some(p) = &d.path {
                        let now = d.language.as_ref().map(|l| &l.name);
                        for (t, l) in self.templates.languages(p) {
                            let on = now == Some(&l.name);
                            let icon = if on { icons::CHECK } else { icons::FILE };
                            let what = format!("{} from {}", l.name, t.name);
                            if item(ui, MenuItem::new(icon, &what)) {
                                acts.push(Act::Choose(p.clone(), t.name.clone()));
                            }
                        }
                        if let Some(like) = self.templates.like(p) {
                            let what = format!("Find {like} on GitHub");
                            if item(ui, MenuItem::new(icons::SEARCH, &what)) {
                                acts.push(Act::FindLanguage(like.trim_start_matches('.').into()));
                            }
                        }
                    }
                    if item(ui, MenuItem::new(icons::PACKAGE, "All languages…")) {
                        acts.push(Act::Cmd(Cmd::Languages));
                    }
                });
                if d.buffer.newline() == "\r\n" {
                    ui.label(text("CRLF".into()));
                }
                if d.buffer.loading().is_some() {
                    ui.label(text("reading…".into()).color(theme::CORAL));
                } else if d.plain {
                    ui.label(text(format!("{} MB, no colours", d.buffer.len() / 1_048_576))).on_hover_text(
                        "Large files are shown without colours or language server. Change plain_above_mb in the settings to move the limit",
                    );
                }
                if d.read_only {
                    ui.label(text("binary, read only".into()).color(theme::AMBER));
                }
                let lang = d.language.clone();
                let server = lang.as_ref().map(|l| l.lsp.join(" "));
                if let Some(l) = lang.as_ref()
                    && let Some(s) = self.servers.of(l)
                {
                    let state = if !s.ready { "starting" } else { s.busy.as_str() };
                    let more = if state.is_empty() { String::new() } else { format!(": {state}") };
                    ui.label(text(format!("{}{more}", s.name)));
                } else if let Some(why) = server.and_then(|k| self.servers.failed.get(&k)) {
                    let short: String = why.chars().take(70).collect();
                    let r = ui.add(egui::Label::new(text(short).color(theme::AMBER)).sense(Sense::click()));
                    let install = lang.as_ref().and_then(|l| l.lsp_install.as_deref());
                    let how = install.map(|i| format!("\n\nIf it is not installed yet, this does it:\n{i}"));
                    let tip = format!("{why}{}\n\nEverything else works without it. Click for more", how.unwrap_or_default());
                    let r = r.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip);
                    egui::Popup::menu(&r).show(|ui| {
                        if item(ui, MenuItem::new(icons::REFRESH, "Try again")) {
                            acts.push(Act::Cmd(Cmd::Refresh));
                        }
                        if let Some(i) = install
                            && item(ui, MenuItem::new(icons::TERMINAL, &format!("Copy \"{i}\"")))
                        {
                            acts.push(Act::Copy(i.to_string()));
                        }
                    });
                }
            });
        });
    }

    fn tabs(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
        ui.painter().rect_filled(bar, 0, theme::PANEL);
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, theme::BORDER));
        let mut ui = ui.new_child(
            egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Min)),
        );
        ScrollArea::horizontal()
            .auto_shrink(false)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, d) in self.docs.iter().enumerate() {
                    let on = i == self.active;
                    let color = if on { theme::TEXT } else { theme::TEXT3 };
                    // Two files with one name need their folders to tell them apart.
                    let twin =
                        self.docs.iter().enumerate().any(|(j, o)| j != i && o.name == d.name);
                    let folder =
                        d.path.as_ref().and_then(|p| p.parent()?.file_name()).filter(|_| twin);
                    let name = match folder {
                        Some(f) => format!("{}/{}", f.to_string_lossy(), d.name),
                        None => d.name.clone(),
                    };
                    let text = ui.painter().layout_no_wrap(name, theme::ui(13.0), color);
                    let (rect, r) =
                        ui.allocate_exact_size(vec2(text.size().x + 60.0, 38.0), Sense::click());
                    if on {
                        ui.painter().rect_filled(rect, 0, theme::WINDOW);
                        let top = Rect::from_min_size(rect.min, vec2(rect.width(), 2.0));
                        ui.painter().rect_filled(top, 0, theme::CORAL);
                    } else if r.hovered() {
                        ui.painter().rect_filled(
                            rect.with_max_y(rect.bottom() - 1.0),
                            0,
                            theme::HOVER,
                        );
                    }
                    ui.painter().vline(
                        rect.right() - 0.5,
                        rect.y_range(),
                        Stroke::new(1.0, theme::BORDER),
                    );
                    let mid = rect.center().y;
                    let icon_color = if d.conflict {
                        theme::RED
                    } else if on {
                        theme::CORAL
                    } else {
                        theme::FAINT
                    };
                    icons::paint(
                        ui.painter(),
                        projects::file_icon(&d.name),
                        pos2(rect.left() + 17.0, mid),
                        14.0,
                        icon_color,
                    );
                    ui.painter().galley(
                        pos2(rect.left() + 30.0, mid - text.size().y / 2.0),
                        text,
                        color,
                    );
                    let x =
                        Rect::from_center_size(pos2(rect.right() - 16.0, mid), vec2(18.0, 18.0));
                    let close = ui.interact(x, r.id.with("close"), Sense::click());
                    if close.hovered() {
                        ui.painter().rect_filled(x, 4, theme::BORDER);
                    }
                    if d.buffer.is_dirty() && !close.hovered() {
                        ui.painter().circle_filled(x.center(), 3.5, theme::CORAL);
                    } else if on || r.hovered() || close.hovered() {
                        icons::paint(ui.painter(), icons::X, x.center(), 12.0, theme::TEXT3);
                    }
                    if close.clicked() || r.middle_clicked() {
                        acts.push(Act::CloseTab(i));
                    } else if r.clicked() {
                        acts.push(Act::Tab(i));
                    }
                    if on && self.shown_tab != Some((i, self.docs.len())) {
                        r.scroll_to_me(None);
                        self.shown_tab = Some((i, self.docs.len()));
                    }
                    let r = match &d.path {
                        Some(p) => r.on_hover_text(dirs::shorten(p)),
                        None => r,
                    };
                    r.context_menu(|ui| {
                        if item(ui, MenuItem::new(icons::X, "Close")) {
                            acts.push(Act::CloseTab(i));
                        }
                        if item(ui, MenuItem::new(icons::X, "Close others")) {
                            acts.push(Act::CloseOthers(i));
                        }
                        if let Some(p) = &d.path {
                            menu_line(ui);
                            if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy path")) {
                                acts.push(Act::Copy(p.display().to_string()));
                            }
                            if item(ui, MenuItem::new(icons::FOLDER, "Show in files")) {
                                acts.push(Act::ShowInFiles(p.clone()));
                            }
                            if item(ui, MenuItem::new(icons::KANBAN, "Show in projects")) {
                                acts.push(Act::ShowInProjects(p.clone()));
                            }
                        }
                    });
                }
            });
    }

    fn breadcrumbs(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(path) = self.docs.get(self.active).and_then(|d| d.path.clone()) else { return };
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
        let mut parts: Vec<String> = Vec::new();
        let mut label = None;
        if let Some(ws) = &self.ws {
            if let Some((p, t)) = ws
                .owners(&path)
                .into_iter()
                .find(|(_, t)| self.selected.as_ref() == Some(&t.label))
                .or_else(|| ws.owners(&path).into_iter().next())
            {
                label = Some(t.label.clone());
                parts.extend(
                    ws.in_project(p, &path).unwrap_or_default().split('/').map(String::from),
                );
            } else if path.starts_with(&ws.root) {
                parts.extend(ws.relative(&path).split('/').map(String::from));
            } else {
                parts.push(dirs::shorten(&path));
            }
        } else {
            parts.push(dirs::shorten(&path));
        }
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(vec2(16.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        ui.spacing_mut().item_spacing.x = 5.0;
        let font = theme::mono(11.5);
        if let Some(l) = label {
            let r = ui.add(
                egui::Label::new(
                    RichText::new(l.to_string()).font(font.clone()).color(theme::CORAL_SOFT),
                )
                .sense(Sense::click()),
            );
            r.on_hover_text("Edit build file")
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
                .then(|| acts.push(Act::EditBuildFile(l.clone())));
            ui.label(RichText::new("›").color(theme::FAINT));
        }
        let last = parts.len().saturating_sub(1);
        for (i, p) in parts.into_iter().enumerate() {
            let color = if i == last { theme::TEXT2 } else { theme::FAINT };
            ui.label(RichText::new(p).font(font.clone()).color(color));
            if i != last {
                ui.label(RichText::new("›").color(theme::FAINT));
            }
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        if !self.find.open {
            return;
        }
        // Escape has already taken the keyboard away from a text field by now.
        let mut close = ui.input(|i| i.key_pressed(Key::Escape))
            && self.dialog.is_none()
            && self.palette.is_none()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|m| m.focused().is_none());
        let f = &mut self.find;
        Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let color = if f.missing { theme::RED } else { theme::TEXT };
                let id = Id::unique("find box");
                let edit = TextEdit::singleline(&mut f.needle)
                    .id(id)
                    .hint_text("Find")
                    .text_color(color)
                    .desired_width(260.0);
                let r = ui.add(edit.margin(Margin::symmetric(8, 5)));
                if std::mem::take(&mut f.focus) {
                    r.request_focus();
                    let mut s = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    let all = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(f.needle.chars().count()),
                    );
                    s.cursor.set_char_range(Some(all));
                    s.store(ui.ctx(), id);
                }
                if r.changed() {
                    f.missing = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    acts.push(Act::Search(ui.input(|i| i.modifiers.shift)));
                    r.request_focus();
                }
                // Tab goes to the other field, not to the buttons between them.
                let tabbed = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Tab));
                if ui
                    .selectable_label(f.exact_case, "Aa")
                    .on_hover_text("Match upper and lower case")
                    .clicked()
                {
                    f.exact_case = !f.exact_case;
                }
                if widgets::icon_button(ui, icons::ARROW_UP, "Previous  Shift+Enter").clicked() {
                    acts.push(Act::Search(true));
                }
                if widgets::icon_button(ui, icons::CHEVRON_DOWN, "Next  Enter").clicked() {
                    acts.push(Act::Search(false));
                }
                if f.replacing {
                    ui.add_space(8.0);
                    let edit = TextEdit::singleline(&mut f.with)
                        .hint_text("Replace with")
                        .desired_width(220.0);
                    let r = ui.add(edit.margin(Margin::symmetric(8, 5)));
                    if tabbed {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        acts.push(Act::ReplaceOne);
                        r.request_focus();
                    }
                    if ui.button("Replace").clicked() {
                        acts.push(Act::ReplaceOne);
                    }
                    if ui.button("All").clicked() {
                        acts.push(Act::ReplaceAll);
                    }
                }
                if f.job.is_some() {
                    ui.add(egui::Spinner::new().size(14.0).color(theme::CORAL));
                } else if f.missing {
                    ui.label(RichText::new("Not found").color(theme::RED));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close |= widgets::icon_button(ui, icons::X, "Close  Esc").clicked();
                });
            });
        });
        if close {
            f.open = false;
            f.job = None;
            self.focus_editor = true;
        }
    }

    fn editor(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.spacing_mut().item_spacing.y = 0.0;
        self.tabs(ui, acts);
        self.breadcrumbs(ui, acts);
        self.find_bar(ui, acts);
        let id = editor_id();
        if std::mem::take(&mut self.focus_editor) && self.dialog.is_none() && self.palette.is_none()
        {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let zoom = ui.input(|i| i.zoom_delta());
        if zoom != 1.0 && ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
            self.settings.font_size = (self.settings.font_size * zoom).clamp(7.0, 40.0);
        }
        let can =
            [Cmd::GoToDefinition, Cmd::FormatDocument, Cmd::ToggleComment].map(|c| self.can(c));
        let picks = self.picks_fixes();
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let found = d.path.iter().flat_map(|p| self.checks.of(p));
        let marks: Vec<Mark> = found
            .map(|f| Mark {
                at: f.at.clone(),
                lines: f.line..=d.buffer.line_of(f.at.end).max(f.line),
                severity: f.severity,
            })
            .collect();
        let breaks = d.path.as_ref().and_then(|p| self.running.breakpoints.get(p));
        let session = self.running.debug.as_ref().map(|r| &r.session).filter(|s| !s.ended());
        let breaks = breaks.into_iter().flatten().map(|b| {
            let placed = d.path.as_ref().and_then(|p| session?.is_placed(p, b.line));
            (b.clone(), placed != Some(false))
        });
        let breaks: Vec<_> = breaks.collect();
        let here = session.and_then(|s| Some((s.here()?, s.frame == 0)));
        let here = here.filter(|(f, _)| f.path == d.path).map(|(f, first)| (f.line, first));
        let look = Look {
            breaks: &breaks,
            here,
            font_size: self.settings.font_size,
            marks: &marks,
            needle: self.find.open.then_some((self.find.needle.as_str(), !self.find.exact_case)),
            popup: picks || self.completing.as_ref().is_some_and(|c| !c.shown.is_empty()),
        };
        let path = d.path.clone();
        let selected = d.has_selection();
        let line = d.buffer.line_of(d.cursor) as u32;
        let out = editor::show(ui, id, d, &look, |ui| {
            let entry = |ui: &mut Ui, c: Cmd, on: bool| {
                let i = commands::info(c);
                item(
                    ui,
                    MenuItem::new(i.icon, i.label).key(commands::key_text(ui.ctx(), i)).enabled(on),
                )
            };
            let send = |ui: &Ui, c| ui.ctx().send_viewport_cmd(c);
            if entry(ui, Cmd::GoToDefinition, can[0]) {
                acts.push(Act::Cmd(Cmd::GoToDefinition));
            }
            if entry(ui, Cmd::FindUses, can[0]) {
                acts.push(Act::Cmd(Cmd::FindUses));
            }
            if entry(ui, Cmd::Rename, can[0]) {
                acts.push(Act::Cmd(Cmd::Rename));
            }
            menu_line(ui);
            if item(ui, MenuItem::plain("Cut").key("Ctrl+X".into()).enabled(selected)) {
                send(ui, ViewportCommand::RequestCut);
            }
            if item(ui, MenuItem::plain("Copy").key("Ctrl+C".into()).enabled(selected)) {
                send(ui, ViewportCommand::RequestCopy);
            }
            if item(ui, MenuItem::plain("Paste").key("Ctrl+V".into())) {
                send(ui, ViewportCommand::RequestPaste);
            }
            menu_line(ui);
            if entry(ui, Cmd::QuickFix, path.is_some()) {
                acts.push(Act::Cmd(Cmd::QuickFix));
            }
            if entry(ui, Cmd::FormatDocument, can[1]) {
                acts.push(Act::Cmd(Cmd::FormatDocument));
            }
            if entry(ui, Cmd::ToggleComment, can[2]) {
                acts.push(Act::Cmd(Cmd::ToggleComment));
            }
            if entry(ui, Cmd::WhyColour, can[2]) {
                acts.push(Act::Cmd(Cmd::WhyColour));
            }
            if let Some(p) = &path {
                menu_line(ui);
                let b = breaks.iter().map(|b| &b.0).find(|b| b.line == line);
                debug::breakpoint_items(ui, p, line, b, acts);
                menu_line(ui);
                if item(ui, MenuItem::new(icons::KANBAN, "Show in projects")) {
                    acts.push(Act::ShowInProjects(p.clone()));
                }
                if item(ui, MenuItem::new(icons::FOLDER, "Show in files")) {
                    acts.push(Act::ShowInFiles(p.clone()));
                }
            }
        });

        if let (Some(line), Some(p)) = (out.gutter, &path) {
            acts.push(Act::Breakpoint(p.clone(), line as u32));
        }
        if let Some(at) = out.jump {
            self.definition_at(at);
        }
        self.renaming_box(ui, &out);
        self.fixes(ui, &out);
        self.completions(ui, &out);
        self.hovering(ui, &out);
        if out.response.has_focus()
            && self.find.open
            && self.completing.is_none()
            && ui.input(|i| i.key_pressed(Key::Escape))
        {
            self.find.open = false;
        }
    }

    /// Where a new name goes, right under the old one.
    fn renaming_box(&mut self, ui: &Ui, out: &editor::Out) {
        let d = self.docs.get(self.active);
        let now = d.map(|d| (self.active, d.cursor, d.buffer.clock()));
        let Some(r) = self.renaming.as_mut() else { return };
        if now != Some(r.at) || out.scrolled || self.dialog.is_some() || self.palette.is_some() {
            self.renaming = None;
            return;
        }
        let screen = ui.ctx().content_rect();
        let width = 300.0;
        let at = out.cursor + vec2(-12.0, 3.0);
        let at = pos2(at.x.min(screen.right() - width - 24.0), at.y.min(screen.bottom() - 90.0));
        let frame = Frame::new()
            .fill(theme::RAISED)
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
            .corner_radius(8)
            .inner_margin(8);
        let area = Area::new(Id::unique("rename")).order(Order::Foreground).fixed_pos(at);
        let left = area.show(ui.ctx(), |ui| {
            frame
                .show(ui, |ui| {
                    ui.set_width(width);
                    let edit = TextEdit::singleline(&mut r.new)
                        .font(theme::mono(13.0))
                        .margin(Margin::symmetric(8, 6))
                        .desired_width(f32::INFINITY);
                    let mut shown = edit.show(ui);
                    if !r.shown {
                        r.shown = true;
                        shown.response.request_focus();
                        let all = egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(r.old.chars().count()),
                        );
                        shown.state.cursor.set_char_range(Some(all));
                        shown.state.store(ui.ctx(), shown.response.id);
                    }
                    let doubt = !r.doubt.is_empty();
                    let (text, color) = match doubt {
                        true => (r.doubt.as_str(), theme::AMBER),
                        false => ("Enter renames it everywhere", theme::FAINT),
                    };
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(RichText::new(text).size(11.5).color(color)).wrap());
                    shown.response.lost_focus()
                })
                .inner
        });
        if left.inner {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                self.accept_rename();
            } else {
                self.focus_editor |= ui.input(|i| i.key_pressed(Key::Escape));
                self.renaming = None;
            }
        }
    }

    /// The list that Alt+Enter opens.
    fn fixes(&mut self, ui: &Ui, out: &editor::Out) {
        let holds = self.holds_fixes();
        let Some(f) = &mut self.fixing else { return };
        let d = self.docs.get(self.active);
        let same = d.is_some_and(|d| f.at == (self.active, d.cursor, d.buffer.clock()));
        let n = f.offers.len();
        match out.popup_key {
            _ if !same || out.scrolled || out.response.lost_focus() => self.fixing = None,
            Some(k) if holds && k != PopupKey::Close => {}
            Some(PopupKey::Accept) => {
                let n = f.selected;
                self.accept_fix(n);
            }
            Some(PopupKey::Close) => self.fixing = None,
            Some(PopupKey::Down) => f.selected = (f.selected + 1) % n,
            Some(PopupKey::Up) => f.selected = (f.selected + n - 1) % n,
            None => {}
        }
        let Some(f) = self.fixing.as_ref().filter(|_| !holds) else { return };
        let rows: Vec<(&str, &str)> =
            f.offers.iter().map(|o| (o.text.as_str(), o.note.as_str())).collect();
        let at = out.cursor + vec2(-12.0, 3.0);
        let size = self.settings.font_size;
        if let Some(n) = popup_list(ui, "fixes", at, size, &rows, f.selected, 560.0) {
            self.accept_fix(n);
            self.focus_editor = true;
        }
    }

    fn completions(&mut self, ui: &Ui, out: &editor::Out) {
        match out.popup_key.filter(|_| self.fixing.is_none()) {
            Some(PopupKey::Accept) => self.accept_completion(),
            Some(PopupKey::Close) => self.completing = None,
            Some(k) => {
                if let Some(c) = &mut self.completing {
                    let n = c.shown.len();
                    c.selected = (c.selected + if k == PopupKey::Down { 1 } else { n - 1 }) % n;
                }
            }
            None => {}
        }
        let Some(d) = self.docs.get(self.active) else { return };
        let word = d.typed_word();
        match out.typed {
            Some(c) if c.is_alphanumeric() || c == '_' => {
                // Digits start numbers, not names.
                if self.completing.is_some() {
                    self.filter_completions();
                } else if !c.is_ascii_digit() && word.end - word.start < 40 {
                    self.ask_completions();
                }
            }
            Some('.' | ':' | '>' | '/' | '"' | '<') => {
                self.completing = None;
                let before = d.buffer.text(d.cursor.saturating_sub(2)..d.cursor);
                if before.ends_with('.') || before == "::" || before == "->" {
                    self.ask_completions();
                }
            }
            Some(_) => self.completing = None,
            None => {}
        }
        // Moving away or deleting the word closes the list.
        let now = Some((d_start(self), self.active));
        if self.completing.is_some() {
            if self.completing_at.is_none() {
                self.completing_at = now;
            } else if self.completing_at != now {
                self.completing = None;
            } else if ui.input(|i| i.key_pressed(Key::Backspace)) {
                self.filter_completions();
            }
        }
        if self.completing.is_none() {
            self.completing_at = None;
        }
        if out.response.lost_focus() {
            self.completing = None;
        }
        let Some(c) = self.completing.as_mut().filter(|c| !c.shown.is_empty()) else { return };

        let word_w = (word.end - word.start) as f32 * self.settings.font_size * 0.6;
        let at = out.cursor + vec2(-word_w - 28.0, 3.0);
        let rows: Vec<(&str, &str)> = c
            .shown
            .iter()
            .map(|i| (c.items[*i].label.as_str(), c.items[*i].detail.as_str()))
            .collect();
        let size = self.settings.font_size;
        let picked = popup_list(ui, "completions", at, size, &rows, c.selected, 420.0);
        if let Some(n) = picked {
            c.selected = n;
            self.accept_completion();
            self.focus_editor = true;
        }
    }

    fn hovering(&mut self, ui: &Ui, out: &editor::Out) {
        let now = ui.input(|i| i.time);
        let still = ui.input(|i| i.pointer.delta() == egui::Vec2::ZERO && !i.pointer.any_down());
        let Some((at, pos)) = out
            .hover
            .filter(|_| self.completing.is_none() && self.fixing.is_none())
            .filter(|_| self.renaming.is_none() && self.palette.is_none())
            .filter(|_| self.dialog.is_none() && !out.scrolled)
        else {
            self.hover = Hover::default();
            return;
        };
        let Some(d) = self.docs.get(self.active) else { return };
        let word = d.word_at(at);
        let of = d.buffer.revision;
        let same = self.hover.of == of && self.hover.at.is_some_and(|(w, _, _)| w == word.start);
        if !same {
            self.hover = Hover { of, at: Some((word.start, pos, now)), id: None, text: None };
        }
        let Some((_, pos, since)) = self.hover.at else { return };
        let wait = 0.45 - (now - since);
        if wait > 0.0 {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
            return;
        }
        let here: Vec<skedit_core::findings::Finding> = d
            .path
            .iter()
            .flat_map(|p| self.checks.of(p))
            .filter(|f| (f.at.start..=f.at.end).contains(&at))
            .cloned()
            .collect();
        if self.hover.id.is_none() && still && d.sent == Some(d.buffer.revision) {
            // Asking once is enough, even when there is nothing to ask.
            self.hover.id = self.servers.ask(d, at, |c, p, pos| c.hover(p, pos)).or(Some(-1));
        }
        let value = self.running.debug.as_mut().filter(|r| r.session.stopped()).and_then(|r| {
            let e = debug::expression(d, at)?;
            let v = r.value(&e, "hover")?.ok()?;
            Some((e, if v.value.is_empty() { v.kind } else { v.value }))
        });
        let text = self.hover.text.as_deref().unwrap_or("").trim();
        if here.is_empty() && text.is_empty() && value.is_none() {
            return;
        }
        tip(ui.ctx(), pos, |ui| {
            if let Some((e, v)) = &value {
                let v: String = v.chars().take(600).collect();
                let v = RichText::new(format!("{e} = {v}")).font(theme::mono(12.5));
                ui.add(egui::Label::new(v.color(theme::AMBER)).wrap());
                if !here.is_empty() || !text.is_empty() {
                    menu_line(ui);
                }
            }
            for (i, f) in here.iter().enumerate() {
                if i > 0 {
                    menu_line(ui);
                }
                let (first, rest) = f.message.split_once('\n').unwrap_or((&f.message, ""));
                let color = checks::color(f.severity);
                ui.add(egui::Label::new(RichText::new(first).color(color)).wrap());
                if !rest.is_empty() {
                    let rest: String = rest.lines().take(12).map(|l| format!("{l}\n")).collect();
                    let rest = RichText::new(rest.trim_end()).color(theme::TEXT2);
                    ui.add(egui::Label::new(rest.size(12.5)).wrap());
                }
                let who = match (f.code.is_empty(), f.source.is_empty()) {
                    (true, _) => f.source.clone(),
                    (_, true) => f.code.clone(),
                    _ => format!("{}  {}", f.source, f.rule()),
                };
                if !who.is_empty() {
                    ui.label(RichText::new(who).font(theme::mono(11.0)).color(theme::FAINT));
                }
                if let Some(x) = f.fixes.first() {
                    let key = commands::key_text(ui.ctx(), commands::info(Cmd::QuickFix));
                    let more = match f.fixes.len() {
                        1 => String::new(),
                        n => format!("  and {} more", n - 1),
                    };
                    let text = format!("{key}  {}{more}", x.title);
                    ui.add(egui::Label::new(RichText::new(text).color(theme::OLIVE)).wrap());
                }
            }
            if !here.is_empty() && !text.is_empty() {
                menu_line(ui);
            }
            if !text.is_empty() {
                let short: String =
                    unmark(text).lines().take(24).map(|l| format!("{l}\n")).collect();
                ui.add(
                    egui::Label::new(
                        RichText::new(short.trim_end()).font(theme::mono(12.0)).color(theme::TEXT2),
                    )
                    .wrap(),
                );
            }
        });
    }

    fn welcome(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let area = ui.available_rect_before_wrap();
        let width = 460.0_f32.min(area.width() - 40.0);
        let height = if self.folder.is_some() { 260.0 } else { 440.0 };
        let top = area.top() + ((area.height() - height) / 2.0).max(20.0);
        let rect = Rect::from_min_size(
            pos2(area.center().x - width / 2.0, top),
            vec2(width, area.bottom() - top),
        );
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        let ui = &mut ui;
        let line = |ui: &mut Ui, c: Cmd, acts: &mut Vec<Act>| {
            let i = commands::info(c);
            if ui
                .add(
                    MenuItem::new(i.icon, i.label.trim_end_matches('…'))
                        .key(commands::key_text(ui.ctx(), i)),
                )
                .clicked()
            {
                acts.push(Act::Cmd(c));
            }
        };
        if self.folder.is_some() {
            for c in [Cmd::QuickOpen, Cmd::Palette, Cmd::NewFile, Cmd::NewProject, Cmd::BuildAll] {
                if self.can(c) {
                    line(ui, c, acts);
                }
            }
            return;
        }
        ui.label(RichText::new("skedit").font(theme::bold(28.0)).color(theme::TEXT));
        ui.label(
            RichText::new("An editor for buck2, Bazel and Cargo workspaces").color(theme::TEXT3),
        );
        ui.add_space(18.0);
        for c in [Cmd::OpenFolder, Cmd::NewWorkspace, Cmd::NewFile] {
            line(ui, c, acts);
        }
        let recent: Vec<_> = self
            .recent
            .get_or_insert_with(recent::list)
            .iter()
            .filter(|r| r.path.is_dir())
            .take(7)
            .cloned()
            .collect();
        if recent.is_empty() {
            return;
        }
        ui.add_space(20.0);
        widgets::section(ui, "Recent");
        ui.add_space(2.0);
        for r in recent {
            let path = dirs::shorten(&r.path);
            if ui.add(MenuItem::new(icons::BOXES, &r.name).key(path)).clicked() {
                acts.push(Act::OpenFolder(r.path));
            }
        }
    }

    fn toast(&mut self, ctx: &Context) {
        let Some(m) = self.message.as_ref().filter(|m| m.error) else { return };
        let left = Duration::from_secs(20).saturating_sub(m.since.elapsed());
        if left.is_zero() {
            self.message = None;
            return;
        }
        ctx.request_repaint_after(left);
        let mut close = false;
        Area::new(Id::unique("toast"))
            .order(Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(theme::RAISED)
                    .stroke(Stroke::new(1.0, theme::RED))
                    .corner_radius(8)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            let (icon, _) =
                                ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint_in(ui.painter(), icons::ALERT, icon, 16.0, theme::RED);
                            ui.vertical(|ui| {
                                ui.set_max_width(400.0);
                                let short: String =
                                    m.text.lines().take(12).collect::<Vec<_>>().join("\n");
                                ui.add(
                                    egui::Label::new(RichText::new(short).color(theme::TEXT))
                                        .wrap()
                                        .selectable(true),
                                );
                            });
                            close = widgets::icon_button(ui, icons::X, "Close").clicked();
                        });
                    });
            });
        if close {
            self.message = None;
        }
    }
}

/// Markdown without the marks. Servers send little more than code and prose.
fn unmark(text: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        let line =
            if code { line.to_string() } else { line.replace(['`', '\\'], "").replace("**", "") };
        let blank = matches!(line.trim(), "" | "---" | "___");
        // One empty line between things is plenty.
        if blank && (out.is_empty() || out.ends_with("\n\n")) {
            continue;
        }
        out.push_str(if blank { "" } else { &line });
        out.push('\n');
    }
    out
}

/// Where the word being completed starts.
fn d_start(app: &App) -> u64 {
    app.docs.get(app.active).map_or(0, |d| d.typed_word().start)
}

pub fn editor_id() -> Id {
    Id::unique("editor")
}

/// A list under the cursor, that the arrow keys move through. Returns what was
/// clicked.
fn popup_list(
    ui: &Ui,
    name: &str,
    mut at: Pos2,
    font_size: f32,
    items: &[(&str, &str)],
    selected: usize,
    width: f32,
) -> Option<usize> {
    let row_h = 24.0;
    let rows = items.len().min(10);
    let screen = ui.ctx().content_rect();
    let height = rows as f32 * row_h + 8.0;
    if at.y + height > screen.bottom() {
        at.y -= height + 6.0 + font_size * 1.8;
    }
    at.x = at.x.clamp(screen.left(), (screen.right() - width).max(screen.left()));
    let mut picked = None;
    let frame = Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
        .corner_radius(8)
        .inner_margin(4);
    let area = Area::new(Id::unique(name)).order(Order::Foreground).fixed_pos(at);
    area.show(ui.ctx(), |ui| {
        frame.show(ui, |ui| {
            ui.set_width(width - 8.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            // Keep the chosen one on screen without a scroll bar to manage.
            let first = (selected + 1).saturating_sub(rows);
            for (n, (label, detail)) in items.iter().enumerate().skip(first).take(rows) {
                let (rect, r) = ui.allocate_exact_size(vec2(width - 8.0, row_h), Sense::click());
                if n == selected {
                    ui.painter().rect_filled(rect, 5, theme::CORAL_DIM);
                } else if r.hovered() {
                    ui.painter().rect_filled(rect, 5, theme::HOVER);
                }
                let mid = rect.center().y;
                let label =
                    widgets::fit(ui, label, theme::mono(12.5), theme::TEXT, rect.width() * 0.7);
                let w = label.size().x;
                let x = pos2(rect.left() + 8.0, mid - label.size().y / 2.0);
                ui.painter().galley(x, label, theme::TEXT);
                let room = rect.width() - w - 28.0;
                let detail = widgets::fit(ui, detail, theme::mono(11.0), theme::FAINT, room);
                let size = detail.size();
                let x = pos2(rect.right() - 8.0 - size.x, mid - size.y / 2.0);
                ui.painter().galley(x, detail, theme::FAINT);
                if r.clicked() {
                    picked = Some(n);
                }
            }
        });
    });
    picked
}

fn tip(ctx: &Context, at: Pos2, add: impl FnOnce(&mut Ui)) {
    let screen = ctx.content_rect();
    let at = pos2(at.x.min(screen.right() - 540.0).max(screen.left()), at.y + 2.0);
    Area::new(Id::unique("hover"))
        .order(Order::Tooltip)
        .fixed_pos(at)
        .interactable(false)
        .constrain(true)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::RAISED)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_max_width(520.0);
                    add(ui);
                });
        });
}

/// We draw our own title bar, so resizing is up to us as well.
fn resize_edges(ui: &Ui) {
    let ctx = ui.ctx();
    let (maximized, full) = ctx.input(|i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
    });
    if maximized || full {
        return;
    }
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let r = ctx.viewport_rect();
    let near = 5.0;
    let (w, e) = (p.x < r.left() + near, p.x > r.right() - near);
    let (n, s) = (p.y < r.top() + near, p.y > r.bottom() - near);
    let (dir, cursor) = match (n, s, w, e) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
        (true, _, _, true) => (ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
        (_, true, true, _) => (ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
        (true, ..) => (ResizeDirection::North, CursorIcon::ResizeVertical),
        (_, true, ..) => (ResizeDirection::South, CursorIcon::ResizeVertical),
        (_, _, true, _) => (ResizeDirection::West, CursorIcon::ResizeHorizontal),
        (_, _, _, true) => (ResizeDirection::East, CursorIcon::ResizeHorizontal),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

#[cfg(test)]
mod tests {
    use super::unmark;

    #[test]
    fn hover_text_reads_like_text() {
        let md =
            "```rust\ncore\n```\n\n```rust\npub fn f() -> i32\n```\n\n---\n\nUse `f` **well**.";
        assert_eq!(unmark(md), "core\n\npub fn f() -> i32\n\nUse f well.\n");
    }
}
