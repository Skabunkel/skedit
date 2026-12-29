//! Line icons (Lucide, ISC licence) and the app icon from `assets/icon.svg`.

use eframe::egui::{Color32, IconData, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{LazyLock, Mutex};

const APP_ICON_SVG: &str = include_str!("../assets/icon.svg");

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

struct Mark {
    view_size: f32,
    shapes: Vec<MarkShape>,
}

enum MarkShape {
    Polygon { points: Vec<Pos2>, fill: Color32, seam: f32 },
    Circle { center: Pos2, radius: f32, fill: Color32 },
}

fn app_mark() -> &'static Mark {
    static MARK: LazyLock<Mark> = LazyLock::new(|| parse_mark(APP_ICON_SVG));
    &MARK
}

/// Paints the app icon from `assets/icon.svg`, centered in `rect`.
pub fn paint_mark(p: &Painter, rect: Rect, size: f32) {
    let mark = app_mark();
    let scale = size / mark.view_size;
    let origin = rect.center() - vec2(size, size) / 2.0;
    for shape in &mark.shapes {
        match shape {
            MarkShape::Polygon { points, fill, seam } => {
                let pts = points.iter().map(|q| origin + q.to_vec2() * scale).collect();
                let stroke =
                    if *seam > 0.0 { Stroke::new(*seam * scale, *fill) } else { Stroke::NONE };
                p.add(Shape::convex_polygon(pts, *fill, stroke));
            }
            MarkShape::Circle { center, radius, fill } => {
                p.circle_filled(origin + center.to_vec2() * scale, *radius * scale, *fill);
            }
        }
    }
}

/// Rasterizes `assets/icon.svg` into an RGBA window/taskbar icon.
pub fn window_icon() -> IconData {
    rasterize_mark(app_mark(), 128)
}

fn rasterize_mark(mark: &Mark, size: u32) -> IconData {
    const AA: u32 = 4;
    const SAMPLES: u32 = AA * AA;
    let step = mark.view_size / (size * AA) as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut r, mut g, mut b, mut hits) = (0u32, 0u32, 0u32, 0u32);
            for sy in 0..AA {
                let y = ((py * AA + sy) as f32 + 0.5) * step;
                for sx in 0..AA {
                    let x = ((px * AA + sx) as f32 + 0.5) * step;
                    if let Some(c) = sample_mark(mark, x, y) {
                        r += c.r() as u32;
                        g += c.g() as u32;
                        b += c.b() as u32;
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let half = hits / 2;
                rgba.push(((r + half) / hits) as u8);
                rgba.push(((g + half) / hits) as u8);
                rgba.push(((b + half) / hits) as u8);
                rgba.push(((hits * 255 + SAMPLES / 2) / SAMPLES) as u8);
            }
        }
    }
    IconData { rgba, width: size, height: size }
}

fn sample_mark(mark: &Mark, x: f32, y: f32) -> Option<Color32> {
    for shape in mark.shapes.iter().rev() {
        match shape {
            MarkShape::Circle { center, radius, fill } => {
                let (dx, dy) = (x - center.x, y - center.y);
                if dx * dx + dy * dy <= radius * radius {
                    return Some(*fill);
                }
            }
            MarkShape::Polygon { points, fill, .. } => {
                if point_in_polygon(x, y, points) {
                    return Some(*fill);
                }
            }
        }
    }
    None
}

fn point_in_polygon(x: f32, y: f32, pts: &[Pos2]) -> bool {
    let mut inside = false;
    let mut j = pts.len().saturating_sub(1);
    for (i, pi) in pts.iter().enumerate() {
        let pj = pts[j];
        if (pi.y > y) != (pj.y > y) {
            let x_cross = (pj.x - pi.x) * (y - pi.y) / (pj.y - pi.y) + pi.x;
            if x < x_cross {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn parse_mark(svg: &str) -> Mark {
    let mut view_size = 64.0;
    let mut shapes = Vec::new();
    let mut rest = svg;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if let Some(after) = rest.strip_prefix("!--") {
            let Some(end) = after.find("-->") else { break };
            rest = &after[end + 3..];
            continue;
        }
        let Some(close) = rest.find('>') else { break };
        let tag = rest[..close].trim();
        rest = &rest[close + 1..];
        let mut parts = tag.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("");
        let attrs = parts.next().unwrap_or("");
        match name {
            "svg" => {
                if let Some(vb) = svg_attr(attrs, "viewBox") {
                    let nums: Vec<f32> = vb
                        .split(|c: char| c.is_whitespace() || c == ',')
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if nums.len() == 4 {
                        view_size = nums[2].max(nums[3]).max(1.0);
                    }
                }
            }
            "polygon" => {
                let (Some(pts_str), Some(fill)) =
                    (svg_attr(attrs, "points"), svg_attr(attrs, "fill").and_then(parse_hex_color))
                else {
                    continue;
                };
                let nums: Vec<f32> = pts_str
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect();
                let points: Vec<Pos2> =
                    nums.as_chunks::<2>().0.iter().map(|&[x, y]| pos2(x, y)).collect();
                if points.len() >= 3 {
                    let seam =
                        svg_attr(attrs, "stroke-width").and_then(|s| s.parse().ok()).unwrap_or(0.0);
                    shapes.push(MarkShape::Polygon { points, fill, seam });
                }
            }
            "circle" => {
                let (Some(cx), Some(cy), Some(r), Some(fill)) = (
                    svg_attr(attrs, "cx").and_then(|s| s.parse().ok()),
                    svg_attr(attrs, "cy").and_then(|s| s.parse().ok()),
                    svg_attr(attrs, "r").and_then(|s| s.parse().ok()),
                    svg_attr(attrs, "fill").and_then(parse_hex_color),
                ) else {
                    continue;
                };
                shapes.push(MarkShape::Circle { center: pos2(cx, cy), radius: r, fill });
            }
            _ => {}
        }
    }
    Mark { view_size, shapes }
}

fn svg_attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut s = attrs;
    while !s.is_empty() {
        s = s.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let eq = s.find('=')?;
        let name = s[..eq].trim();
        s = s[eq + 1..].trim_start();
        let quote = s.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        s = &s[1..];
        let end = s.find(quote)?;
        let val = &s[..end];
        s = &s[end + 1..];
        if name == key {
            return Some(val);
        }
    }
    None
}

fn parse_hex_color(s: &str) -> Option<Color32> {
    let hex = s.trim().strip_prefix('#')?;
    if hex.len() == 6 {
        let v = u32::from_str_radix(hex, 16).ok()?;
        Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        Some(Color32::from_rgb(r, g, b))
    } else {
        None
    }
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

    #[test]
    fn app_icon_svg_parses_and_rasterizes() {
        let mark = app_mark();
        assert_eq!(mark.view_size, 64.0);
        assert!(mark.shapes.len() >= 12);
        for shape in &mark.shapes {
            match shape {
                MarkShape::Polygon { points, .. } => {
                    for p in points {
                        assert!((0.0..=64.0).contains(&p.x) && (0.0..=64.0).contains(&p.y));
                    }
                }
                MarkShape::Circle { center, radius, .. } => {
                    assert!(*radius > 0.0);
                    assert!((0.0..=64.0).contains(&center.x) && (0.0..=64.0).contains(&center.y));
                }
            }
        }
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        // Top-left corner is transparent; center of the bird is opaque.
        assert_eq!(icon.rgba[3], 0);
        let mid = ((64 * 128 + 64) * 4) as usize;
        assert_eq!(icon.rgba[mid + 3], 255);
    }
}
