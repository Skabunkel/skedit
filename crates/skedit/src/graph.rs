//! The build view: targets, what they need, and how their last build went.

use crate::app::{Act, App, Built};
use crate::commands::Cmd;
use crate::dialogs::Dialog;
use crate::icons;
use crate::projects::{kind_icon, plural, target_menu};
use crate::theme;
use crate::tree::{Mark, Row};
use crate::widgets;
use eframe::egui::epaint::CubicBezierShape;
use eframe::egui::{
    Align, Align2, Color32, CursorIcon, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use skedit_core::build::Verb;
use skedit_core::engine::Engine;
use skedit_core::graph::Graph;
use skedit_core::template::Kind;
use skedit_core::workspace::Label;

pub struct GraphView {
    graph: Graph,
    /// What the graph was made for: the selected target, or everything.
    of: Option<Label>,
    pub everything: bool,
    /// The workspace changed since.
    pub stale: bool,
    pan: Vec2,
    zoom: f32,
    /// Bring the whole graph into view at the next chance.
    fit: bool,
}

impl Default for GraphView {
    fn default() -> Self {
        GraphView {
            graph: Graph::default(),
            of: None,
            everything: true,
            stale: true,
            pan: Vec2::ZERO,
            zoom: 1.0,
            fit: true,
        }
    }
}

const NODE: Vec2 = vec2(190.0, 52.0);
const STEP: Vec2 = vec2(270.0, 76.0);

pub fn status(b: Option<&Built>) -> (&'static str, Color32) {
    match b {
        None => ("not built yet", theme::FAINT),
        Some(Built::Running) => ("building", theme::CORAL),
        Some(Built::Ok(_)) => ("up to date", theme::OLIVE),
        Some(Built::Failed) => ("failed", theme::RED),
        Some(Built::Stale) => ("changed since", theme::AMBER),
    }
}

/// The list on the left.
pub fn side(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    widgets::bar(ui, 38.0, |ui| {
        ui.label(RichText::new("Targets").font(theme::bold(13.5)).color(theme::TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, icons::FLASK, "Test everything").clicked() {
                acts.push(Act::Cmd(Cmd::TestAll));
            }
            if widgets::icon_button(ui, icons::HAMMER, "Build everything").clicked() {
                acts.push(Act::Cmd(Cmd::BuildAll));
            }
        });
    });
    let Some(ws) = &app.ws else { return };
    let mut rows = Vec::new();
    for (kind, title) in [
        (Kind::Binary, "Programs"),
        (Kind::Library, "Libraries"),
        (Kind::Test, "Tests"),
        (Kind::Other, "Other"),
    ] {
        let of_kind: Vec<_> =
            ws.shown().filter(|(p, t)| t.kind == kind && p.packages.is_none()).collect();
        if of_kind.is_empty() {
            continue;
        }
        let mut head = Row::new(title, 0, title, None).note(of_kind.len().to_string()).expandable();
        head.bold = true;
        rows.push(head);
        if !app.build_tree.is_open(title, true) {
            continue;
        }
        for (_, t) in of_kind {
            let mut row = Row::new(t.label.to_string(), 1, &t.label.name, Some(t.label.clone()))
                .icon(kind_icon(kind), theme::kind(kind))
                .note(&t.label.package);
            row.tip = t.label.to_string();
            row.mark = match app.built.get(&t.label) {
                None => Mark::None,
                Some(Built::Ok(_)) => Mark::Check,
                b => Mark::Dot(status(b).1),
            };
            rows.push(row);
        }
    }
    let mut tree = std::mem::take(&mut app.build_tree);
    tree.selected = app.selected.as_ref().map(ToString::to_string).or(tree.selected);
    let picked = tree.show(
        ui,
        "targets",
        &rows,
        |t, r| t.is_open(&r.key, true),
        |ui, r| {
            if let Some(l) = &r.node {
                target_menu(ui, app, l, acts);
            }
        },
    );
    if let Some(i) = picked {
        match &rows[i].node {
            Some(l) => acts.push(Act::Select(l.clone())),
            None => tree.toggle(&rows[i].key),
        }
    }
    // Arrow keys move through targets too.
    if let Some(l) = tree
        .selected
        .as_ref()
        .and_then(|s| rows.iter().find(|r| r.key == *s))
        .and_then(|r| r.node.clone())
        && app.selected.as_ref() != Some(&l)
    {
        acts.push(Act::Select(l));
    }
    app.build_tree = tree;
}

