//! `make ci` and `.github/workflows/ci.yml`, read as text and held together.
//!
//! The two are written by hand in two languages, and the documentation says one mirrors the
//! other. Nothing else checks that: a step added to the Makefile and not to the workflow passes
//! locally and is simply never run on a pull request, and a flag the workflow carries and the
//! Makefile does not makes a local pass prove less than it appears to. So this reads both and
//! fails on the difference.
//!
//! What is read of the Makefile: every rule for `ci`, the rules of its prerequisites and of
//! theirs, and the recipe lines of all of them, `ci` included. What is read of the workflow:
//! the lines of every `run:` block, and whether the step or its job can be skipped or can fail
//! without failing the run. A command of the gate counts as run only when a step runs it word
//! for word, unconditionally, beside nothing but other commands of the gate.
//!
//! What is not read, because text cannot show it: the environment a step inherits, its shell,
//! and anything an earlier step of the same job did to the tools. Make variables, conditionals
//! and pattern rules are not expanded either; a command written with one matches nothing in the
//! workflow and is reported.
//!
//! It also pins two shapes of the workflow that GitHub settings depend on and that no run of
//! the workflow itself can report as wrong: the job names branch protection requires, and a
//! concurrency rule under which a commit on `main` always gets a result of its own.
//!
//! The tests in `on_a_small_pair` run the same checks on a Makefile and a workflow written out
//! below, one change at a time, so that each way of drifting apart is known to be reported.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_yaml_ng::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level under the workspace root")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn yaml(text: &str) -> Value {
    serde_yaml_ng::from_str(text).expect("the workflow is YAML")
}

fn workflow() -> Value {
    yaml(&read(".github/workflows/ci.yml"))
}

/// What one target of a Makefile depends on and runs, over all the rules that name it.
#[derive(Default)]
struct Rule {
    prerequisites: Vec<String>,
    recipe: Vec<String>,
}

/// The explicit rules of a Makefile. A backslash at the end of a line joins it to the next.
fn rules(makefile: &str) -> BTreeMap<String, Rule> {
    let mut logical: Vec<String> = Vec::new();
    let mut open = false;
    for line in makefile.lines() {
        let (text, continues) = match line.strip_suffix('\\') {
            Some(text) => (text, true),
            None => (line, false),
        };
        if open {
            let last = logical.last_mut().expect("a continued line has a start");
            last.push(' ');
            last.push_str(text.trim_start());
        } else {
            logical.push(text.to_string());
        }
        open = continues;
    }

    let mut rules: BTreeMap<String, Rule> = BTreeMap::new();
    let mut current: Vec<String> = Vec::new();
    for line in &logical {
        if let Some(recipe) = line.strip_prefix('\t') {
            // `@` and `+` change what make prints and when it runs the line, not what the
            // line checks. A leading `-` stays: make ignores that command's failure, so it
            // must not pass for the command the workflow runs.
            let command = recipe
                .trim_start()
                .trim_start_matches(['@', '+'])
                .replace(">/dev/null 2>&1", "");
            let command = command.trim();
            if command.is_empty() || command.starts_with('#') {
                continue;
            }
            for target in &current {
                let rule = rules.get_mut(target).expect("a current target has a rule");
                rule.recipe.push(command.to_string());
            }
            continue;
        }
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let directive = line.split_whitespace().next().unwrap_or_default();
        assert!(
            !matches!(directive, "include" | "-include" | "sinclude"),
            "the Makefile includes another file, which this test does not read: `{line}`"
        );
        current.clear();
        let Some((targets, rest)) = line.split_once(':') else {
            continue;
        };
        // `NAME := value` and `NAME = a:b` are assignments, not rules.
        if targets.contains('=') || rest.starts_with('=') || rest.starts_with(":=") {
            continue;
        }
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let (prerequisites, inline) = match rest.split_once(';') {
            Some((prerequisites, command)) => (prerequisites, Some(command.trim())),
            None => (rest, None),
        };
        for target in targets.split_whitespace() {
            let rule = rules.entry(target.to_string()).or_default();
            rule.prerequisites.extend(
                prerequisites
                    .split_whitespace()
                    .filter(|word| *word != "|")
                    .map(str::to_string),
            );
            rule.recipe
                .extend(inline.filter(|c| !c.is_empty()).map(str::to_string));
            current.push(target.to_string());
        }
    }
    rules
}

