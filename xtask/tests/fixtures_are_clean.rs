//! The committed fixtures must pass the same leak scan that gates a recording: a fixture is
//! the one artefact of a lab session that ends up in the repository.

use std::path::{Path, PathBuf};

use serde_json::Value;
use xtask::record::{Known, leaks, pending, unmasked};

/// Every committed fixture tree: `crates/mockpc/fixtures` and its siblings (`fixtures-ambiguous`,
/// and any later variant), so a new tree is scanned without touching this test.
fn fixture_trees() -> Vec<PathBuf> {
    let mockpc = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits in the workspace")
        .join("crates/mockpc");
    let mut trees: Vec<PathBuf> = std::fs::read_dir(&mockpc)
        .unwrap_or_else(|e| panic!("{}: {e}", mockpc.display()))
        .map(|entry| entry.expect("dir entry").path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("fixtures"))
        })
        .collect();
    trees.sort();
    trees
}

fn json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            json_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
            out.push(path);
        }
    }
}

#[test]
fn committed_fixtures_pass_the_leak_scan() {
    let trees = fixture_trees();
    assert!(!trees.is_empty(), "no fixture tree under crates/mockpc");
    let mut files = Vec::new();
    for dir in &trees {
        json_files(dir, &mut files);
    }
    files.sort();
    assert!(
        !files.is_empty(),
        "no fixtures under {}",
        trees
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut findings = Vec::new();
    for file in &files {
        let text =
            std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let value: Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        // No host to match: a committed fixture belongs to no particular Prism Central.
        findings.extend(
            leaks(&value, "")
                .into_iter()
                .map(|f| format!("{}: {f}", file.display())),
        );
    }
    assert!(
        findings.is_empty(),
        "leak scan flagged {} fixture value(s):\n{}",
        findings.len(),
        findings.join("\n")
    );
}

/// The recordings, and only those: `fixtures-lab` and every sibling recorded from another
/// Prism Central. The curated and demo trees are written by hand and hold invented values,
/// some of them in the very shapes this test refuses.
fn recorded_trees() -> Vec<PathBuf> {
    fixture_trees()
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("fixtures-lab"))
        })
        .collect()
}

/// What to do about a finding, and what one can be: said once, under both guards.
const WHAT_NOW: &str = "\
Run `cargo xtask scrub` on the tree and read the diff before staging it. If the scrub leaves \
a finding standing, the recorder is what needs the rule: fix `xtask/src/record.rs`, never the \
fixture by hand. A value reported as `plain here, hashed elsewhere` matched a recorded hash \
of thirty-two bits, which a word of the product can do by being somebody's name too, or by \
coincidence; read it, and if it is the product's own it belongs in `VOCABULARY`.";

/// A name has no shape, so no scan can find one in prose. What can be found is a value the
/// recorder already hashed somewhere: if a token of a recording hashes, with the recorder's
/// own function, to a suffix the recordings hold in hashed form, then that token is the plain
/// half of something that was meant to be taken out. The evidence is the corpus itself, which
/// is why nothing here names a value and nothing has to be added when a recording is.
///
/// The same pass refuses a licence identifier anywhere, plain or hashed, and a serial under a
/// key that promises nothing. A failure prints the file and the path, and a hash where a
/// hash gives nothing away; never the value.
#[test]
fn recordings_spell_out_nothing_the_recorder_hashed() {
    let trees = recorded_trees();
    assert!(!trees.is_empty(), "no recording under crates/mockpc");
    let mut files = Vec::new();
    for dir in &trees {
        json_files(dir, &mut files);
    }
    files.sort();
    let docs: Vec<Value> = files
        .iter()
        .map(|file| {
            let text =
                std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
        })
        .collect();
    // Across every recording at once: a value one Prism Central's files hold hashed is as
    // much of a leak when the other's hold it plain.
    let known = Known::of(&docs);
    let findings: Vec<String> = files
        .iter()
        .zip(&docs)
        .flat_map(|(file, doc)| {
            unmasked(doc, &known)
                .into_iter()
                .map(move |f| format!("{}: {f}", file.display()))
        })
        .collect();
    assert!(
        findings.is_empty(),
        "{} value(s) in the recordings are still plain.\n{WHAT_NOW}\n{}",
        findings.len(),
        findings.join("\n")
    );
}

/// The recordings are exactly what the recorder would write today: every pass of a scrub,
/// run in memory over every recording, changes no file. That one equality holds the trees
/// to every masking rule there is, the ones keyed on a field's name included, and to every
/// rule added later, without this test knowing any of them.
#[test]
fn recordings_are_what_the_recorder_would_write_today() {
    let trees = recorded_trees();
    assert!(!trees.is_empty(), "no recording under crates/mockpc");
    let curated = trees[0].with_file_name("fixtures");
    let (files, rewrites) = pending(&trees, &curated).expect("the recordings are readable");
    assert!(files > 0, "no fixture in {trees:?}");
    let findings: Vec<String> = rewrites
        .iter()
        .map(|r| {
            let mut lines = vec![format!("{}: {} line(s)", r.file.display(), r.lines)];
            lines.extend(r.crossed.iter().map(|note| format!("    {note}")));
            lines.join("\n")
        })
        .collect();
    assert!(
        findings.is_empty(),
        "{} of {files} recorded fixture(s) are not what the recorder writes.\n{WHAT_NOW}\n{}",
        findings.len(),
        findings.join("\n")
    );
}
