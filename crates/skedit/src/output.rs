//! What the build tool prints.

use crate::app::{Act, App};
use crate::commands::Cmd;
use crate::icons;
use crate::theme;
use crate::widgets::{self, MenuItem, item};
use eframe::egui::{
    Align, Color32, CursorIcon, Layout, RichText, ScrollArea, Sense, Ui, pos2, vec2,
};

fn color(line: &str) -> Color32 {
    let l = line.trim_start().to_lowercase();
    if l.contains("error")
        || l.contains("failed")
        || l.starts_with("fail")
        || l.contains("panicked")
    {
        theme::RED
    } else if l.contains("warning") {
        theme::AMBER
    } else if l.starts_with("build succeeded")
        || l.starts_with("tests finished")
        || l.starts_with("pass")
    {
        theme::OLIVE
    } else {
        theme::TEXT2
    }
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let o = &mut app.output;
    widgets::bar(ui, 34.0, |ui| {
        ui.label(RichText::new("Build output").font(theme::bold(12.5)).color(theme::TEXT));
        ui.add_space(6.0);
        let running = app.job.is_some();
        if let Some((ok, took)) = o.result {
            let (text, c) = if ok { ("succeeded", theme::OLIVE) } else { ("failed", theme::RED) };
            widgets::chip(ui, &format!("{text} · {:.1}s", took.as_secs_f32()), c, true);
        } else if let Some(s) = o.started.filter(|_| running) {
            widgets::chip(
                ui,
                &format!("running · {:.0}s", s.elapsed().as_secs_f32()),
                theme::CORAL,
                true,
            );
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        ui.add_space(6.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, icons::X, "Close").clicked() {
                o.open = false;
            }
            if running && widgets::icon_button(ui, icons::STOP, "Stop").clicked() {
                acts.push(Act::Cmd(Cmd::StopBuild));
            }
            let text = RichText::new(&o.title).font(theme::mono(11.5)).color(theme::TEXT3);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(eframe::egui::Label::new(text).truncate());
            });
        });
    });
    if o.lines.is_empty() {
        let text = if o.started.is_some() { "Starting…" } else { "Nothing has been built yet" };
        ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(theme::FAINT)));
        return;
    }
    let font = theme::mono(12.0);
    let height = 18.0;
    let widest = o.lines.iter().rev().take(2000).map(|(l, _)| l.chars().count()).max().unwrap_or(0);
    let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    let mut copy = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::both().auto_shrink(false).stick_to_bottom(true).show_rows(
        ui,
        height,
        o.lines.len(),
        |ui, range| {
            let width = ui.available_width().max(widest as f32 * char_w + 24.0);
            for i in range {
                let (line, at) = &o.lines[i];
                let (rect, r) = ui.allocate_exact_size(vec2(width, height), Sense::click());
                if at.is_some() {
                    if r.hovered() {
                        ui.painter().rect_filled(rect, 0, theme::HOVER);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    icons::paint(
                        ui.painter(),
                        icons::CHEVRON_RIGHT,
                        pos2(rect.left() + 7.0, rect.center().y),
                        10.0,
                        theme::CORAL,
                    );
                }
                let text = ui.painter().layout_no_wrap(
                    line.replace('\t', "    "),
                    font.clone(),
                    color(line),
                );
                ui.painter().galley(
                    pos2(rect.left() + 16.0, rect.center().y - text.size().y / 2.0),
                    text,
                    theme::TEXT2,
                );
                if r.clicked()
                    && let Some((path, line, col)) = at
                {
                    acts.push(Act::OpenAt(
                        path.clone(),
                        u64::from(line.saturating_sub(1)),
                        u64::from(col.saturating_sub(1)),
                    ));
                }
                r.context_menu(|ui| {
                    if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy line")) {
                        copy = Some(line.clone());
                    }
                    if item(ui, MenuItem::new(icons::FILE_TEXT, "Copy everything")) {
                        copy = Some(o.lines.iter().map(|(l, _)| format!("{l}\n")).collect());
                    }
                });
            }
        },
    );
    if let Some(t) = copy {
        acts.push(Act::Copy(t));
    }
}