/// Everything `make ci` runs, as (target, command), prerequisites before the target that
/// names them. Output redirection is dropped: it changes what is printed, not what is checked.
fn gate_commands(makefile: &str) -> Vec<(String, String)> {
    fn walk(
        target: &str,
        rules: &BTreeMap<String, Rule>,
        seen: &mut Vec<String>,
        out: &mut Vec<(String, String)>,
    ) {
        if seen.iter().any(|name| name == target) {
            return;
        }
        seen.push(target.to_string());
        let rule = rules.get(target).unwrap_or_else(|| {
            panic!("make ci depends on `{target}`, which the Makefile has no rule for")
        });
        for prerequisite in &rule.prerequisites {
            walk(prerequisite, rules, seen, out);
        }
        for command in &rule.recipe {
            out.push((target.to_string(), command.clone()));
        }
    }

    let rules = rules(makefile);
    assert!(rules.contains_key("ci"), "the Makefile has no ci target");
    let mut out = Vec::new();
    walk("ci", &rules, &mut Vec::new(), &mut out);
    assert!(!out.is_empty(), "make ci runs nothing");
    out
}

/// One step of the workflow that has a `run:` block.
struct Step {
    place: String,
    lines: Vec<String>,
    /// Why a green run does not prove this step's commands passed, if anything.
    doubt: Option<String>,
}

/// A job or a step that can be skipped, or that can fail and leave the run green.
fn doubt(node: &Value) -> Option<&'static str> {
    if !node["if"].is_null() {
        return Some("has an `if`, so it can be skipped");
    }
    match &node["continue-on-error"] {
        Value::Null | Value::Bool(false) => None,
        _ => Some("has `continue-on-error`, so its failure does not fail the run"),
    }
}

fn workflow_steps(workflow: &Value) -> Vec<Step> {
    let jobs = workflow["jobs"]
        .as_mapping()
        .expect("the workflow has jobs");
    let mut out = Vec::new();
    for (id, job) in jobs {
        let id = id.as_str().expect("a job id is a string");
        // A job that calls a reusable workflow has no steps of its own.
        let Some(steps) = job["steps"].as_sequence() else {
            continue;
        };
        for (index, step) in steps.iter().enumerate() {
            let Some(run) = step["run"].as_str() else {
                continue;
            };
            let name = step["name"]
                .as_str()
                .map_or_else(|| format!("step {}", index + 1), |n| format!("`{n}`"));
            out.push(Step {
                place: format!("{name} in job `{id}`"),
                lines: run
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                    .map(str::to_string)
                    .collect(),
                doubt: doubt(step)
                    .map(str::to_string)
                    .or_else(|| doubt(job).map(|why| format!("is in a job that {why}"))),
            });
        }
    }
    out
}

/// The commands of `make ci` that no step of the workflow can be relied on to run, each with
/// the reason. A step counts when it runs the command word for word, cannot be skipped, fails
/// the run when it fails, and runs nothing that is not itself a command of the gate: a line of
/// shell around a command can decide whether the command runs at all.
fn not_run_by_the_workflow(makefile: &str, workflow: &Value) -> Vec<String> {
    let gate = gate_commands(makefile);
    let objection = |step: &Step| -> Option<String> {
        if let Some(why) = &step.doubt {
            return Some(format!("{} {why}", step.place));
        }
        step.lines
            .iter()
            .find(|line| !gate.iter().any(|(_, command)| command == *line))
            .map(|line| format!("{} also runs `{line}`", step.place))
    };
    let mut out = Vec::new();
    for (target, command) in &gate {
        let objections: Vec<Option<String>> = workflow_steps(workflow)
            .iter()
            .filter(|step| step.lines.contains(command))
            .map(objection)
            .collect();
        if objections.iter().any(Option::is_none) {
            continue;
        }
        let why = if objections.is_empty() {
            "no step runs it".to_string()
        } else {
            objections
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("; ")
        };
        out.push(format!("make {target}: {command}  ({why})"));
    }
    out
}

