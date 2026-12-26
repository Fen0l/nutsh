//! Every tracked path can exist on Windows. One that cannot does not fail a test there: it
//! fails the checkout, before anything runs, so the only place to catch it is on a system
//! where the name is legal.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Room for the directory a checkout sits in, under the 260 characters a Windows path gets
/// without long-path support.
const LONGEST: usize = 200;

/// Device names: reserved in every directory, with or without an extension. The vendor's own
/// list, superscript digits included; `nutsh_config::paths::windows_refuses` holds the same
/// one for the names the program makes at run time.
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// The trees whose file names are store keys, read back by `nutsh_mockpc::key_of_file`.
const FIXTURES: &str = "crates/mockpc/fixtures";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits in the workspace root")
        .to_path_buf()
}

fn tracked(root: &Path) -> Option<Vec<String>> {
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect(),
    )
}

/// Why one path segment cannot be a file or directory name on Windows, if it cannot.
fn refusal(segment: &str) -> Option<&'static str> {
    if segment
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || c.is_control())
    {
        return Some("a character no Windows file name may hold");
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Some("a trailing dot or space, which Windows drops");
    }
    let stem = segment.split('.').next().unwrap_or(segment);
    if RESERVED
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem.trim_end_matches(' ')))
    {
        return Some("a reserved device name");
    }
    None
}

/// A `:` in a store key is written `%3A` in the fixture's path, and that is the one escape
/// the store reads back. Any other `%` - `%3a`, `%25`, a bare one - would load under a key no
/// request asks for, silently, so there is exactly one way to spell a key.
fn stray_percent(path: &str) -> bool {
    path.starts_with(FIXTURES) && path.split('%').skip(1).any(|rest| !rest.starts_with("3A"))
}

/// Everything wrong with a set of `/`-separated paths, one line each.
fn problems(paths: &[String]) -> Vec<String> {
    let mut report = Vec::new();
    let mut spellings: HashMap<String, String> = HashMap::new();
    for path in paths {
        if let Some(why) = path.split('/').find_map(refusal) {
            report.push(format!("{path}: {why}"));
        }
        if stray_percent(path) {
            report.push(format!(
                "{path}: a `%` in a fixture path that is not the `%3A` a colon is written as"
            ));
        }
        if path.len() > LONGEST {
            report.push(format!("{path}: longer than {LONGEST} characters"));
        }
        // Every prefix, so two directories that differ only in case collide as well.
        let mut prefix = String::new();
        for segment in path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(segment);
            let first = spellings
                .entry(prefix.to_lowercase())
                .or_insert_with(|| prefix.clone());
            if *first != prefix {
                report.push(format!("{prefix}: differs from {first} only in case"));
            }
        }
    }
    report.sort();
    report.dedup();
    report
}

#[test]
fn every_tracked_path_can_exist_on_windows() {
    let root = workspace_root();
    let Some(paths) = tracked(&root) else {
        // A source tree unpacked from an archive has no index to ask, and was unpacked
        // somewhere that accepted every name in it.
        eprintln!("no git index under {}: nothing tracked", root.display());
        return;
    };
    assert!(
        !paths.is_empty(),
        "git tracks nothing under {}",
        root.display()
    );
    let report = problems(&paths);
    assert!(
        report.is_empty(),
        "tracked paths a Windows checkout cannot create:\n{}",
        report.join("\n")
    );
}

/// The scan sees what it is for: each shape is refused, and an ordinary tree is not.
#[test]
fn the_scan_refuses_each_shape() {
    let one = |p: &str| problems(&[p.to_string()]);
    assert!(one("crates/mockpc/fixtures/vmm/v4.3/ahv/config/vms.json").is_empty());
    assert!(one("a/tasks/ZXJnb24=%3At-1/jobs.json").is_empty());
    for bad in [
        "a/tasks/ZXJnb24=:t-1/jobs.json",
        "a/what?.json",
        "a/star*.json",
        "a/back\\slash.json",
        "a/nul.json",
        "a/Aux/b.json",
        "a/com1",
        "a/COM\u{b9}.txt",
        "a/lpt\u{b3}",
        "a/nul .json",
        "a/tab\there.json",
        "a/trailing./b.json",
        "a/trailing /b.json",
        "crates/mockpc/fixtures-demo/demo/a/tasks/ZXJnb24=%3at-1/jobs.json",
        "crates/mockpc/fixtures-demo/demo/a/tasks/ZXJnb24=%253At-1/jobs.json",
        "crates/mockpc/fixtures/a/100%/rows.json",
    ] {
        assert_eq!(one(bad).len(), 1, "{bad}");
    }
    // Not on the vendor's list, and a `%` outside the fixture trees is nobody's key.
    assert!(one("a/com0.txt").is_empty());
    assert!(one("a/LPT0").is_empty());
    assert!(one("docs/100%.md").is_empty());
    assert!(one("crates/mockpc/fixtures-demo/demo/a/tasks/ZXJnb24=%3At-1/jobs.json").is_empty());
    assert_eq!(one(&format!("a/{}.json", "x".repeat(LONGEST))).len(), 1);
    let pair = problems(&["a/Readme.md".to_string(), "a/README.md".to_string()]);
    assert_eq!(pair.len(), 1, "{pair:?}");
    let dirs = problems(&["Docs/a.md".to_string(), "docs/b.md".to_string()]);
    assert_eq!(dirs.len(), 1, "{dirs:?}");
}
