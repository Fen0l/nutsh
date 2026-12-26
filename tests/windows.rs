//! What only Windows runs: where the program keeps its files when nothing points it anywhere.
//! Every other test names its directories with `NUTSH_CONFIG` and `XDG_STATE_HOME`, which win
//! on Windows as they do everywhere, so without this file the platform's own resolution would
//! be code no test executes.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A child with nothing that overrides the platform's directories, and no keyring: this is
/// about paths, and a test does not write to the Credential Manager of whoever runs it.
fn nutsh() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nutsh"));
    for (k, _) in std::env::vars() {
        if k.starts_with("NUTSH_") {
            cmd.env_remove(k);
        }
    }
    for k in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "HOME"] {
        cmd.env_remove(k);
    }
    cmd.env("NUTSH_KEYRING", "0").stdin(Stdio::null());
    cmd
}

fn stdout_of(mut cmd: Command) -> String {
    let out = cmd.output().expect("run nutsh");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Where a run in this environment says it keeps the config file, the log and the cache.
struct Places {
    config: PathBuf,
    log: PathBuf,
    cache: PathBuf,
}

fn places(env: impl Fn(&mut Command)) -> Places {
    let mut info = nutsh();
    env(&mut info);
    info.arg("--info");
    let info = stdout_of(info);
    let line = |prefix: &str| -> String {
        info.lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` line in:\n{info}"))
            .to_string()
    };
    // `log: <level> (<where it was set>), <path>`.
    let log = line("log: ");
    let (_, log) = log
        .split_once("), ")
        .unwrap_or_else(|| panic!("no path on the log line: {log}"));

    let mut cache = nutsh();
    env(&mut cache);
    cache.args(["cache", "info"]);
    let cache = stdout_of(cache);
    let cache = cache
        .trim_end()
        .strip_prefix("nothing cached under ")
        .unwrap_or_else(|| panic!("{cache}"));

    Places {
        config: PathBuf::from(line("config: ")),
        log: PathBuf::from(log),
        cache: PathBuf::from(cache),
    }
}

fn under(base: &Path, rest: &[&str]) -> PathBuf {
    rest.iter().fold(base.to_path_buf(), |p, s| p.join(s))
}

/// The config file roams with the profile and everything else stays on this machine:
/// `%APPDATA%` for the one, `%LOCALAPPDATA%` for the log and the cache. Two different
/// directories, so the two cannot be swapped unnoticed.
#[test]
fn the_config_is_under_appdata_and_the_state_under_localappdata() {
    let dir = tempfile::tempdir().unwrap();
    let (roaming, local) = (dir.path().join("roaming"), dir.path().join("local"));
    let got = places(|cmd| {
        cmd.env("APPDATA", &roaming)
            .env("LOCALAPPDATA", &local)
            .env("USERPROFILE", dir.path().join("profile"));
    });
    assert_eq!(got.config, under(&roaming, &["nutsh", "config.toml"]));
    assert_eq!(got.log, under(&local, &["nutsh", "logs", "nutsh.log"]));
    assert_eq!(got.cache, under(&local, &["nutsh", "cache"]));
}

/// With neither variable, the directories are where Windows itself puts them under the
/// profile: `AppData\Roaming` and `AppData\Local`.
#[test]
fn without_the_two_variables_the_profile_s_own_appdata_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let got = places(|cmd| {
        cmd.env_remove("APPDATA")
            .env_remove("LOCALAPPDATA")
            .env("USERPROFILE", &profile);
    });
    let appdata = profile.join("AppData");
    assert_eq!(
        got.config,
        under(&appdata, &["Roaming", "nutsh", "config.toml"])
    );
    assert_eq!(
        got.log,
        under(&appdata, &["Local", "nutsh", "logs", "nutsh.log"])
    );
    assert_eq!(got.cache, under(&appdata, &["Local", "nutsh", "cache"]));
}

/// The three overrides are the same three as everywhere, and they beat the platform's
/// directories: this is what lets every other test in the suite run unchanged on Windows.
#[test]
fn the_overrides_beat_the_platform_s_directories() {
    let dir = tempfile::tempdir().unwrap();
    let (config, state) = (dir.path().join("xdg-config"), dir.path().join("xdg-state"));
    let got = places(|cmd| {
        cmd.env("APPDATA", dir.path().join("roaming"))
            .env("LOCALAPPDATA", dir.path().join("local"))
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_STATE_HOME", &state);
    });
    assert_eq!(got.config, under(&config, &["nutsh", "config.toml"]));
    assert_eq!(got.log, under(&state, &["nutsh", "logs", "nutsh.log"]));
    assert_eq!(got.cache, under(&state, &["nutsh", "cache"]));

    let named = dir.path().join("named.toml");
    let got = places(|cmd| {
        cmd.env("APPDATA", dir.path().join("roaming"))
            .env("LOCALAPPDATA", dir.path().join("local"))
            .env("NUTSH_CONFIG", &named);
    });
    assert_eq!(got.config, named);
}