/// Details of the selected target, on the right.
pub fn inspector(ui: &mut Ui, app: &App, acts: &mut Vec<Act>) {
    let Some((ws, l)) = app.ws.as_ref().zip(app.selected.as_ref()) else { return };
    let Some((p, t)) = ws.target(l) else { return };
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (rect, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
            widgets::badge(ui, rect, kind_icon(t.kind), theme::kind(t.kind));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(
                    eframe::egui::Label::new(
                        RichText::new(&t.label.name).font(theme::bold(16.0)).color(theme::TEXT),
                    )
                    .truncate(),
                );
                ui.add(
                    eframe::egui::Label::new(
                        RichText::new(l.to_string()).font(theme::mono(11.5)).color(theme::TEXT3),
                    )
                    .truncate(),
                );
            });
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let built = app.built.get(l);
            let (text, color) = status(built);
            let text = match built {
                Some(Built::Ok(took)) => format!("{text} · {:.1}s", took.as_secs_f32()),
                _ => text.to_string(),
            };
            widgets::chip(ui, &text, color, true);
            widgets::chip(ui, &t.call, theme::kind(t.kind), false);
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if widgets::primary(ui, Some(icons::HAMMER), "Build", !app.busy()).clicked() {
                acts.push(Act::Build(Verb::Build, vec![l.clone()]));
            }
            let more = match t.kind {
                Kind::Binary => Some(("Run", Verb::Run)),
                Kind::Test => Some(("Test", Verb::Test)),
                _ if ws.engine == Engine::Cargo => Some(("Test", Verb::Test)),
                _ => None,
            };
            if let Some((text, verb)) = more
                && ui.add_enabled(!app.busy(), eframe::egui::Button::new(text)).clicked()
            {
                acts.push(Act::Build(verb, vec![l.clone()]));
            }
            if ui.button("Edit build file").clicked() {
                acts.push(Act::EditBuildFile(l.clone()));
            }
        });

        let link = |ui: &mut Ui, to: &Label, acts: &mut Vec<Act>| {
            let known = ws.target(to);
            let color = known.map_or(theme::FAINT, |(_, t)| theme::kind(t.kind));
            let (rect, r) =
                ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
            if r.hovered() && known.is_some() {
                ui.painter().rect_filled(rect, 4, theme::HOVER);
            }
            ui.painter().circle_filled(pos2(rect.left() + 8.0, rect.center().y), 3.0, color);
            let text = widgets::fit(
                ui,
                &to.to_string(),
                theme::mono(12.0),
                theme::TEXT2,
                rect.width() - 26.0,
            );
            ui.painter().galley(
                pos2(rect.left() + 18.0, rect.center().y - text.size().y / 2.0),
                text,
                theme::TEXT2,
            );
            if r.clicked() && known.is_some() {
                acts.push(Act::Select(to.clone()));
            }
            r
        };
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            widgets::section(ui, &format!("Needs ({})", t.deps.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, icons::PLUS, "Add dependency…").clicked() {
                    acts.push(Act::Dialog(Dialog::add_dep(l.clone())));
                }
            });
        });
        ui.spacing_mut().item_spacing.y = 1.0;
        for d in &t.deps {
            link(ui, &d.label, acts).context_menu(|ui| {
                if widgets::item(ui, widgets::MenuItem::new(icons::X, "Remove dependency")) {
                    acts.push(Act::RemoveDep(l.clone(), d.label.clone()));
                }
            });
        }
        let users = ws.dependents(l);
        ui.add_space(12.0);
        widgets::section(ui, &format!("Needed by ({})", users.len()));
        ui.add_space(4.0);
        for u in users {
            link(ui, &u.label, acts);
        }
        ui.add_space(12.0);
        widgets::section(ui, &plural(t.sources.len(), "file"));
        ui.add_space(4.0);
        for s in &t.sources {
            let color = if s.missing { theme::AMBER } else { theme::TEXT2 };
            let text = RichText::new(&s.path).font(theme::mono(12.0)).color(color);
            let r = ui.add(eframe::egui::Label::new(text).truncate().sense(Sense::click()));
            if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                acts.push(Act::Open(ws.root.join(&p.dir).join(&s.path)));
            }
        }
        if let Some(v) = t.visibility.as_ref().filter(|v| !v.is_empty()) {
            ui.add_space(12.0);
            widgets::section(ui, "Visible to");
            ui.add_space(4.0);
            for v in v {
                ui.label(RichText::new(v).font(theme::mono(12.0)));
            }
        }
        ui.add_space(20.0);
    });
}

