//! Line icons, drawn from the same path data the mockups use (Lucide, ISC licence).

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{LazyLock, Mutex};

/// An SVG path on a 24 by 24 grid.
pub type Icon = &'static str;

macro_rules! icons { ($($name:ident = $path:literal;)*) => { $(pub const $name: Icon = $path;)* }; }

icons! {
    CHEVRON_DOWN = "m6 9 6 6 6-6";
    CHEVRON_RIGHT = "m9 18 6-6-6-6";
    HAMMER = "m15 12-9.373 9.373a1 1 0 0 1-3.001-3L12 9M18 15l4-4M21.5 11.5l-1.914-1.914A2 2 0 0 1 19 8.172v-.344a2 2 0 0 0-.586-1.414l-1.657-1.657A6 6 0 0 0 12.516 3H9l1.243 1.243A6 6 0 0 1 12 8.485V10l2 2h1.172a2 2 0 0 1 1.414.586L18.5 14.5";
    MINUS = "M5 12h14";
    PLUS = "M5 12h14M12 5v14";
    SQUARE = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z";
    X = "M18 6 6 18m0-12 12 12";
    CHECK = "M20 6 9 17l-5-5";
    FILE = "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2zM14 2v5a1 1 0 0 0 1 1h5";
    FILE_PLUS = "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2zM14 2v5a1 1 0 0 0 1 1h5M9 15h6M12 18v-6";
    FILE_CODE = "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2zM14 2v5a1 1 0 0 0 1 1h5M10 12.5 8 15l2 2.5M14 12.5l2 2.5-2 2.5";
    FILE_TEXT = "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2zM14 2v5a1 1 0 0 0 1 1h5M10 9H8M16 13H8M16 17H8";
    PANEL_LEFT = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM9 3v18";
    KANBAN = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM8 7v7M12 7v4M16 7v9";
    NETWORK = "M17 16h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1zM3 16h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1zM10 2h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1zM5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3M12 12V8";
    BUG = "M12 20v-9M14 7a4 4 0 0 1 4 4v3a6 6 0 0 1-12 0v-3a4 4 0 0 1 4-4zM14.12 3.88 16 2M21 21a4 4 0 0 0-3.81-4M21 5a4 4 0 0 1-3.55 3.97M22 13h-4M3 21a4 4 0 0 1 3.81-4M3 5a4 4 0 0 0 3.55 3.97M6 13H2M8 2l1.88 1.88M9 7.13V6a3 3 0 1 1 6 0v1.13";
    ACTIVITY = "M22 12h-4l-3 9L9 3l-3 9H2";
    MEMORY = "M6 19v3M10 19v3M14 19v3M18 19v3M8 11V9M16 11V9M12 11V9M2 15h20M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z";
    PAUSE = "M15 4h3v16h-3zM6 4h3v16H6z";
    STEP_OVER = "M3 14a9 9 0 0 1 16-4M19 4v6h-6M12 21a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3z";
    STEP_INTO = "M12 3v11M7 9l5 5 5-5M12 21.500a1.500 1.500 0 1 0 0-3 1.500 1.500 0 0 0 0 3z";
    STEP_OUT = "M12 14V3M7 8l5-5 5 5M12 21.500a1.500 1.500 0 1 0 0-3 1.500 1.500 0 0 0 0 3z";
    COPY = "M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H10a2 2 0 0 1-2-2V10a2 2 0 0 1 2-2zM4 16a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2";
    TERMINAL = "M12 19h8M4 17l6-6-6-6";
    SETTINGS = "M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0";
    FOLDER = "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z";
    FOLDER_OPEN = "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2";
    FOLDER_PLUS = "M12 10v6M9 13h6M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z";
    REFRESH = "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8M21 3v5h-5M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16M8 16H3v5";
    COLLAPSE = "M10 5h11M10 12h11M10 19h11M3 10l3-3-3-3M3 20l3-3-3-3";
    EYE = "M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0";
    BOXES = "M2.97 12.92A2 2 0 0 0 2 14.63v3.24a2 2 0 0 0 .97 1.71l3 1.8a2 2 0 0 0 2.06 0L12 19v-5.5l-5-3-4.03 2.42ZM7 16.5l-4.74-2.85M7 16.5l5-3M7 16.5v5.17M12 13.5V19l3.97 2.38a2 2 0 0 0 2.06 0l3-1.8a2 2 0 0 0 .97-1.71v-3.24a2 2 0 0 0-.97-1.71L17 10.5l-5 3ZM17 16.5l-5-3M17 16.5l4.74-2.85M17 16.5v5.17M7.97 4.42A2 2 0 0 0 7 6.13v4.37l5 3 5-3V6.13a2 2 0 0 0-.97-1.71l-3-1.8a2 2 0 0 0-2.06 0l-3 1.8ZM12 8 7.26 5.15M12 8l4.74-2.85M12 13.5V8";
    BOX = "M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16ZM3.3 7l8.7 5 8.7-5M12 22V12";
    PACKAGE = "M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73zM12 22V12M3.29 7 12 12 20.71 7M7.5 4.27l9 5.15";
    FLASK = "M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2M6.453 15h11.094M8.5 2h7";
    PLAY = "M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z";
    LINK = "M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71";
    EXTERNAL = "M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6";
    SEARCH = "m21 21-4.34-4.34M3 11a8 8 0 1 0 16 0a8 8 0 1 0-16 0";
    ALERT = "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3M12 9v4M12 17h.01";
    CLOCK = "M12 6v6l4 2M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0";
    COMMAND = "M15 6v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3";
    STOP = "M7 5h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z";
    ARROW_UP = "M12 19V5M5 12l7-7 7 7";
}

