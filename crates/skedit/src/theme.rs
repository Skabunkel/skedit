//! Colours and fonts, taken from the mockups.

use eframe::egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Vec2, Visuals, vec2,
};
use skedit_core::highlight::Class;
use skedit_core::template::{Kind, Settings};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const WINDOW: Color32 = rgb(0x131211);
pub const PANEL: Color32 = rgb(0x191715);
pub const RAISED: Color32 = rgb(0x1e1c1a);
pub const HOVER: Color32 = rgb(0x242220);
pub const BORDER: Color32 = rgb(0x2b2826);
pub const BORDER_STRONG: Color32 = rgb(0x4a4540);
pub const TEXT: Color32 = rgb(0xf2ede6);
pub const TEXT2: Color32 = rgb(0xb5ada4);
pub const TEXT3: Color32 = rgb(0x8f8880);
pub const FAINT: Color32 = rgb(0x6b6560);
pub const CORAL: Color32 = rgb(0xe07a5f);
pub const CORAL_SOFT: Color32 = rgb(0xe8967f);
pub const CORAL_DIM: Color32 = rgb(0x32201b);
pub const OLIVE: Color32 = rgb(0x7d9e5a);
pub const SLATE: Color32 = rgb(0x8299ae);
pub const AMBER: Color32 = rgb(0xc9963a);
pub const RED: Color32 = rgb(0xd97070);
pub const SELECTION: Color32 = rgb(0x4a3029);
pub const MATCH: Color32 = rgb(0x4d3f22);

pub const ROW: f32 = 26.0;

pub fn kind(k: Kind) -> Color32 {
    match k {
        Kind::Binary => CORAL,
        Kind::Library => OLIVE,
        Kind::Test => SLATE,
        Kind::Other => AMBER,
    }
}

pub fn class(c: Class) -> Color32 {
    match c {
        Class::Text => TEXT,
        Class::Keyword => CORAL_SOFT,
        Class::Type => rgb(0xcbd9b8),
        Class::Constant => rgb(0xddb060),
        Class::Function | Class::Macro => rgb(0x9eb2c2),
        Class::String => rgb(0x96b375),
        Class::Number => rgb(0xddb060),
        Class::Comment => rgb(0x807970),
        Class::Punct => TEXT3,
        Class::Preproc => AMBER,
        Class::Heading | Class::Strong => CORAL_SOFT,
        Class::Property => rgb(0xd6cfc4),
        Class::Parameter => rgb(0xe0bfa6),
        Class::Escape => AMBER,
        Class::Emphasis => TEXT,
        Class::Link => rgb(0x9eb2c2),
        Class::Code => rgb(0x96b375),
    }
}

pub fn ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Prompts like to use symbols from Nerd Fonts, which ours does not have. If one
/// is installed, it fills in. Looking for it can wait until there is a terminal.
pub fn add_symbols(ctx: &Context, s: &Settings) {
    if SYMBOLS.get().is_none() {
        let _ =
            SYMBOLS.set(find_symbols().into_iter().filter_map(|p| std::fs::read(p).ok()).collect());
        apply(ctx, s);
    }
}

static SYMBOLS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();

/// The best font with prompt symbols, and one with arrows, boxes and the like.
fn find_symbols() -> Vec<PathBuf> {
    let home = skedit_core::dirs::home().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = match () {
        () if cfg!(windows) => vec![
            "C:\\Windows\\Fonts".into(),
            home.join("AppData\\Local\\Microsoft\\Windows\\Fonts"),
        ],
        () if cfg!(target_os = "macos") => {
            vec![
                home.join("Library/Fonts"),
                "/Library/Fonts".into(),
                "/System/Library/Fonts".into(),
            ]
        }
        () => vec![
            home.join(".local/share/fonts"),
            home.join(".fonts"),
            "/usr/share/fonts".into(),
            "/usr/local/share/fonts".into(),
        ],
    };
    let mut best: [Option<(u8, PathBuf)>; 2] = [None, None];
    let mut left = 5000;
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().replace(' ', ""));
            left -= 1;
            if left == 0 {
                dirs.clear();
                break;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(path);
                continue;
            }
            let (slot, score) = match &*name {
                n if n.starts_with("SymbolsNerdFontMono") => (0, 3),
                n if n.contains("NerdFontMono-Regular") => (0, 2),
                n if n.contains("NerdFont-Regular") => (0, 1),
                "DejaVuSansMono.ttf" => (1, 3),
                "seguisym.ttf" | "AppleSymbols.ttf" => (1, 2),
                "DejaVuSans.ttf" | "NotoSansSymbols2-Regular.ttf" => (1, 1),
                _ => continue,
            };
            let font = name.ends_with(".ttf") || name.ends_with(".otf");
            if font && best[slot].as_ref().is_none_or(|(s, _)| *s < score) {
                best[slot] = Some((score, path));
            }
        }
    }
    best.into_iter().flatten().map(|(_, p)| p).collect()
}