pub fn canvas(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let Some(ws) = &app.ws else { return };
    let v = &mut app.graph;
    let of = if v.everything { None } else { app.selected.clone() };
    if v.stale || v.of != of {
        v.fit |= v.of != of || v.graph.nodes.is_empty();
        v.graph = Graph::new(ws, of.as_ref());
        v.of = of;
        v.stale = false;
    }

    let area = ui.available_rect_before_wrap();
    let r = ui.interact(area, ui.scope_id().with("graph"), Sense::click_and_drag());
    let p = ui.painter_at(area);
    p.rect_filled(area, 0, theme::WINDOW);

    let columns = v.graph.nodes.iter().map(|n| n.column).max().unwrap_or(0) as f32;
    let height = v.graph.nodes.iter().map(|n| n.row).fold(0.0, f32::max);
    let size = vec2(columns * STEP.x, height * STEP.y) + NODE;
    if v.fit && !v.graph.nodes.is_empty() {
        let room = area.size() - vec2(80.0, 130.0);
        v.zoom = (room.x / size.x).min(room.y / size.y).clamp(0.25, 1.0);
        v.pan = (area.size() - size * v.zoom) / 2.0;
        v.fit = false;
    }
    if r.dragged() {
        v.pan += r.drag_delta();
    }
    if let Some(at) = r.hover_pos() {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
        let by = (scroll.y / 400.0).exp() * pinch;
        let zoom = (v.zoom * by).clamp(0.15, 2.0);
        // Zoom around the pointer.
        let rel = at - area.min;
        v.pan = rel - (rel - v.pan) * (zoom / v.zoom);
        v.zoom = zoom;
    }
    let z = v.zoom;
    let origin = area.min + v.pan;

    // A quiet grid, so panning has something to move against.
    let gap = 28.0 * z.max(0.5);
    let shift = vec2(v.pan.x.rem_euclid(gap), v.pan.y.rem_euclid(gap));
    let mut y = area.top() + shift.y;
    while y < area.bottom() {
        let mut x = area.left() + shift.x;
        while x < area.right() {
            p.circle_filled(pos2(x, y), 0.9, theme::BORDER);
            x += gap;
        }
        y += gap;
    }

    let rect_of = |i: usize| {
        let n = &v.graph.nodes[i];
        Rect::from_min_size(origin + vec2(n.column as f32 * STEP.x, n.row * STEP.y) * z, NODE * z)
    };
    let over =
        r.hover_pos().and_then(|at| (0..v.graph.nodes.len()).find(|i| rect_of(*i).contains(at)));
    let lit = over.map(|i| v.graph.nodes[i].label.clone()).or_else(|| app.selected.clone());
    let touches = |a: usize, b: usize| {
        lit.as_ref().is_some_and(|l| v.graph.nodes[a].label == *l || v.graph.nodes[b].label == *l)
    };
    // Lines that matter go on top.
    let mut edges: Vec<(bool, usize, usize)> =
        v.graph.edges.iter().map(|&(a, b)| (touches(a, b), a, b)).collect();
    edges.sort_unstable();
    for (touches, a, b) in edges {
        let (from, to) = (rect_of(a).right_center(), rect_of(b).left_center());
        let bend = ((to.x - from.x) / 2.0).max(20.0 * z);
        let color = if touches { theme::CORAL } else { theme::BORDER_STRONG };
        let points: [Pos2; 4] = [from, from + vec2(bend, 0.0), to - vec2(bend, 0.0), to];
        let stroke = Stroke::new(if touches { 1.8 } else { 1.2 }, color);
        p.add(Shape::CubicBezier(CubicBezierShape::from_points_stroke(
            points,
            false,
            Color32::TRANSPARENT,
            stroke,
        )));
        let s = 4.0 * z.max(0.6);
        let tip = vec![to, to + vec2(-s * 1.6, -s), to + vec2(-s * 1.6, s)];
        p.add(Shape::convex_polygon(tip, color, Stroke::NONE));
    }
    for (i, n) in v.graph.nodes.iter().enumerate() {
        let rect = rect_of(i);
        if !rect.intersects(area) {
            continue;
        }
        let target = ws.target(&n.label).map(|(_, t)| t);
        let color = target.map_or(theme::FAINT, |t| theme::kind(t.kind));
        let selected = app.selected.as_ref() == Some(&n.label);
        let line = if selected {
            Stroke::new(1.8, theme::CORAL)
        } else {
            Stroke::new(1.0, if over == Some(i) { theme::BORDER_STRONG } else { theme::BORDER })
        };
        let fill = if n.external { theme::WINDOW } else { theme::RAISED };
        p.rect(rect, (8.0 * z) as u8, fill, line, StrokeKind::Inside);
        let b = Rect::from_min_size(rect.min + vec2(10.0, 11.0) * z, vec2(30.0, 30.0) * z);
        let np = ui.painter_at(area.intersect(rect));
        widgets::badge(ui, b, target.map_or(icons::PACKAGE, |t| kind_icon(t.kind)), color);
        if z > 0.35 {
            let x = b.right() + 10.0 * z;
            np.text(
                pos2(x, rect.top() + 19.0 * z),
                Align2::LEFT_CENTER,
                &n.label.name,
                theme::bold(13.0 * z),
                theme::TEXT,
            );
            let under = match (&target, n.label.package.as_str()) {
                (Some(t), "") => t.call.clone(),
                (_, "") => format!("{}//", n.label.cell),
                (_, p) if n.label.cell.is_empty() => format!("//{p}"),
                (_, p) => format!("{}//{p}", n.label.cell),
            };
            np.text(
                pos2(x, rect.top() + 36.0 * z),
                Align2::LEFT_CENTER,
                under,
                theme::mono(10.0 * z),
                theme::TEXT3,
            );
        }
        if let Some(b) = app.built.get(&n.label) {
            p.circle_filled(rect.right_top() + vec2(-10.0, 10.0) * z, 3.5 * z, status(Some(b)).1);
        }
    }
    if let Some(l) = over.map(|i| v.graph.nodes[i].label.clone()) {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if r.clicked() || r.secondary_clicked() {
            acts.push(Act::Select(l.clone()));
        }
        if r.double_clicked() {
            acts.push(Act::EditBuildFile(l));
        }
    } else if r.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }

    // Legend and view controls.
    let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - 44.0), area.max)
        .shrink2(vec2(16.0, 8.0));
    let mut b = ui.new_child(
        eframe::egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)),
    );
    for (k, name) in [(Kind::Binary, "program"), (Kind::Library, "library"), (Kind::Test, "test")] {
        let (dot, _) = b.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        b.painter().circle_filled(dot.center(), 3.5, theme::kind(k));
        b.label(RichText::new(name).size(12.0).color(theme::TEXT3));
        b.add_space(4.0);
    }
    b.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.button("Fit").clicked() {
            v.fit = true;
        }
        if ui.selectable_label(!v.everything, "Selected only").clicked() {
            v.everything = false;
        }
        if ui.selectable_label(v.everything, "Everything").clicked() {
            v.everything = true;
        }
    });
    if v.graph.nodes.is_empty() {
        p.text(
            area.center(),
            Align2::CENTER_CENTER,
            "Nothing to build here yet",
            theme::ui(14.0),
            theme::TEXT3,
        );
    }
    let chosen = app.selected.clone();
    r.context_menu(|ui| {
        if let Some(l) = &chosen {
            target_menu(ui, app, l, acts);
        }
    });
}