/// The commands of `make ci` that build the workspace and may rewrite `Cargo.lock` on the
/// way. The command is found by its words, so a variable set in front of it changes nothing.
/// `cargo fmt` resolves nothing. `cargo xtask` is an alias this cannot see through; it runs
/// beside a clippy and a test that are held to `--locked`.
fn without_locked(makefile: &str) -> Vec<String> {
    const RESOLVING: [&str; 7] = ["bench", "build", "check", "clippy", "doc", "run", "test"];
    gate_commands(makefile)
        .into_iter()
        .map(|(_, command)| command)
        .filter(|command| {
            let words: Vec<&str> = command.split_whitespace().collect();
            let Some(cargo) = words.iter().position(|word| *word == "cargo") else {
                return false;
            };
            let mut after = words[cargo + 1..]
                .iter()
                .skip_while(|word| word.starts_with('+'));
            let resolves = after
                .next()
                .is_some_and(|subcommand| RESOLVING.contains(subcommand));
            // After a bare `--` the words go to the tool cargo runs, not to cargo.
            let locked = words[cargo..]
                .iter()
                .take_while(|word| **word != "--")
                .any(|word| *word == "--locked");
            resolves && !locked
        })
        .collect()
}

/// Why the workflow would no longer report `lint`, `check (ubuntu-latest)` and
/// `check (macos-latest)`, the three contexts branch protection waits for.
fn check_name_problems(workflow: &Value) -> Vec<String> {
    let jobs = &workflow["jobs"];
    let mut out = Vec::new();
    for id in ["lint", "check"] {
        if !jobs[id].is_mapping() {
            out.push(format!("there is no `{id}` job"));
        }
        if !jobs[id]["name"].is_null() {
            out.push(format!(
                "`{id}` has a name, so its check is no longer called `{id}`"
            ));
        }
    }
    if !jobs["lint"]["strategy"].is_null() {
        out.push("`lint` has a strategy, so its check is no longer called `lint`".to_string());
    }

    // GitHub names a matrix job after all the values of its combination, in order, so a
    // second key renames every check, and so can an `include` entry.
    let matrix = &jobs["check"]["strategy"]["matrix"];
    let keys: Vec<&str> = matrix
        .as_mapping()
        .map(|matrix| matrix.keys().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if keys != ["os"] {
        out.push(format!(
            "the matrix of `check` has the keys {keys:?}; with anything but `os` alone the \
             checks are no longer called `check (<os>)`"
        ));
    }
    let systems: Vec<&str> = matrix["os"]
        .as_sequence()
        .map(|systems| systems.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // The list may grow; a required system may not leave it, or its check never reports.
    for required in ["ubuntu-latest", "macos-latest"] {
        if !systems.contains(&required) {
            out.push(format!(
                "`check ({required})` is a required check and the matrix no longer produces it"
            ));
        }
    }
    if jobs["check"]["runs-on"].as_str() != Some("${{ matrix.os }}") {
        out.push(
            "`check` does not run on `${{ matrix.os }}`, so a check named after a system \
             may run on another"
                .to_string(),
        );
    }
    out
}

#[test]
fn every_command_of_make_ci_is_run_by_the_workflow_with_the_same_flags() {
    let missing = not_run_by_the_workflow(&read("Makefile"), &workflow());
    assert!(
        missing.is_empty(),
        "`make ci` runs these and .github/workflows/ci.yml does not, word for word and \
         unconditionally:\n  {}",
        missing.join("\n  ")
    );
}

#[test]
fn the_gate_checks_both_generated_outputs_and_the_lockfile() {
    let makefile = read("Makefile");
    let gate: Vec<String> = gate_commands(&makefile)
        .into_iter()
        .map(|(_, command)| command)
        .collect();
    for wanted in [
        "cargo xtask gen-catalog",
        "git diff --exit-code -- crates/catalog/src/generated.rs",
        "cargo xtask gen-coverage",
        "git diff --exit-code -- README.md docs/coverage.md",
    ] {
        assert!(
            gate.iter().any(|command| command == wanted),
            "make ci no longer runs `{wanted}`"
        );
    }
    let unlocked = without_locked(&makefile);
    assert!(
        unlocked.is_empty(),
        "these may rewrite Cargo.lock, so passing them says nothing about the committed one: \
         {unlocked:?}"
    );
}

#[test]
fn the_job_names_branch_protection_requires_are_still_produced() {
    let problems = check_name_problems(&workflow());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_push_to_main_is_never_cancelled_by_the_next_one() {
    let workflow = workflow();
    let concurrency = &workflow["concurrency"];

    // A literal `true` cancels a run on main that is still going when the next commit lands.
    let cancel = concurrency["cancel-in-progress"]
        .as_str()
        .expect("cancel-in-progress is an expression, not a constant");
    assert_eq!(cancel, "${{ github.event_name == 'pull_request' }}");

    // Runs that share a group still displace one another while queued, whatever
    // cancel-in-progress says, so outside a pull request the group has to be the commit.
    let group = concurrency["group"].as_str().expect("a group expression");
    assert_eq!(
        group,
        "ci-${{ github.event_name == 'pull_request' && github.ref || github.sha }}"
    );
}

/// The checks above, run on a Makefile and a workflow small enough to read whole. Each test
/// makes one change to the pair and expects the check that guards against it to say so.
mod on_a_small_pair {
    use super::{
        check_name_problems, gate_commands, not_run_by_the_workflow, without_locked, yaml,
    };

    const MAKEFILE: &str = "\
.PHONY: ci fmt test release

export PATH := $(HOME)/.cargo/bin:$(PATH)

# The gate.
ci: fmt test

fmt:
\tcargo fmt --all --check

test:
\tcargo test --workspace --locked

release:
\tcargo build --release
";

    const WORKFLOW: &str = "\
jobs:
  lint:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Format
        run: cargo fmt --all --check
  check:
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - name: Test
        run: cargo test --workspace --locked
";

    /// `text` with its one `from` replaced, so a test cannot pass because nothing changed.
    fn with(text: &str, from: &str, to: &str) -> String {
        assert_eq!(text.matches(from).count(), 1, "`{from}` occurs once");
        text.replace(from, to)
    }

    fn missing(makefile: &str, workflow: &str) -> Vec<String> {
        not_run_by_the_workflow(makefile, &yaml(workflow))
    }

    #[test]
    fn the_pair_agrees_before_any_change() {
        assert_eq!(
            gate_commands(MAKEFILE),
            [
                ("fmt".to_string(), "cargo fmt --all --check".to_string()),
                (
                    "test".to_string(),
                    "cargo test --workspace --locked".to_string()
                ),
            ]
        );
        assert_eq!(missing(MAKEFILE, WORKFLOW), Vec::<String>::new());
        assert_eq!(without_locked(MAKEFILE), Vec::<String>::new());
        assert_eq!(check_name_problems(&yaml(WORKFLOW)), Vec::<String>::new());
    }

    #[test]
    fn a_prerequisite_of_a_prerequisite_is_part_of_the_gate() {
        let makefile = with(MAKEFILE, "test:\n", "test: doctests\n")
            + "\ndoctests:\n\tcargo test --workspace --doc\n";
        assert_eq!(
            missing(&makefile, WORKFLOW),
            ["make doctests: cargo test --workspace --doc  (no step runs it)"]
        );
        assert_eq!(without_locked(&makefile), ["cargo test --workspace --doc"]);
    }

    #[test]
    fn the_recipe_of_ci_itself_is_part_of_the_gate() {
        let makefile = with(
            MAKEFILE,
            "ci: fmt test\n",
            "ci: fmt test\n\t@cargo doc --workspace --no-deps\n",
        );
        assert_eq!(
            missing(&makefile, WORKFLOW),
            ["make ci: cargo doc --workspace --no-deps  (no step runs it)"]
        );
    }

    #[test]
    fn every_rule_for_ci_is_read_not_only_the_first() {
        let makefile = MAKEFILE.to_string() + "\nci: release\n";
        assert_eq!(
            missing(&makefile, WORKFLOW),
            ["make release: cargo build --release  (no step runs it)"]
        );
    }

    #[test]
    fn a_rule_that_ci_does_not_reach_is_not_part_of_the_gate() {
        let makefile = MAKEFILE.to_string() + "\nci-fast: fmt release\n\tcargo check\n";
        assert_eq!(gate_commands(&makefile), gate_commands(MAKEFILE));
    }

    #[test]
    fn a_command_whose_failure_make_ignores_is_not_the_command_the_workflow_runs() {
        let makefile = with(MAKEFILE, "\tcargo test", "\t-cargo test");
        assert_eq!(
            missing(&makefile, WORKFLOW),
            ["make test: -cargo test --workspace --locked  (no step runs it)"]
        );
    }

    #[test]
    fn a_variable_in_front_of_the_command_does_not_excuse_it_from_locked() {
        let command = "NUTSH_KEYRING=0 cargo test --workspace";
        let makefile = with(MAKEFILE, "cargo test --workspace --locked", command);
        let workflow = with(WORKFLOW, "cargo test --workspace --locked", command);
        assert_eq!(missing(&makefile, &workflow), Vec::<String>::new());
        assert_eq!(without_locked(&makefile), [command]);
    }

    #[test]
    fn locked_after_a_bare_double_dash_is_not_cargos() {
        let makefile = with(
            MAKEFILE,
            "cargo test --workspace --locked",
            "cargo clippy --workspace -- -D warnings --locked",
        );
        assert_eq!(
            without_locked(&makefile),
            ["cargo clippy --workspace -- -D warnings --locked"]
        );
    }

    #[test]
    fn a_step_that_can_be_skipped_does_not_run_the_gate() {
        let workflow = with(
            WORKFLOW,
            "      - name: Test\n",
            "      - name: Test\n        if: false\n",
        );
        assert_eq!(
            missing(MAKEFILE, &workflow),
            ["make test: cargo test --workspace --locked  \
              (`Test` in job `check` has an `if`, so it can be skipped)"]
        );
    }

    #[test]
    fn a_step_that_may_fail_does_not_run_the_gate() {
        let workflow = with(
            WORKFLOW,
            "      - name: Test\n",
            "      - name: Test\n        continue-on-error: true\n",
        );
        assert_eq!(
            missing(MAKEFILE, &workflow),
            ["make test: cargo test --workspace --locked  \
              (`Test` in job `check` has `continue-on-error`, so its failure does not fail \
              the run)"]
        );
    }

    #[test]
    fn a_job_that_can_be_skipped_does_not_run_the_gate() {
        let workflow = with(
            WORKFLOW,
            "  check:\n",
            "  check:\n    if: github.event_name == 'workflow_dispatch'\n",
        );
        assert_eq!(
            missing(MAKEFILE, &workflow),
            ["make test: cargo test --workspace --locked  \
              (`Test` in job `check` is in a job that has an `if`, so it can be skipped)"]
        );
    }

    #[test]
    fn a_command_inside_other_shell_does_not_run_the_gate() {
        let workflow = with(
            WORKFLOW,
            "        run: cargo test --workspace --locked\n",
            "        run: |\n          if false; then\n            cargo test --workspace --locked\n          fi\n",
        );
        assert_eq!(
            missing(MAKEFILE, &workflow),
            ["make test: cargo test --workspace --locked  \
              (`Test` in job `check` also runs `if false; then`)"]
        );
    }

    #[test]
    fn a_conditional_copy_of_a_step_is_allowed_beside_the_real_one() {
        let workflow = WORKFLOW.to_string()
            + "      - name: Test again\n        if: runner.os == 'Linux'\n        \
               run: cargo test --workspace --locked\n";
        assert_eq!(missing(MAKEFILE, &workflow), Vec::<String>::new());
    }

    #[test]
    fn a_second_matrix_key_renames_the_required_checks() {
        let workflow = with(
            WORKFLOW,
            "        os: [ubuntu-latest, macos-latest]\n",
            "        os: [ubuntu-latest, macos-latest]\n        toolchain: [pinned]\n",
        );
        let problems = check_name_problems(&yaml(&workflow));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains(r#"["os", "toolchain"]"#),
            "{problems:?}"
        );
    }

    #[test]
    fn a_third_system_joins_the_os_list_without_renaming_anything() {
        let workflow = with(
            WORKFLOW,
            "[ubuntu-latest, macos-latest]",
            "[ubuntu-latest, macos-latest, windows-latest]",
        );
        assert_eq!(check_name_problems(&yaml(&workflow)), Vec::<String>::new());
    }

    #[test]
    fn a_required_system_cannot_leave_the_matrix() {
        let workflow = with(WORKFLOW, "[ubuntu-latest, macos-latest]", "[ubuntu-latest]");
        assert_eq!(
            check_name_problems(&yaml(&workflow)),
            ["`check (macos-latest)` is a required check and the matrix no longer produces it"]
        );
    }
}
