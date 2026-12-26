//! XDG-style locations. `NUTSH_CONFIG` overrides the config file; `XDG_CONFIG_HOME` and
//! `XDG_STATE_HOME` override the base directories; otherwise `~/.config` and `~/.local/state`.
//!
//! On Windows the same three variables win, and without them the base directories are the
//! platform's own: `%APPDATA%` for the config file, which roams with the profile, and
//! `%LOCALAPPDATA%` for secrets, cache and logs, which belong to one machine.

use std::path::PathBuf;

pub fn config_path() -> PathBuf {
    config_path_from(
        std::env::var_os("NUTSH_CONFIG").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(platform_config_base),
        &home(),
    )
}

pub fn secrets_dir() -> PathBuf {
    secrets_dir_from(xdg_state(), &home())
}

pub fn cache_dir() -> PathBuf {
    cache_dir_from(xdg_state(), &home())
}

/// Where the log goes when the run cannot use stderr. Beside the cache rather than inside it:
/// `nutsh cache clear` removes a tree it owns, and a log of what went wrong is the one thing
/// that must survive the clearing somebody does while trying to fix it.
pub fn logs_dir() -> PathBuf {
    logs_dir_from(xdg_state(), &home())
}

fn xdg_state() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(platform_state_base)
}

/// The base directory a platform names itself, standing where `XDG_CONFIG_HOME` would. `None`
/// wherever the XDG default under the home directory is the convention.
#[cfg(not(windows))]
fn platform_config_base() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
fn platform_state_base() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn platform_config_base() -> Option<PathBuf> {
    windows_base(env_dir("APPDATA"), env_dir("USERPROFILE"), "Roaming")
}

#[cfg(windows)]
fn platform_state_base() -> Option<PathBuf> {
    windows_base(env_dir("LOCALAPPDATA"), env_dir("USERPROFILE"), "Local")
}

/// A directory variable that is set to something: an empty one names no directory, and joined
/// onto it would name a path relative to wherever the program was started.
#[cfg(windows)]
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `%APPDATA%` or `%LOCALAPPDATA%` as given, or where Windows puts it under the profile when
/// the variable is missing: `AppData\Roaming` and `AppData\Local`. `None` with neither, and
/// the caller falls back to the home directory as it does everywhere else.
#[cfg(any(windows, test))]
fn windows_base(
    appdata: Option<PathBuf>,
    profile: Option<PathBuf>,
    under_appdata: &str,
) -> Option<PathBuf> {
    appdata.or_else(|| profile.map(|p| p.join("AppData").join(under_appdata)))
}

/// Device names Windows reserves in every directory, with or without an extension. The list
/// is the vendor's own, from "Naming Files, Paths, and Namespaces": `COM0` and `LPT0` are not
/// on it, and the superscript digits are.
const WINDOWS_DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// Whether Windows would refuse `name` as one file or directory name, or quietly make a
/// different one: a reserved character or a control character, a device name (`nul`, `con`,
/// `com1`, whatever follows the first dot), or a trailing dot or space. One rule for every
/// name this program derives from something a user typed - a cache directory from a context
/// name, a secret's file from an account - so that the two cannot disagree about a name.
pub fn windows_refuses(name: &str) -> bool {
    let reserved = |c: char| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
    // Spaces between the stem and the dot are dropped before the comparison, the wider of the
    // two readings: refusing a name Windows would have taken costs nothing.
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    name.chars().any(|c| reserved(c) || c.is_control())
        || WINDOWS_DEVICES.iter().any(|d| d.eq_ignore_ascii_case(stem))
        || name.ends_with(['.', ' '])
}

fn home() -> String {
    std::env::var_os("HOME")
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string())
}

pub(crate) fn config_path_from(
    explicit: Option<PathBuf>,
    xdg_config: Option<PathBuf>,
    home: &str,
) -> PathBuf {
    if let Some(p) = explicit {
        return p;
    }
    let base = xdg_config.unwrap_or_else(|| PathBuf::from(home).join(".config"));
    base.join("nutsh").join("config.toml")
}

/// `$XDG_STATE_HOME/nutsh`, or `~/.local/state/nutsh`. Stated once, so the XDG fallback cannot
/// be changed for the secrets and forgotten for the cache.
fn state_dir(xdg_state: Option<PathBuf>, home: &str) -> PathBuf {
    xdg_state
        .unwrap_or_else(|| PathBuf::from(home).join(".local").join("state"))
        .join("nutsh")
}

