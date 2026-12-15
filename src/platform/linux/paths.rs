//! XDG 路径解析（config / state / runtime / 文档目录）。

use super::sys;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

fn nonempty(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|value| !value.is_empty())
}

/// 纯函数：XDG_*_HOME 只接受绝对路径，否则回落到 `$HOME/<fallback>`。
pub fn xdg_home_from(xdg: Option<&OsStr>, home: Option<&OsStr>, fallback: &str) -> Option<PathBuf> {
    if let Some(base) = nonempty(xdg) {
        let path = PathBuf::from(base);
        if path.is_absolute() {
            return Some(path);
        }
    }
    let home = nonempty(home)?;
    Some(PathBuf::from(home).join(fallback))
}

pub fn home_dir() -> Option<PathBuf> {
    nonempty(std::env::var_os("HOME").as_deref()).map(PathBuf::from)
}

/// sudo 时用 SUDO_UID 的 home，保证状态落在实际调用者名下。
pub fn effective_home() -> Option<PathBuf> {
    sys::sudo_owner_home().or_else(home_dir)
}

pub fn config_home() -> Option<PathBuf> {
    let home = effective_home();
    let home_os = home.as_deref().map(|p| p.as_os_str());
    xdg_home_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        home_os,
        ".config",
    )
}

pub fn state_home() -> Option<PathBuf> {
    let home = effective_home();
    let home_os = home.as_deref().map(|p| p.as_os_str());
    xdg_home_from(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home_os,
        ".local/state",
    )
}

pub fn config_dir() -> Option<PathBuf> {
    config_home().map(|path| path.join("wechat-automation"))
}

pub fn state_dir() -> Option<PathBuf> {
    state_home().map(|path| path.join("wechat-automation"))
}

/// XDG_RUNTIME_DIR 只有绝对路径且目录存在时才可用；否则由调用方回落 state。
pub fn runtime_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(&raw);
    if raw.is_empty() || !path.is_absolute() {
        return None;
    }
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => Some(path),
        _ => None,
    }
}

/// 解析 XDG user-dirs.dirs 的 XDG_DOCUMENTS_DIR=... 值。
/// 支持双引号与 `$HOME`/`${HOME}` 前缀；不执行 shell。
pub fn parse_user_dirs(content: &str, home: &Path) -> Option<PathBuf> {
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("XDG_DOCUMENTS_DIR=") else {
            continue;
        };
        let mut value = rest.trim();
        if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            value = &value[1..value.len() - 1];
        }
        let mut expanded = String::with_capacity(value.len());
        let mut chars = value.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    expanded.push(next);
                }
            } else {
                expanded.push(ch);
            }
        }
        let expanded = expanded.as_str();
        let relative = if expanded == "$HOME" || expanded == "${HOME}" {
            Some("")
        } else if let Some(rest) = expanded.strip_prefix("$HOME/") {
            Some(rest)
        } else if let Some(rest) = expanded.strip_prefix("${HOME}/") {
            Some(rest)
        } else {
            None
        };
        if let Some(rest) = relative {
            if rest.is_empty() {
                return Some(home.to_path_buf());
            }
            return Some(home.join(rest));
        }
        let path = PathBuf::from(expanded);
        if path.is_absolute() {
            return Some(path);
        }
        return None;
    }
    None
}

/// 当前用户文档目录：优先 user-dirs.dirs，否则 `~/Documents`。
pub fn documents_dir() -> Option<PathBuf> {
    let home = effective_home()?;
    let base = config_home()?;
    if let Ok(text) = std::fs::read_to_string(base.join("user-dirs.dirs")) {
        if let Some(path) = parse_user_dirs(&text, &home) {
            return Some(path);
        }
    }
    Some(home.join("Documents"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn xdg_requires_absolute_paths() {
        let home = OsString::from("/home/dev");
        let abs = OsString::from("/srv/config");
        let rel = OsString::from("relative/dir");
        assert_eq!(
            xdg_home_from(Some(&abs), Some(&home), ".config"),
            Some(PathBuf::from("/srv/config"))
        );
        assert_eq!(
            xdg_home_from(Some(&rel), Some(&home), ".config"),
            Some(PathBuf::from("/home/dev/.config"))
        );
        assert_eq!(
            xdg_home_from(None, Some(&home), ".local/state"),
            Some(PathBuf::from("/home/dev/.local/state"))
        );
        assert_eq!(xdg_home_from(None, None, ".config"), None);
    }

    #[test]
    fn user_dirs_expands_home_and_ignores_other_lines() {
        let home = Path::new("/home/dev");
        let text =
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOCUMENTS_DIR=\"$HOME/Documents\"\n";
        assert_eq!(
            parse_user_dirs(text, home),
            Some(PathBuf::from("/home/dev/Documents"))
        );
        assert_eq!(
            parse_user_dirs("XDG_DOCUMENTS_DIR=\"/data/docs\"\n", home),
            Some(PathBuf::from("/data/docs"))
        );
        assert_eq!(
            parse_user_dirs("XDG_DOCUMENTS_DIR=\"relative\"\n", home),
            None
        );
    }
}