type Lines = Vec<Vec<Pos2>>;

pub fn paint(p: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    static PARSED: LazyLock<Mutex<HashMap<Icon, Lines>>> = LazyLock::new(Mutex::default);
    let Ok(mut parsed) = PARSED.lock() else { return };
    let scale = size / 24.0;
    let origin = center - vec2(size, size) / 2.0;
    // Lucide draws with a two unit pen.
    let stroke = Stroke::new((2.0 * scale).max(1.1), color);
    for line in parsed.entry(icon).or_insert_with(|| parse(icon)) {
        let points = line.iter().map(|q| origin + q.to_vec2() * scale).collect();
        p.add(Shape::line(points, stroke));
    }
}

pub fn paint_in(p: &Painter, icon: Icon, rect: Rect, size: f32, color: Color32) {
    paint(p, icon, rect.center(), size, color);
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn skip(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b',')) {
            self.i += 1;
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip();
        matches!(self.b.get(self.i), Some(b'0'..=b'9' | b'-' | b'.'))
    }

    fn num(&mut self) -> f32 {
        self.skip();
        let start = self.i;
        let mut dot = false;
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b'0'..=b'9' => {}
                b'-' if self.i == start => {}
                b'.' if !dot => dot = true,
                _ => break,
            }
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok().and_then(|s| s.parse().ok()).unwrap_or(0.0)
    }

    /// Arc flags may be written without anything between them.
    fn flag(&mut self) -> bool {
        self.skip();
        self.i += 1;
        self.b.get(self.i - 1) == Some(&b'1')
    }
}

fn parse(path: &str) -> Lines {
    let mut r = Reader { b: path.as_bytes(), i: 0 };
    let mut out: Lines = Vec::new();
    let mut at = pos2(0.0, 0.0);
    let mut cmd = b'M';
    loop {
        r.skip();
        let Some(&c) = r.b.get(r.i) else { return out };
        if c.is_ascii_alphabetic() {
            cmd = c;
            r.i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { at.to_vec2() } else { vec2(0.0, 0.0) };
        let to = match cmd.to_ascii_uppercase() {
            b'M' => {
                at = pos2(r.num(), r.num()) + base;
                out.push(vec![at]);
                // Further pairs after a move are lines.
                cmd = if rel { b'l' } else { b'L' };
                continue;
            }
            b'Z' => {
                if let Some(l) = out.last_mut() {
                    at = l[0];
                    l.push(at);
                }
                if !r.at_number() {
                    continue;
                }
                return out;
            }
            b'H' => pos2(r.num() + base.x, at.y),
            b'V' => pos2(at.x, r.num() + base.y),
            b'A' => {
                let (rx, _ry, _turn) = (r.num(), r.num(), r.num());
                let (large, sweep) = (r.flag(), r.flag());
                let to = pos2(r.num(), r.num()) + base;
                if let Some(l) = out.last_mut() {
                    arc(l, at, to, rx, large, sweep);
                }
                at = to;
                continue;
            }
            _ => pos2(r.num(), r.num()) + base,
        };
        at = to;
        if let Some(l) = out.last_mut() {
            l.push(to);
        }
    }
}

/// Appends a circular arc. None of the icons use ellipses.
fn arc(out: &mut Vec<Pos2>, from: Pos2, to: Pos2, r: f32, large: bool, sweep: bool) {
    let half = (to - from) / 2.0;
    let d = half.length();
    let r = r.max(d);
    let h = (r * r - d * d).max(0.0).sqrt();
    let side = if large == sweep { -1.0 } else { 1.0 };
    let normal = if d > 0.0 { vec2(-half.y, half.x) / d } else { vec2(0.0, 0.0) };
    let center = from + half + normal * h * side;
    let a = (from - center).angle();
    let mut turn = (to - center).angle() - a;
    if sweep && turn < 0.0 {
        turn += TAU;
    } else if !sweep && turn > 0.0 {
        turn -= TAU;
    }
    let steps = (turn.abs() / 0.3).ceil().max(1.0) as usize;
    for i in 1..=steps {
        let t = a + turn * i as f32 / steps as f32;
        out.push(if i == steps { to } else { center + vec2(t.cos(), t.sin()) * r });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_curve_the_right_way() {
        // A circle drawn as two halves stays within its box.
        let all: Vec<Pos2> = parse("M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0").concat();
        for p in &all {
            assert!((p.distance(pos2(12.0, 12.0)) - 3.0).abs() < 0.01, "{p:?}");
        }
        // The rounded corner of a box, clockwise from the top edge.
        let corner: Vec<Pos2> = parse("M19 3a2 2 0 0 1 2 2").concat();
        let middle = corner[corner.len() / 2];
        assert!(middle.x > 20.2 && middle.y < 3.8, "{middle:?}");
    }

    #[test]
    fn every_icon_stays_on_the_grid() {
        for icon in [
            HAMMER,
            SETTINGS,
            BOXES,
            PACKAGE,
            FLASK,
            COPY,
            BUG,
            ACTIVITY,
            MEMORY,
            PAUSE,
            STEP_OVER,
            STEP_INTO,
            STEP_OUT,
            FOLDER_OPEN,
            REFRESH,
            COMMAND,
            NETWORK,
            LINK,
            EYE,
            ALERT,
            FILE_CODE,
            PLAY,
            CLOCK,
            SEARCH,
            EXTERNAL,
        ] {
            for p in parse(icon).concat() {
                assert!(
                    (-0.5..=24.5).contains(&p.x) && (-0.5..=24.5).contains(&p.y),
                    "{icon}: {p:?}"
                );
            }
        }
    }
}
