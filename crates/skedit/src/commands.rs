//! Every command, once. Menus, shortcuts and the palette all read this list.

use crate::icons::{self, Icon};
use eframe::egui::{Context, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    NewFile,
    NewProject,
    NewWorkspace,
    OpenFolder,
    Save,
    SaveAll,
    CloseTab,
    CloseFolder,
    Quit,
    Undo,
    Redo,
    Find,
    Replace,
    FormatDocument,
    ToggleComment,
    RecentWorkspaces,
    Languages,
    Settings,
    SelectAll,
    SelectLine,
    DuplicateLine,
    MoveLineUp,
    MoveLineDown,
    Indent,
    Dedent,
    ViewFiles,
    ViewProjects,
    ViewBuild,
    ToggleSidebar,
    TogglePanel,
    NewTerminal,
    ToggleAllFiles,
    Refresh,
    Palette,
    QuickOpen,
    GoToLine,
    GoToDefinition,
    FindUses,
    GoToSymbol,
    GoToAnySymbol,
    WhyColour,
    NextTab,
    PrevTab,
    Complete,
    AddFile,
    AddDependency,
    AddPackage,
    EditBuildFile,
    BuildProject,
    BuildAll,
    TestProject,
    TestAll,
    RunProject,
    DebugProject,
    WatchMemory,
    Pause,
    StepOver,
    StepInto,
    StepOut,
    ToggleBreakpoint,
    ShowPerformance,
    ViewDebug,
    StopBuild,
    FormatBuildFiles,
    QuickFix,
    Rename,
    InlayHints,
    NextProblem,
    PrevProblem,
    CheckAll,
    ShowProblems,
}

pub struct Info {
    pub cmd: Cmd,
    pub menu: &'static str,
    pub label: &'static str,
    pub icon: Icon,
    pub key: Option<KeyboardShortcut>,
    /// Starts a new group in its menu.
    pub line: bool,
}

pub const MENUS: [&str; 7] = ["File", "Edit", "Selection", "View", "Go", "Project", "Run"];

const C: Modifiers = Modifiers::COMMAND;
const CS: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
const A: Modifiers = Modifiers::ALT;
const N: Modifiers = Modifiers::NONE;
const S: Modifiers = Modifiers::SHIFT;

const fn c(
    cmd: Cmd,
    menu: &'static str,
    label: &'static str,
    icon: Icon,
    key: Option<(Modifiers, Key)>,
) -> Info {
    let key = match key {
        Some((m, k)) => Some(KeyboardShortcut::new(m, k)),
        None => None,
    };
    Info { cmd, menu, label, icon, key, line: false }
}

const fn l(mut i: Info) -> Info {
    i.line = true;
    i
}