pub(crate) fn secrets_dir_from(xdg_state: Option<PathBuf>, home: &str) -> PathBuf {
    state_dir(xdg_state, home).join("secrets")
}

pub(crate) fn cache_dir_from(xdg_state: Option<PathBuf>, home: &str) -> PathBuf {
    state_dir(xdg_state, home).join("cache")
}

pub(crate) fn logs_dir_from(xdg_state: Option<PathBuf>, home: &str) -> PathBuf {
    state_dir(xdg_state, home).join("logs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_defaults_apply() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(
            config_path_from(None, p("/x"), "/home/u"),
            PathBuf::from("/x/nutsh/config.toml")
        );
        assert_eq!(
            config_path_from(None, None, "/home/u"),
            PathBuf::from("/home/u/.config/nutsh/config.toml")
        );
        assert_eq!(
            config_path_from(p("/cfg.toml"), p("/x"), "/home/u"),
            PathBuf::from("/cfg.toml")
        );
        assert_eq!(
            secrets_dir_from(p("/st"), "/home/u"),
            PathBuf::from("/st/nutsh/secrets")
        );
        assert_eq!(
            secrets_dir_from(None, "/home/u"),
            PathBuf::from("/home/u/.local/state/nutsh/secrets")
        );
        assert_eq!(
            cache_dir_from(p("/st"), "/home/u"),
            PathBuf::from("/st/nutsh/cache")
        );
        assert_eq!(
            cache_dir_from(None, "/home/u"),
            PathBuf::from("/home/u/.local/state/nutsh/cache")
        );
        assert_eq!(
            logs_dir_from(p("/st"), "/home/u"),
            PathBuf::from("/st/nutsh/logs")
        );
        assert_eq!(
            logs_dir_from(None, "/home/u"),
            PathBuf::from("/home/u/.local/state/nutsh/logs")
        );
    }

    /// The Windows convention, through the same functions the XDG variables go through: the
    /// config file under the roaming directory, everything this machine owns under the local
    /// one, and the profile's own `AppData` when the variable is missing.
    #[test]
    fn windows_bases_stand_where_the_xdg_ones_do() {
        let p = |s: &str| Some(PathBuf::from(s));
        let roaming = windows_base(p("C:/Users/u/AppData/Roaming"), p("C:/Users/u"), "Roaming");
        assert_eq!(
            config_path_from(None, roaming, "C:/Users/u"),
            PathBuf::from("C:/Users/u/AppData/Roaming/nutsh/config.toml")
        );
        let local = windows_base(None, p("C:/Users/u"), "Local");
        assert_eq!(local, p("C:/Users/u/AppData/Local"));
        assert_eq!(
            secrets_dir_from(local.clone(), "C:/Users/u"),
            PathBuf::from("C:/Users/u/AppData/Local/nutsh/secrets")
        );
        assert_eq!(
            cache_dir_from(local.clone(), "C:/Users/u"),
            PathBuf::from("C:/Users/u/AppData/Local/nutsh/cache")
        );
        assert_eq!(
            logs_dir_from(local, "C:/Users/u"),
            PathBuf::from("C:/Users/u/AppData/Local/nutsh/logs")
        );
        assert_eq!(windows_base(None, None, "Local"), None);
    }

    /// What Windows will not make a file of, and what it will. `com0` and `LPT0` are not on
    /// the vendor's list and are names like any other; the superscript forms are on it.
    #[test]
    fn windows_refuses_devices_reserved_characters_and_trailing_dots() {
        for name in [
            "nul",
            "CON",
            "aux.cache",
            "com1",
            "LPT9.x",
            "COM\u{b9}",
            "lpt\u{b3}.txt",
            "nul .txt",
            "lab.",
            "lab ",
            "a:b",
            "a\\b",
            "a/b",
            "a\tb",
            "a\u{0}b",
            "what?",
            "star*",
            "<a>",
            "a|b",
            "\"a\"",
        ] {
            assert!(windows_refuses(name), "{name:?}");
        }
        for name in [
            "lab",
            "pc-7.6_lab",
            "console",
            "com0",
            "LPT0",
            "com10",
            "null",
            "a.nul",
            ".hidden",
            "admin@pc_9440",
            "ZXJnb24=%3At-1",
        ] {
            assert!(!windows_refuses(name), "{name:?}");
        }
    }
}
