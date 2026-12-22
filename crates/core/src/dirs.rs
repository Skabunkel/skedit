//! Per-user locations. This is the only place that knows them.

use std::env;
use std::path::PathBuf;

/// Linux `~/.config/skedit`, macOS `~/Library/Application Support/skedit`,
/// Windows `%APPDATA%\skedit`. `SKEDIT_CONFIG_DIR` overrides all of them.
pub fn config() -> PathBuf {
    if let Some(dir) = env::var_os("SKEDIT_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    let base = if cfg!(windows) {
        env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))
    };
    base.unwrap_or_else(env::temp_dir).join("skedit")
}

pub fn home() -> Option<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Templates that create projects.
pub fn project_templates() -> PathBuf {
    config().join("proj_templates")
}

/// Templates that only describe languages: highlighting, language server.
pub fn language_templates() -> PathBuf {
    config().join("lang_templates")
}

/// Files we generate for language servers. Safe to delete.
pub fn generated() -> PathBuf {
    config().join("generated")
}

pub fn recent_file() -> PathBuf {
    config().join("recent-workspaces")
}

pub fn settings_file() -> PathBuf {
    config().join("settings.star")
}

/// Expands a leading `~`.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), home()) {
        (Some(""), Some(h)) => h,
        (Some(rest), Some(h)) if rest.starts_with(['/', '\\']) => h.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

/// Shortens the home directory back to `~`, for showing to people.
pub fn shorten(path: &std::path::Path) -> String {
    match home().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