pub const ALL: &[Info] = &[
    c(Cmd::NewFile, "File", "New file…", icons::FILE_PLUS, Some((C, Key::N))),
    c(Cmd::NewProject, "File", "New project…", icons::BOX, Some((CS, Key::N))),
    c(Cmd::NewWorkspace, "File", "New workspace…", icons::BOXES, None),
    l(c(Cmd::OpenFolder, "File", "Open folder…", icons::FOLDER_OPEN, Some((C, Key::O)))),
    c(Cmd::CloseFolder, "File", "Close folder", icons::FOLDER, None),
    l(c(Cmd::Save, "File", "Save", icons::CHECK, Some((C, Key::S)))),
    c(Cmd::SaveAll, "File", "Save all", icons::CHECK, Some((CS, Key::S))),
    c(Cmd::CloseTab, "File", "Close tab", icons::X, Some((C, Key::W))),
    l(c(Cmd::Quit, "File", "Quit", icons::X, Some((C, Key::Q)))),
    c(Cmd::Undo, "Edit", "Undo", icons::REFRESH, Some((C, Key::Z))),
    c(Cmd::Redo, "Edit", "Redo", icons::REFRESH, Some((CS, Key::Z))),
    l(c(Cmd::Find, "Edit", "Find…", icons::SEARCH, Some((C, Key::F)))),
    c(Cmd::Replace, "Edit", "Replace…", icons::SEARCH, Some((C, Key::H))),
    l(c(Cmd::ToggleComment, "Edit", "Toggle comment", icons::FILE_TEXT, Some((C, Key::Slash)))),
    c(Cmd::QuickFix, "Edit", "Fix what is here…", icons::CHECK, Some((A, Key::Enter))),
    c(Cmd::Rename, "Edit", "Rename everywhere…", icons::FILE_CODE, Some((N, Key::F2))),
    c(Cmd::FormatDocument, "Edit", "Format document", icons::FILE_CODE, Some((CS, Key::I))),
    l(c(Cmd::RecentWorkspaces, "Edit", "Recent workspaces…", icons::CLOCK, Some((C, Key::R)))),
    c(Cmd::Languages, "Edit", "Languages…", icons::PACKAGE, None),
    c(Cmd::Settings, "Edit", "Settings", icons::SETTINGS, Some((C, Key::Comma))),
    c(Cmd::SelectAll, "Selection", "Select all", icons::FILE_TEXT, Some((C, Key::A))),
    c(Cmd::SelectLine, "Selection", "Select line", icons::FILE_TEXT, Some((C, Key::L))),
    l(c(Cmd::DuplicateLine, "Selection", "Duplicate line", icons::PLUS, Some((C, Key::D)))),
    c(Cmd::MoveLineUp, "Selection", "Move line up", icons::ARROW_UP, Some((A, Key::ArrowUp))),
    c(
        Cmd::MoveLineDown,
        "Selection",
        "Move line down",
        icons::CHEVRON_DOWN,
        Some((A, Key::ArrowDown)),
    ),
    l(c(Cmd::Indent, "Selection", "Indent", icons::CHEVRON_RIGHT, Some((C, Key::CloseBracket)))),
    c(Cmd::Dedent, "Selection", "Dedent", icons::CHEVRON_RIGHT, Some((C, Key::OpenBracket))),
    c(Cmd::Palette, "View", "Command palette…", icons::COMMAND, Some((CS, Key::P))),
    l(c(Cmd::ViewProjects, "View", "Projects", icons::KANBAN, Some((C, Key::Num1)))),
    c(Cmd::ViewFiles, "View", "Files", icons::FILE, Some((C, Key::Num2))),
    c(Cmd::ViewBuild, "View", "Build graph", icons::NETWORK, Some((C, Key::Num3))),
    c(Cmd::ViewDebug, "View", "Debug", icons::BUG, Some((C, Key::Num4))),
    l(c(Cmd::ToggleSidebar, "View", "Sidebar", icons::PANEL_LEFT, Some((C, Key::E)))),
    c(Cmd::TogglePanel, "View", "Terminal and output", icons::TERMINAL, Some((C, Key::J))),
    c(Cmd::ShowProblems, "View", "Problems", icons::ALERT, Some((CS, Key::M))),
    c(Cmd::NewTerminal, "View", "New terminal", icons::PLUS, Some((CS, Key::J))),
    c(Cmd::ToggleAllFiles, "View", "Show files outside the build", icons::EYE, None),
    c(Cmd::Refresh, "View", "Read everything again", icons::REFRESH, None),
    c(Cmd::InlayHints, "View", "Types between the code", icons::EYE, None),
    c(Cmd::WhyColour, "View", "Why this colour?", icons::EYE, None),
    c(Cmd::QuickOpen, "Go", "Go to file…", icons::SEARCH, Some((C, Key::P))),
    c(Cmd::GoToLine, "Go", "Go to line…", icons::CHEVRON_RIGHT, Some((C, Key::G))),
    c(Cmd::GoToDefinition, "Go", "Go to definition", icons::LINK, Some((N, Key::F12))),
    c(Cmd::FindUses, "Go", "Find uses", icons::SEARCH, Some((S, Key::F12))),
    c(Cmd::GoToSymbol, "Go", "Go to symbol in file…", icons::LINK, Some((CS, Key::O))),
    c(Cmd::GoToAnySymbol, "Go", "Go to symbol anywhere…", icons::LINK, Some((CS, Key::G))),
    c(Cmd::Complete, "Go", "Suggest completions", icons::FILE_CODE, Some((C, Key::Space))),
    l(c(Cmd::NextProblem, "Go", "Next problem", icons::ALERT, Some((N, Key::F8)))),
    c(Cmd::PrevProblem, "Go", "Previous problem", icons::ALERT, Some((S, Key::F8))),
    l(c(Cmd::NextTab, "Go", "Next tab", icons::CHEVRON_RIGHT, Some((C, Key::Tab)))),
    c(Cmd::PrevTab, "Go", "Previous tab", icons::CHEVRON_RIGHT, Some((CS, Key::Tab))),
    c(Cmd::AddFile, "Project", "Add existing files…", icons::FILE_PLUS, None),
    c(Cmd::AddDependency, "Project", "Add dependency…", icons::LINK, None),
    c(Cmd::AddPackage, "Project", "Add package…", icons::PACKAGE, None),
    c(Cmd::EditBuildFile, "Project", "Edit build file", icons::BOXES, None),
    l(c(Cmd::BuildProject, "Project", "Build project", icons::HAMMER, Some((C, Key::B)))),
    c(Cmd::BuildAll, "Project", "Build everything", icons::HAMMER, Some((CS, Key::B))),
    c(Cmd::TestProject, "Project", "Test project", icons::FLASK, Some((C, Key::T))),
    c(Cmd::TestAll, "Project", "Test everything", icons::FLASK, Some((CS, Key::T))),
    c(Cmd::CheckAll, "Project", "Check everything", icons::ALERT, None),
    l(c(Cmd::FormatBuildFiles, "Project", "Format build files", icons::FILE_CODE, None)),
    c(Cmd::DebugProject, "Run", "Debug, or go on", icons::BUG, Some((N, Key::F5))),
    c(Cmd::RunProject, "Run", "Run", icons::PLAY, Some((C, Key::F5))),
    c(Cmd::WatchMemory, "Run", "Run and watch memory", icons::MEMORY, Some((CS, Key::F5))),
    c(Cmd::StopBuild, "Run", "Stop", icons::STOP, Some((S, Key::F5))),
    l(c(Cmd::StepOver, "Run", "Step over", icons::STEP_OVER, Some((N, Key::F10)))),
    c(Cmd::StepInto, "Run", "Step into", icons::STEP_INTO, Some((N, Key::F11))),
    c(Cmd::StepOut, "Run", "Step out", icons::STEP_OUT, Some((S, Key::F11))),
    c(Cmd::Pause, "Run", "Pause", icons::PAUSE, Some((N, Key::F6))),
    l(c(Cmd::ToggleBreakpoint, "Run", "Add or remove breakpoint", icons::BUG, Some((N, Key::F9)))),
    c(Cmd::ShowPerformance, "Run", "Performance", icons::ACTIVITY, None),
];

