#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod checks;
mod commands;
mod debug;
mod dialogs;
mod doc;
mod editor;
mod files;
mod graph;
mod icons;
mod keys;
mod lang;
mod languages;
mod launch;
mod meaning;
mod output;
mod palette;
mod panel;
mod perf;
mod projects;
mod refactor;
mod shell;
mod shells;
mod symbols;
mod terminal;
mod theme;
mod tree;
mod widgets;

use app::App;
use eframe::egui::{Ui, ViewportBuilder, ViewportCommand};
use launch::Options;
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
skedit, an editor for buck2, Bazel and Cargo workspaces

Usage: skedit [options] [folder or file]...

A file can be new, and can say where to go: main.rs:12 or main.rs:12:5.
Without anything, it starts with your recent workspaces.

  -w, --wait         Return when the files are closed, for git and others:
                     git config --global core.editor \"skedit --wait\"
  -n, --new-window   Even if a window has that folder open already
  -f, --foreground   Stay attached to this terminal, and print errors here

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
    let mut o = Options { args: vec![], wait: false, new: false, foreground: false };
    // For us alone: see `terminal::hold`.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "--hold-terminal") {
        return terminal::hold(&PathBuf::from(args.next().unwrap_or_default()));
    }
    let mut words = true;
    for a in std::env::args_os().skip(1) {
        match a.to_str().filter(|_| words) {
            Some("-h" | "--help") => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("skedit {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some("-w" | "--wait") => o.wait = true,
            Some("-n" | "--new-window") => o.new = true,
            Some("-f" | "--foreground") => o.foreground = true,
            Some("--") => words = false,
            Some(s) if s.starts_with('-') => {
                eprintln!("skedit: unknown option {s}\n\n{HELP}");
                return ExitCode::from(2);
            }
            _ => o.args.push(PathBuf::from(a)),
        }
    }
    let files = match launch::launch(&o) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let viewport = ViewportBuilder::default()
        .with_title("skedit")
        .with_app_id("skedit")
        .with_icon(icons::window_icon())
        .with_decorations(false)
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([640.0, 400.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let run = eframe::run_native(
        "skedit",
        options,
        Box::new(move |cc| Ok(Box::new(Window { app: App::new(&cc.egui_ctx, &files, o.wait) }))),
    );
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("skedit: {e}");
            ExitCode::FAILURE
        }
    }
}