/// Loads fonts and styles. Returns what went wrong with the user's own fonts.
pub fn apply(ctx: &Context, s: &Settings) -> Vec<String> {
    let mut problems = Vec::new();
    let mut fonts = FontDefinitions::default();
    let mut own = |path: &Option<String>| {
        let path = path.as_ref()?;
        match std::fs::read(skedit_core::dirs::expand(path)) {
            Ok(bytes) => Some(FontData::from_owned(bytes)),
            Err(e) => {
                problems.push(format!("font {path}: {e}"));
                None
            }
        }
    };
    let regular = FontData::from_static(include_bytes!("../assets/DMSans-Regular.ttf"));
    let semibold = FontData::from_static(include_bytes!("../assets/DMSans-SemiBold.ttf"));
    let code = FontData::from_static(include_bytes!("../assets/JetBrainsMono-Regular.ttf"));
    let ui_font = own(&s.ui_font);
    let bold = ui_font.clone().unwrap_or(semibold);
    fonts.font_data.insert("ui".into(), Arc::new(ui_font.unwrap_or(regular)));
    fonts.font_data.insert("bold".into(), Arc::new(bold));
    fonts.font_data.insert("code".into(), Arc::new(own(&s.code_font).unwrap_or(code)));
    // egui's own fonts stay behind ours, for characters ours do not have.
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut put = |family: FontFamily, name: &str| {
        let list = fonts.families.entry(family).or_insert_with(|| fallback.clone());
        list.insert(0, name.into());
    };
    put(FontFamily::Proportional, "ui");
    put(FontFamily::Monospace, "code");
    put(FontFamily::Name("bold".into()), "bold");
    for (i, bytes) in SYMBOLS.get().into_iter().flatten().enumerate() {
        let name = format!("symbols {i}");
        fonts.font_data.insert(name.clone(), Arc::new(FontData::from_owned(bytes.clone())));
        for list in fonts.families.values_mut() {
            list.push(name.clone());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_zoom_factor(s.zoom);

    ctx.set_theme(eframe::egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, ui(11.5)),
            (TextStyle::Body, ui(13.5)),
            (TextStyle::Button, ui(13.5)),
            (TextStyle::Heading, self::bold(18.0)),
            (TextStyle::Monospace, mono(12.5)),
        ]
        .into();
        let mut v = Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = RAISED;
        v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.window_shadow =
            Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(140) };
        v.popup_shadow =
            Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(110) };
        v.extreme_bg_color = WINDOW;
        v.faint_bg_color = HOVER;
        v.hyperlink_color = CORAL_SOFT;
        v.selection.bg_fill = SELECTION;
        v.selection.stroke = Stroke::new(1.0, CORAL);
        v.warn_fg_color = AMBER;
        v.error_fg_color = RED;
        let r = CornerRadius::same(6);
        for (w, fill, line, text) in [
            (&mut v.widgets.noninteractive, PANEL, BORDER, TEXT2),
            (&mut v.widgets.inactive, HOVER, BORDER, TEXT2),
            (&mut v.widgets.hovered, BORDER, BORDER_STRONG, TEXT),
            (&mut v.widgets.active, BORDER_STRONG, CORAL, TEXT),
            (&mut v.widgets.open, BORDER, BORDER_STRONG, TEXT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.0, text);
            w.corner_radius = r;
            w.expansion = 0.0;
        }
        style.visuals = v;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.interact_size = Vec2::new(28.0, 24.0);
        style.spacing.scroll.bar_width = 8.0;
        style.interaction.selectable_labels = false;
    });
    problems
}