pub fn info(cmd: Cmd) -> &'static Info {
    ALL.iter().find(|i| i.cmd == cmd).unwrap_or(&ALL[0])
}

pub fn key_text(ctx: &Context, i: &Info) -> String {
    let text = i.key.map(|k| ctx.format_shortcut(&k)).unwrap_or_default();
    // What is on the key says more than what it is called.
    let names = [("Slash", "/"), ("Comma", ","), ("Backtick", "`"), ("Backslash", "\\")];
    let found = names.iter().find_map(|(n, k)| Some(format!("{}{k}", text.strip_suffix(n)?)));
    found.unwrap_or(text)
}

/// The commands whose shortcuts were pressed. With `elsewhere`, the keyboard is
/// in some text field, and shortcuts for editing are not meant for the editor.
///
/// With `terminal`, the keyboard is in a terminal, where most of them mean
/// something else.
pub fn pressed(ctx: &Context, elsewhere: bool, terminal: bool, debugging: bool) -> Vec<Cmd> {
    // Longer shortcuts go first, or Ctrl+S would swallow Ctrl+Shift+S.
    let mut all: Vec<&Info> = ALL
        .iter()
        .filter(|i| {
            i.key.is_some()
                && !(terminal && !in_terminal(i, debugging))
                && !(elsewhere && (i.menu == "Selection" || matches!(i.cmd, Cmd::Undo | Cmd::Redo)))
        })
        .collect();
    all.sort_by_key(|i| i.key.is_some_and(|k| !k.modifiers.shift));
    ctx.input_mut(|input| {
        let mut out: Vec<Cmd> = all
            .iter()
            .filter(|i| i.key.is_some_and(|k| input.consume_shortcut(&k)))
            .map(|i| i.cmd)
            .collect();
        if input.consume_key(Modifiers::CTRL, Key::Backtick) {
            out.push(Cmd::TogglePanel);
        }
        if !elsewhere && input.consume_key(C, Key::Y) {
            out.push(Cmd::Redo);
        }
        out
    })
}

/// Shortcuts that work in a terminal too: no shell has a use for them. On a Mac
/// that goes for everything with the Command key. Some programs do have a use for
/// F5 and the like, so the debugger gets those only when there is one.
fn in_terminal(i: &Info, debugging: bool) -> bool {
    let Some(k) = i.key else { return false };
    let shift = k.modifiers.shift && k.modifiers.command;
    let debug = debugging && i.menu == "Run";
    i.cmd == Cmd::TogglePanel
        || shift
        || debug
        || (cfg!(target_os = "macos") && k.modifiers.command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_commands_share_a_key() {
        for (i, a) in ALL.iter().enumerate() {
            assert!(MENUS.contains(&a.menu));
            for b in &ALL[i + 1..] {
                assert!(a.key.is_none() || a.key != b.key, "{} and {}", a.label, b.label);
                assert_ne!(a.cmd, b.cmd);
            }
        }
    }
}
