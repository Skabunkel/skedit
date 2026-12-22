#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod commands;
mod dialogs;
mod doc;
mod editor;
mod files;
mod graph;
mod icons;
mod lang;
mod output;
mod palette;
mod projects;
mod shell;
mod theme;
mod tree;
mod widgets;

use app::App;
use eframe::egui::{Ui, ViewportBuilder, ViewportCommand};
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
skedit, an editor for buck2 and Bazel workspaces

Usage: skedit [folder or file]

Without one, it starts with your recent workspaces.
For the command line version, see `ske --help`.
";

struct Window {
    app: App,
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // The window manager wants to close us. Ask about unsaved files first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.app.quitting {
            let dirty = self.app.docs.iter().any(|d| d.buffer.is_dirty());
            if dirty {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.app.command(commands::Cmd::Quit);
            }
        }
        self.app.draw(ui);
    }
}

fn main() -> ExitCode {
    let mut open = None;
    for a in std::env::args_os().skip(1) {
        match a.to_str() {
            Some("-h" | "--help") => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("skedit {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some(s) if s.starts_with('-') => {
                eprintln!("skedit: unknown option {s}\n\n{HELP}");
                return ExitCode::from(2);
            }
            _ => open = Some(PathBuf::from(a)),
        }
    }
    if let Some(p) = open.as_ref().filter(|p| !p.exists()) {
        eprintln!("skedit: {} does not exist", p.display());
        return ExitCode::from(2);
    }
    let viewport = ViewportBuilder::default()
        .with_title("skedit")
        .with_app_id("skedit")
        .with_decorations(false)
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([640.0, 400.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let run = eframe::run_native(
        "skedit",
        options,
        Box::new(move |cc| Ok(Box::new(Window { app: App::new(&cc.egui_ctx, open) }))),
    );
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("skedit: {e}");
            ExitCode::FAILURE
        }
    }
}
