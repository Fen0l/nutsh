//! Several Prism Centrals in one table: `:ctx lab dr` joins `dr` beside `lab`, every top-level
//! table lists both with a CONTEXT column, a row acts against its own Prism Central, and a
//! credential refused by one of them ends that one alone.

mod common;

use futures::future::BoxFuture;
use nutsh_core::contexts::{ConnectRequest, Connected, ContextRow, Contexts};
use nutsh_core::journal::JournalOutcome;
use nutsh_core::session::Scope;
use nutsh_mockpc::MockPc;
use nutsh_prism::Profile;
use nutsh_tui::app::{Config, Mode};
use nutsh_tui::{App, Key};

/// Two named contexts, each a mock, connected with the stored password. A name in `readonly`
/// connects as a read-only context.
struct TwoPcs {
    rows: Vec<(String, Profile)>,
    readonly: Vec<String>,
}

impl Contexts for TwoPcs {
    fn list(&self) -> anyhow::Result<Vec<ContextRow>> {
        Ok(self
            .rows
            .iter()
            .enumerate()
            .map(|(i, (name, p))| ContextRow {
                name: name.clone(),
                host: p.host.clone(),
                port: p.port,
                username: p.username.clone(),
                cluster: None,
                readonly: false,
                insecure: false,
                current: i == 0,
                has_password: true,
            })
            .collect())
    }
    fn connect(&self, req: ConnectRequest) -> BoxFuture<'static, anyhow::Result<Connected>> {
        let ConnectRequest::Stored { name } = req else {
            return Box::pin(async { anyhow::bail!("this test connects stored contexts only") });
        };
        let profile = self
            .rows
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, p)| p.clone());
        let readonly = self.readonly.contains(&name);
        Box::pin(async move {
            let profile = profile.ok_or_else(|| anyhow::anyhow!("no context named {name}"))?;
            let session = nutsh_core::session::connect(
                &profile,
                "secret",
                Scope {
                    context: Some(name),
                    readonly,
                    ..Scope::default()
                },
                None,
            )
            .await?;
            Ok(Connected {
                session,
                warnings: Vec::new(),
                cache_dir: None,
                restored: None,
            })
        })
    }
    fn remove(&self, _name: &str) -> anyhow::Result<Vec<String>> {
        anyhow::bail!("not in this test")
    }
}

/// An app on `lab`'s VM table, with `dr` one `:ctx lab dr` away.
async fn lab_with_dr(lab: &MockPc, dr: &MockPc) -> App {
    lab_with(lab, dr, common::config(), &[]).await
}

/// [`lab_with_dr`] under `config`'s guardrails, with every context named in `readonly`
/// joining read-only.
async fn lab_with(lab: &MockPc, dr: &MockPc, config: Config, readonly: &[&str]) -> App {
    let session = nutsh_core::session::connect(
        &common::profile(lab),
        "secret",
        Scope {
            context: Some("lab".into()),
            ..Scope::default()
        },
        None,
    )
    .await
    .unwrap();
    let contexts = TwoPcs {
        rows: vec![
            ("lab".to_string(), common::profile(lab)),
            ("dr".to_string(), common::profile(dr)),
        ],
        readonly: readonly.iter().map(|n| (*n).to_string()).collect(),
    };
    let mut app = App::open(session, Box::new(contexts), "vm", config).unwrap();
    common::settle(&mut app).await;
    common::settle_names(&mut app).await;
    common::settle_stats(&mut app).await;
    app
}

fn command(app: &mut App, line: &str) {
    app.handle(Key::Char(':'));
    for c in line.chars() {
        app.handle(Key::Char(c));
    }
    app.handle(Key::Enter);
}

async fn join_dr(app: &mut App) {
    command(app, "ctx lab dr");
    tokio::time::timeout(std::time::Duration::from_secs(10), app.await_connect())
        .await
        .expect("dr connects");
    assert_eq!(app.peers_for_test(), ["dr"]);
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_peers_once())
        .await
        .expect("dr's VM list lands");
}

fn presentations(pc: &MockPc) -> usize {
    pc.requests().iter().filter(|r| r.authenticates()).count()
}

/// `:ctx lab dr` keeps `lab` as the session and lists `dr` beside it: one table, a CONTEXT
/// column, both counted, the header naming both. `:ctx lab` alone drops it again.
#[tokio::test]
async fn ctx_with_two_names_lists_both_prism_centrals_in_one_table() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    assert!(!app.snapshot(120, 24).unwrap().contains("CONTEXT"));

    join_dr(&mut app).await;
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("Virtual Machines [6]"), "{frame}");
    assert!(frame.contains("CONTEXT"), "{frame}");
    assert!(
        frame
            .lines()
            .any(|l| l.contains("web-01") && l.contains("lab"))
            && frame
                .lines()
                .any(|l| l.contains("web-01") && l.contains("dr")),
        "each row says where it is from: {frame}"
    );
    assert!(frame.contains("Context:    lab +dr"), "{frame}");
    let settings = common::settings(&lab);
    settings.bind(|| insta::assert_snapshot!("two_prism_centrals", frame.clone()));

    // `/dr` keeps one Prism Central's rows, the way `/` narrows on a name.
    app.handle(Key::Char('/'));
    for c in "dr".chars() {
        app.handle(Key::Char(c));
    }
    app.handle(Key::Enter);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("Virtual Machines [3 of 6] /dr"), "{frame}");
    app.handle(Key::Char('/'));
    app.handle(Key::Esc);

    command(&mut app, "ctx lab");
    assert!(app.peers_for_test().is_empty());
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("Virtual Machines [3]"), "{frame}");
    assert!(!frame.contains("CONTEXT"), "{frame}");
}

/// The rule the whole feature rests on: a 401 on one Prism Central is terminal for that one
/// and only that one. `dr` keeps the rows it had and stops asking; `lab` never notices.
#[tokio::test]
async fn a_refused_credential_on_one_peer_ends_that_peer_alone() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    let lab_presented = presentations(&lab);
    let dr_presented = presentations(&dr);

    // The password stops opening a session on dr; the next request to renew learns it.
    dr.expire_session();
    dr.refuse_credential();
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_peers_once())
        .await
        .expect("dr's cycle ends");

    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame.contains("Virtual Machines [6]"),
        "dr's rows stay drawn: {frame}"
    );
    assert_eq!(
        presentations(&dr),
        dr_presented + 1,
        "one presentation on renewal, refused, and never another"
    );
    assert_eq!(
        presentations(&lab),
        lab_presented,
        "lab was never asked again"
    );

    // Another refresh: lab answers, dr is not asked at all.
    let dr_requests = dr.requests().len();
    let lab_requests = lab.requests().len();
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    assert!(lab.requests().len() > lab_requests, "lab keeps polling");
    assert_eq!(dr.requests().len(), dr_requests, "dr is latched");
    assert_eq!(app.peers_for_test(), ["dr"], "still joined, just stopped");
}

/// An action on a row that came from `dr` goes to `dr`, the confirm says so, and the journal
/// records the context it ran in.
#[tokio::test]
async fn an_action_on_a_peer_row_goes_to_that_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    // The primary's three rows come first; the fourth is dr's web-01.
    for _ in 0..3 {
        app.handle(Key::Char('j'));
    }
    let frame = app.snapshot(120, 24).unwrap();
    let row = frame
        .lines()
        .find(|l| l.contains("▌ web-01"))
        .unwrap_or_else(|| panic!("{frame}"));
    assert!(row.contains("dr"), "the cursor is on dr's row: {row}");

    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("web-01 on dr? [y/N]"), "{frame}");
    app.handle(Key::Char('y'));
    let lab_tasks = lab.requests_to("/config/tasks").len();
    common::settle_acted(&mut app).await;
    assert_eq!(dr.requests_to("/$actions/power-off").len(), 1, "dr got it");
    assert_eq!(
        lab.requests_to("/$actions/power-off").len(),
        0,
        "lab did not"
    );
    // The task the action returned is dr's: the watch reads it there, and nothing of lab's
    // is asked or marked failed for it.
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_entity_once())
        .await
        .expect("the watch reads the task");
    assert!(
        dr.requests()
            .iter()
            .any(|r| r.method == "GET" && r.path.contains("/config/tasks/")),
        "dr is polled for its task"
    );
    assert_eq!(
        lab.requests_to("/config/tasks").len(),
        lab_tasks,
        "lab is not asked about dr's task"
    );
    let live = app.live.as_ref().unwrap();
    for (key, table) in live.store.tables() {
        assert!(
            table.error.is_none(),
            "{} on {:?} carries an error: {:?}",
            key.kind.id,
            key.context,
            table.error
        );
    }

    command(&mut app, "journal");
    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame
            .lines()
            .any(|l| l.contains("power-off") && l.contains("dr")),
        "the journal names the context: {frame}"
    );
}

/// The Contexts screen joins and drops with `space`: the row reads `+` while joined, the
/// session's own row refuses, and the table behind it merges and unmerges accordingly.
#[tokio::test]
async fn space_on_the_contexts_screen_joins_and_drops_a_peer() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;

    command(&mut app, "ctx");
    assert_eq!(app.mode, Mode::Contexts);
    app.handle(Key::Char(' '));
    assert_eq!(
        app.screen.message.as_deref(),
        Some("lab is the session"),
        "the session's own row cannot be a peer"
    );
    app.handle(Key::Char('j'));
    app.handle(Key::Char(' '));
    tokio::time::timeout(std::time::Duration::from_secs(10), app.await_connect())
        .await
        .expect("dr connects");
    assert_eq!(app.peers_for_test(), ["dr"]);
    let frame = app.snapshot(120, 20).unwrap();
    assert!(
        frame
            .lines()
            .any(|l| l.contains(" dr ") && l.contains("[x]")),
        "the joined row is ticked: {frame}"
    );
    assert!(
        frame
            .lines()
            .any(|l| l.contains(" lab ") && l.contains("session")),
        "the session's row says so: {frame}"
    );

    app.handle(Key::Esc);
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_peers_once())
        .await
        .expect("dr's rows land");
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [6]")
    );

    command(&mut app, "ctx");
    app.handle(Key::Char('j'));
    app.handle(Key::Char(' '));
    assert!(app.peers_for_test().is_empty(), "space again drops it");
    assert_eq!(app.screen.message.as_deref(), Some("dr dropped"));
    app.handle(Key::Esc);
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [3]")
    );
}

/// A name that is not a context, or a name given twice: `-c lab,typo` reports and goes on,
/// `:ctx lab dr dr` joins dr once and presents its credential once.
#[tokio::test]
async fn a_peer_that_cannot_be_joined_says_so_without_waiting() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        app.join(&["typo".to_string()]),
    )
    .await
    .expect("nothing to wait for");
    assert_eq!(app.status.as_deref(), Some("no context named typo"));
    assert!(app.peers_for_test().is_empty());

    command(&mut app, "ctx lab dr dr");
    tokio::time::timeout(std::time::Duration::from_secs(10), app.await_connect())
        .await
        .expect("dr connects");
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_peers_once())
        .await
        .expect("dr's rows land");
    assert_eq!(app.peers_for_test(), ["dr"]);
    assert_eq!(presentations(&dr), 1, "one credential on the wire");
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [6]")
    );
}

/// A peer dropped and joined again lists its rows again: the view forgot the subscription
/// that died with it.
#[tokio::test]
async fn a_dropped_peer_joins_again_with_its_rows() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    command(&mut app, "ctx lab");
    assert!(app.peers_for_test().is_empty());
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [3]")
    );
    join_dr(&mut app).await;
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [6]")
    );
}

/// A mark on a peer's row is drawn on that row and no other, though lab holds a VM with the
/// same extId.
#[tokio::test]
async fn a_mark_on_a_peer_row_is_drawn_on_that_row() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    for _ in 0..3 {
        app.handle(Key::Char('j'));
    }
    app.handle(Key::Char(' '));
    let frame = app.snapshot(120, 24).unwrap();
    let marked: Vec<&str> = frame.lines().filter(|l| l.contains("* web-01")).collect();
    assert_eq!(marked.len(), 1, "one row is marked: {frame}");
    assert!(marked[0].contains(" dr "), "dr's row: {}", marked[0]);
}

/// `⏎` on a peer's row lists its children from that Prism Central, under a view that says
/// so, and `esc` comes back to the merged table.
#[tokio::test]
async fn drilling_into_a_peer_row_lists_its_children_from_that_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    for _ in 0..3 {
        app.handle(Key::Char('j'));
    }
    let lab_disks = lab.requests_to("/disks").len();
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    for c in "disk".chars() {
        app.handle(Key::Char(c));
    }
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table);
    {
        let view = app.view().unwrap();
        assert_eq!(view.key.kind.id, "vmm.ahv.config.Disk");
        assert_eq!(view.key.context.as_deref(), Some("dr"));
        assert_eq!(
            view.key.parents,
            vec!["3d0c4a2e-1b8f-4c1a-9e2f-000000000001".to_string()]
        );
    }
    common::settle(&mut app).await;
    assert!(!dr.requests_to("/disks").is_empty(), "dr lists the disks");
    assert_eq!(
        lab.requests_to("/disks").len(),
        lab_disks,
        "lab is not asked for dr's disks"
    );
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("› web-01 › Disks"), "{frame}");
    app.handle(Key::Esc);
    assert!(
        app.snapshot(120, 24)
            .unwrap()
            .contains("Virtual Machines [6]"),
        "back on the merged table"
    );
}

/// The journal as `(context, name, action)` of every entry `outcome` picks.
fn journalled(
    app: &App,
    outcome: impl Fn(&JournalOutcome) -> bool,
) -> Vec<(String, String, &'static str)> {
    app.journal_for_test()
        .into_iter()
        .filter(|e| outcome(&e.outcome))
        .map(|e| (e.context, e.name, e.action))
        .collect()
}

fn started(o: &JournalOutcome) -> bool {
    !matches!(o, JournalOutcome::Denied(_))
}

fn denied(o: &JournalOutcome) -> bool {
    matches!(o, JournalOutcome::Denied(_))
}

fn type_str(app: &mut App, text: &str) {
    for c in text.chars() {
        app.handle(Key::Char(c));
    }
}

/// The cursor on dr's `web-01`, the fourth row of the merged table.
fn onto_drs_web_01(app: &mut App) {
    for _ in 0..3 {
        app.handle(Key::Char('j'));
    }
    assert_eq!(
        app.selected_ext_id().as_deref(),
        Some("dr\t3d0c4a2e-1b8f-4c1a-9e2f-000000000001")
    );
}

/// An action runs on the marks, so the marks are what it is judged by. A row marked on a
/// read-only context refuses the action wherever the cursor has gone since, and the journal
/// says so under that context.
#[tokio::test]
async fn a_mark_on_a_read_only_peer_refuses_the_action_wherever_the_cursor_is() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with(&lab, &dr, common::config(), &["dr"]).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char(' '));
    for _ in 0..4 {
        app.handle(Key::Char('k'));
    }
    assert_eq!(
        app.selected_ext_id().as_deref(),
        Some("3d0c4a2e-1b8f-4c1a-9e2f-000000000001"),
        "the cursor is on lab's row, which is writable"
    );
    assert_eq!(app.marks().len(), 1);

    app.handle(Key::Char('p'));
    assert_eq!(app.status.as_deref(), Some("read-only session"));
    assert_eq!(journalled(&app, started), [], "nothing was planned for dr");
    assert_eq!(
        journalled(&app, denied),
        [("dr".to_string(), "web-01".to_string(), "power-on")]
    );
    assert_eq!(app.marks().len(), 1, "a refusal keeps the selection");
}

/// Marks across two contexts are judged context by context, and one refusal refuses the lot:
/// a rule that denies on dr is not answered by the cursor sitting on lab, and no half of the
/// bulk goes out.
#[tokio::test]
async fn one_refusing_context_among_the_marks_refuses_the_whole_action() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\ncontexts = [\"dr\"]\ndeny = true\nreason = \"dr is hands off\"\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    app.handle(Key::Char(' ')); // lab's web-01
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    app.handle(Key::Char(' ')); // dr's web-01
    for _ in 0..4 {
        app.handle(Key::Char('k'));
    }
    assert_eq!(app.marks().len(), 2);

    app.handle(Key::Char('p'));
    assert_eq!(
        app.status.as_deref(),
        Some("dr: denied: dr is hands off"),
        "with rows of two contexts the refusal names the one that refused"
    );
    assert_eq!(
        journalled(&app, started),
        [],
        "lab's half did not go either"
    );
    assert_eq!(
        journalled(&app, denied),
        [
            ("lab".to_string(), "web-01".to_string(), "power-on"),
            ("dr".to_string(), "web-01".to_string(), "power-on"),
        ]
    );
}

/// The confirm a rule asks for is the row's context's, not the session's: `contexts = ["dr"]`
/// raises the floor on dr's rows and leaves lab's alone.
#[tokio::test]
async fn a_confirm_rule_for_a_peer_context_is_asked_on_its_rows() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\ncontexts = [\"dr\"]\nactions = [\"power-on\"]\nconfirm = \"yes\"\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;

    app.handle(Key::Char('p'));
    assert_eq!(app.mode, Mode::Table, "lab's row runs without asking");
    common::settle_acted(&mut app).await;
    assert_eq!(lab.requests_to("/$actions/power-on").len(), 1);

    onto_drs_web_01(&mut app);
    app.handle(Key::Char('p'));
    assert_eq!(app.mode, Mode::Confirm, "dr's row asks: {:?}", app.status);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("web-01 on dr? [y/N]"), "{frame}");
    assert_eq!(
        journalled(&app, started),
        [("lab".to_string(), "web-01".to_string(), "power-on")],
        "nothing is planned for dr before the answer"
    );
}

/// A rule that denies on the session's context says nothing about a peer's row. The action
/// goes on to its confirm and runs there.
#[tokio::test]
async fn a_rule_denying_on_the_session_does_not_swallow_an_action_on_a_peer_row() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\ncontexts = [\"lab\"]\nactions = [\"power-off\"]\ndeny = true\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    app.handle(Key::Char('y'));
    common::settle_acted(&mut app).await;
    assert_eq!(dr.requests_to("/$actions/power-off").len(), 1, "dr got it");
    assert_eq!(lab.requests_to("/$actions/power-off").len(), 0);
}

/// The refusal is asked once more at the send, of each row's own context: what was allowed
/// when the confirm opened and is refused by the time it is answered is not sent.
#[tokio::test]
async fn a_peer_that_turns_read_only_under_the_confirm_is_not_sent_to() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm);
    app.live.as_mut().unwrap().peers[0].session.readonly = true;
    app.handle(Key::Char('y'));
    assert_eq!(app.mode, Mode::Table);
    assert_eq!(app.status.as_deref(), Some("read-only session"));
    assert_eq!(journalled(&app, started), [], "nothing was planned");
    assert_eq!(
        journalled(&app, denied),
        [("dr".to_string(), "web-01".to_string(), "power-off")]
    );
}

/// A refusal on a row of a joined context is journalled under that context: it is that Prism
/// Central the attempt was for.
#[tokio::test]
async fn a_refusal_on_a_peer_row_is_journalled_under_that_context() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with(&lab, &dr, common::config(), &["dr"]).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('p'));
    assert_eq!(app.status.as_deref(), Some("read-only session"));
    assert_eq!(
        journalled(&app, denied),
        [("dr".to_string(), "web-01".to_string(), "power-on")]
    );
    command(&mut app, "journal");
    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame
            .lines()
            .any(|l| l.contains("power-on") && l.contains("dr") && l.contains("read-only")),
        "{frame}"
    );
}

/// An action with a form on a row of a joined context: the form is checked against that row,
/// and the body goes to that Prism Central.
#[tokio::test]
async fn a_form_action_on_a_peer_row_goes_to_that_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('C'));
    assert_eq!(app.mode, Mode::Fields, "clone asks for a body");
    type_str(&mut app, "web-01-copy");
    app.handle(Key::Enter);
    let error = app.form.as_ref().and_then(|f| f.error.clone());
    assert_eq!(error, None, "the form was accepted");
    assert_eq!(app.mode, Mode::Table, "nothing asks for a confirm here");
    common::settle_acted(&mut app).await;
    let sent = dr.requests_to("/$actions/clone");
    assert_eq!(sent.len(), 1, "dr got it");
    assert!(
        sent[0]
            .path
            .contains("/vms/3d0c4a2e-1b8f-4c1a-9e2f-000000000001/"),
        "for the row it was started on: {}",
        sent[0].path
    );
    assert_eq!(sent[0].body.as_ref().unwrap()["name"], "web-01-copy");
    assert_eq!(lab.requests_to("/$actions/clone").len(), 0, "lab did not");
}

/// The action keeps the table and the rows it was started on, and every later step is judged
/// by those. A table that reorders under an open form moves the cursor onto another row, and
/// that row's context has no say in an action that was never about it.
#[tokio::test]
async fn an_action_is_judged_by_the_row_it_was_started_on_not_the_cursor() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\ncontexts = [\"lab\"]\nactions = [\"clone\"]\ndeny = true\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('C'));
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    // What a poll that reordered the rows would leave: the cursor's index on lab's row.
    app.live.as_mut().unwrap().table_mut().unwrap().selected = 0;
    type_str(&mut app, "web-01-copy");
    app.handle(Key::Enter);
    assert_ne!(
        app.status.as_deref(),
        Some("denied by a guardrail"),
        "lab's rule is not dr's"
    );
    assert_eq!(app.mode, Mode::Table, "nothing asks for a confirm here");
    common::settle_acted(&mut app).await;
    assert_eq!(dr.requests_to("/$actions/clone").len(), 1, "dr got it");
    assert_eq!(lab.requests_to("/$actions/clone").len(), 0);
}

/// A table drilled into from a peer's row is that peer's all the way down: its rows carry bare
/// ids, and it is the view's context that says whose they are. An action there is confirmed,
/// sent and journalled against that Prism Central, though lab holds a disk with the same id.
#[tokio::test]
async fn an_action_in_a_table_drilled_from_a_peer_row_goes_to_that_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Enter);
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    assert_eq!(app.view().unwrap().key.context.as_deref(), Some("dr"));
    common::settle(&mut app).await;
    let disk = app.selected_ext_id().expect("dr's web-01 has a disk");
    assert!(!disk.contains('\t'), "a child row's id is bare: {disk}");

    // The confirm names the Prism Central the row is on.
    app.handle(Key::Char('a'));
    type_str(&mut app, "delete");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains(" on dr"), "{frame}");
    app.handle(Key::Esc);

    app.handle(Key::Char('a'));
    type_str(&mut app, "enable-hydration");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table, "{:?}", app.status);
    let attempts = app.journal_for_test();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].context, "dr");
    assert_eq!(attempts[0].action, "enable-hydration");
    common::settle_acted(&mut app).await;
    let mutating = |pc: &MockPc| {
        pc.requests()
            .into_iter()
            .filter(|r| r.method != "GET" && r.path.contains("/disks/"))
            .count()
    };
    assert_eq!(mutating(&dr), 1, "dr got it");
    assert_eq!(mutating(&lab), 0, "lab did not");
}

/// A view drilled into from a peer's row outlives the peer, with the rows it had. An action
/// there has no Prism Central left to go to, and the session's own is not a substitute: it
/// holds a disk with the same id.
#[tokio::test]
async fn an_action_on_a_row_of_a_dropped_peer_is_refused_not_sent_to_the_session() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Enter);
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    common::settle(&mut app).await;
    command(&mut app, "ctx lab");
    assert!(app.peers_for_test().is_empty());
    assert_eq!(
        app.view().unwrap().key.context.as_deref(),
        Some("dr"),
        "the view is still dr's"
    );
    assert!(app.selected_ext_id().is_some(), "and still has its rows");

    app.handle(Key::Char('a'));
    type_str(&mut app, "enable-hydration");
    app.handle(Key::Enter);
    assert_eq!(app.status.as_deref(), Some("dr is no longer joined"));
    assert_eq!(journalled(&app, started), [], "nothing was planned");
    assert_eq!(journalled(&app, denied).len(), 1);
    assert_eq!(journalled(&app, denied)[0].0, "dr");
}

const WEB_01: &str = "3d0c4a2e-1b8f-4c1a-9e2f-000000000001";
const WEB_02: &str = "3d0c4a2e-1b8f-4c1a-9e2f-000000000002";

/// Every request `pc` received that could change something, as `METHOD path`.
fn writes(pc: &MockPc) -> Vec<String> {
    pc.requests()
        .into_iter()
        .filter(|r| r.method != "GET" && !r.path.contains("session") && !r.path.contains("login"))
        .map(|r| format!("{} {}", r.method, r.path))
        .collect()
}

/// `name` out of the open `a` menu: typed, then walked to, since a term can match several.
fn choose(app: &mut App, name: &str) {
    assert_eq!(app.mode, Mode::Menu, "{:?}", app.status);
    type_str(app, name);
    for _ in 0..40 {
        if app.menu_selected_action() == Some(name) {
            break;
        }
        app.handle(Key::Down);
    }
    assert_eq!(app.menu_selected_action(), Some(name));
    app.handle(Key::Enter);
}

/// `name` out of the open `⏎` picker's actions group.
fn pick(app: &mut App, name: &str) {
    assert_eq!(app.mode, Mode::Picker, "{:?}", app.status);
    let on_it = |app: &App| {
        matches!(
            app.picker.as_ref().and_then(|p| p.current()),
            Some(nutsh_tui::picker::Entry::Act { action, .. }) if action.name == name
        )
    };
    for _ in 0..80 {
        if on_it(app) {
            break;
        }
        app.handle(Key::Down);
    }
    assert!(on_it(app), "the picker offers {name}");
    app.handle(Key::Enter);
}

/// The VM table of `context` - `None` is the session's own - as a list cycle that answered
/// with `each` of its rows, less the ones `each` drops, would leave it.
fn relist_in(
    app: &mut App,
    context: Option<&str>,
    each: impl Fn(&nutsh_prism::Entity) -> Option<nutsh_prism::Entity>,
) {
    let live = app.live.as_mut().unwrap();
    let key = nutsh_core::store::TableKey::top(nutsh_catalog::kind("vmm.ahv.config.Vm").unwrap());
    let key = match context {
        Some(name) => key.in_context(std::sync::Arc::from(name)),
        None => key,
    };
    let table = live.store.table(&key);
    let generation = table.generation + 1000;
    let entities: Vec<_> = table.rows.values().filter_map(each).collect();
    let total = Some(entities.len() as u64);
    live.store.apply(
        &key,
        nutsh_core::store::Update::Page {
            generation,
            entities,
            total,
        },
    );
    live.store
        .apply(&key, nutsh_core::store::Update::Complete { generation });
}

/// The session's own VM table as a list cycle that kept only the rows `keep` accepts would
/// leave it: how a row leaves a table under an open pane, picker or confirm.
fn relist(app: &mut App, keep: impl Fn(&str) -> bool) {
    relist_in(app, None, |e| keep(&e.ext_id).then(|| e.clone()));
}

/// `id` on `context` under another name, as the next list cycle would bring it.
fn rename(app: &mut App, context: Option<&str>, id: &str, name: &str) {
    relist_in(app, context, |e| {
        let mut e = e.clone();
        if e.ext_id == id {
            e.name = name.to_string();
            e.raw["name"] = name.into();
        }
        Some(e)
    });
}

/// Marks on lab's `web-01` and dr's `web-01`, the cursor back at the top.
fn mark_a_web_01_on_each(app: &mut App) {
    app.handle(Key::Char(' ')); // lab's web-01
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    app.handle(Key::Char(' ')); // dr's web-01
    for _ in 0..4 {
        app.handle(Key::Char('k'));
    }
    assert_eq!(
        app.marks(),
        [WEB_01.to_string(), format!("dr\t{WEB_01}")],
        "one mark on each Prism Central"
    );
}

/// An action that makes something new has no row to say where it goes, so with a peer joined
/// it goes to the session's own Prism Central whichever row the cursor is on, and the form,
/// the status line and the journal each say so.
#[tokio::test]
async fn a_create_in_a_merged_table_goes_to_the_sessions_prism_central_and_says_so() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('a'));
    choose(&mut app, "create");
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    assert!(
        app.form.as_ref().unwrap().title.ends_with(" on lab"),
        "the form names the Prism Central it will create on: {}",
        app.form.as_ref().unwrap().title
    );
    let frame = app.snapshot(120, 30).unwrap();
    assert!(frame.contains(" on lab "), "{frame}");
    type_str(&mut app, "newvm");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table, "{:?}", app.status);
    assert_eq!(
        journalled(&app, started),
        [("lab".to_string(), "newvm".to_string(), "create")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab).len(),
        1,
        "lab got the POST: {:?}",
        writes(&lab)
    );
    assert!(writes(&lab)[0].starts_with("POST ") && writes(&lab)[0].ends_with("/config/vms"));
    assert_eq!(writes(&dr), [] as [String; 0], "dr got nothing");
    assert_eq!(
        app.status.as_deref(),
        Some("create newvm on lab: task started")
    );
}

/// A rule can put a confirm in front of a create, and that confirm names the Prism Central
/// too: there is no row in it to say so.
#[tokio::test]
async fn a_confirm_for_a_create_names_the_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\nactions = [\"create\"]\nconfirm = \"yes\"\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('a'));
    choose(&mut app, "create");
    type_str(&mut app, "newvm");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    assert!(
        app.confirm.as_ref().unwrap().prompt.contains(" on lab?"),
        "{}",
        app.confirm.as_ref().unwrap().prompt
    );
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains(" on lab? [y/N]"), "drawn whole: {frame}");
}

/// The detail pane's `a` acts on the row the pane is over: not on the marks, which were
/// gathered for something else, and which are still there afterwards.
#[tokio::test]
async fn an_action_from_the_detail_pane_runs_on_the_panes_row_not_the_marks() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    app.handle(Key::Char(' ')); // lab's web-01
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    assert_eq!(
        app.selected_ext_id(),
        Some(format!("dr\t{WEB_01}")),
        "the cursor is on dr's web-01"
    );
    app.handle(Key::Char('y'));
    assert_eq!(app.mode, Mode::Detail);
    app.handle(Key::Char('a'));
    let frame = app.snapshot(120, 30).unwrap();
    assert!(frame.contains("act on dr: web-01"), "{frame}");
    choose(&mut app, "power-on");
    assert_eq!(app.mode, Mode::Detail, "{:?}", app.status);
    assert_eq!(
        journalled(&app, |_| true),
        [("dr".to_string(), "web-01".to_string(), "power-on")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(writes(&dr).len(), 1, "dr got it: {:?}", writes(&dr));
    assert!(writes(&dr)[0].ends_with(&format!("/vms/{WEB_01}/$actions/power-on")));
    assert_eq!(
        writes(&lab),
        [] as [String; 0],
        "the marked row was not sent"
    );
    assert_eq!(app.marks(), [WEB_01.to_string()], "and the mark is kept");
}

/// The same from the other side: the pane's row is on a read-only Prism Central, and a
/// writable mark elsewhere does not answer for it.
#[tokio::test]
async fn an_action_from_the_detail_pane_is_judged_on_the_panes_row_not_the_marks() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with(&lab, &dr, common::config(), &["dr"]).await;
    join_dr(&mut app).await;
    app.handle(Key::Char(' ')); // lab's web-01
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    app.handle(Key::Char('y'));
    app.handle(Key::Char('a'));
    choose(&mut app, "power-on");
    assert_eq!(app.status.as_deref(), Some("read-only session"));
    assert_eq!(
        journalled(&app, |_| true),
        [("dr".to_string(), "web-01".to_string(), "power-on")],
        "refused, and under the pane's context"
    );
    assert!(denied(&app.journal_for_test()[0].outcome));
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// The table's cursor is an index, and a list cycle that drops the row above it moves it
/// onto another row. The pane is still over the row it was opened on, and so is its `a`.
#[tokio::test]
async fn an_action_from_the_detail_pane_follows_the_pane_when_the_table_moves_under_it() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char('j'));
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_02));
    app.handle(Key::Char('y'));
    relist(&mut app, |id| id != WEB_01);
    assert_ne!(
        app.selected_ext_id().as_deref(),
        Some(WEB_02),
        "the table's cursor is on another row now"
    );
    app.handle(Key::Char('a'));
    let frame = app.snapshot(120, 30).unwrap();
    assert!(frame.contains("act on web-02"), "{frame}");
    choose(&mut app, "power-on");
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_02}/$actions/power-on"
        )]
    );
    assert_eq!(app.status.as_deref(), Some("power-on web-02: task started"));
}

/// A pane whose row the store no longer has acts on nothing, and says why rather than acting
/// on whatever the table's cursor has landed on.
#[tokio::test]
async fn an_action_from_a_detail_pane_whose_row_is_gone_is_refused() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char('j'));
    app.handle(Key::Char('y'));
    relist(&mut app, |id| id != WEB_02);
    {
        let live = app.live.as_ref().unwrap();
        let key = app.detail.as_ref().unwrap().key.as_ref().unwrap();
        assert!(
            live.store.table(key).row(WEB_02).is_none(),
            "the row is gone"
        );
    }
    assert!(
        app.selected_ext_id().is_some(),
        "the table still has a cursor row"
    );
    app.handle(Key::Char('a'));
    assert_eq!(app.mode, Mode::Detail, "no menu over a row that is gone");
    assert_eq!(
        app.status.as_deref(),
        Some("the row this pane is over is gone")
    );
    assert_eq!(
        journalled(&app, |_| true),
        [],
        "nothing was planned, so nothing can be on its way"
    );
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
}

/// What "gone" means for a pane: the store can no longer produce the row. A pane whose own
/// read has landed still holds its document when the list drops the row, still shows it, and
/// still acts on it - on that row and no other - and the Prism Central answers for itself.
#[tokio::test]
async fn a_detail_pane_that_still_holds_its_document_acts_on_it() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char('j'));
    app.handle(Key::Char('y'));
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_entity_once())
        .await
        .expect("the pane's own read lands");
    relist(&mut app, |id| id != WEB_02);
    {
        let live = app.live.as_ref().unwrap();
        let key = app.detail.as_ref().unwrap().key.as_ref().unwrap();
        assert!(!live.store.table(key).rows.contains_key(WEB_02));
        assert!(
            live.store.table(key).row(WEB_02).is_some(),
            "the pane's own"
        );
    }
    app.handle(Key::Char('a'));
    choose(&mut app, "power-on");
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_02}/$actions/power-on"
        )]
    );
}

/// The `⏎` picker is opened over one row and names it, so an action chosen there runs on that
/// row whatever is marked.
#[tokio::test]
async fn an_action_from_the_picker_runs_on_the_pickers_row_not_the_marks() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    app.handle(Key::Char(' ')); // lab's web-01
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    assert_eq!(app.selected_ext_id(), Some(format!("dr\t{WEB_01}")));
    app.handle(Key::Enter);
    pick(&mut app, "power-on");
    assert_eq!(app.mode, Mode::Table, "{:?}", app.status);
    assert_eq!(
        journalled(&app, |_| true),
        [("dr".to_string(), "web-01".to_string(), "power-on")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(writes(&dr).len(), 1, "dr got it: {:?}", writes(&dr));
    assert_eq!(
        writes(&lab),
        [] as [String; 0],
        "the marked row was not sent"
    );
    assert_eq!(app.marks(), [WEB_01.to_string()], "and the mark is kept");
}

/// And whatever the table has done under the open picker: the row it was opened on, or
/// nothing at all once that row is gone.
#[tokio::test]
async fn an_action_from_the_picker_follows_its_row_when_the_table_moves_under_it() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char('j'));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    relist(&mut app, |id| id != WEB_01);
    assert_ne!(app.selected_ext_id().as_deref(), Some(WEB_02));
    pick(&mut app, "power-on");
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_02}/$actions/power-on"
        )]
    );

    // Opened on what is now the first row, which then leaves the table.
    app.handle(Key::Char('g'));
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_02));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    relist(&mut app, |id| id != WEB_02);
    assert!(
        app.selected_ext_id().is_some(),
        "another row is under the cursor"
    );
    pick(&mut app, "power-on");
    assert_eq!(
        app.status.as_deref(),
        Some("the row this action was started on is gone")
    );
    assert_eq!(
        journalled(&app, |_| true),
        [("lab".to_string(), "web-02".to_string(), "power-on")],
        "the first request and nothing since: nothing more was planned"
    );
    app.drain().await;
    assert_eq!(writes(&lab).len(), 1, "nothing more was sent");
}

/// A page pane draws the session's own table and nothing else, so that is the table its
/// cursor and its actions read: a joined context's rows for the same kind are in the store,
/// not on the pane, and cannot be acted on from it.
#[tokio::test]
async fn a_page_pane_cannot_act_on_a_joined_contexts_row_it_does_not_draw() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    command(&mut app, "compute & storage");
    assert!(app.page().is_some(), "{:?}", app.status);
    common::settle_page(&mut app).await;
    let key = app.page().unwrap().focused().unwrap().key.clone();
    assert_eq!(key.kind.id, "vmm.ahv.config.Vm");
    assert!(key.is_top(), "the pane shares the top table's key");
    // The session's own VM table empties; dr's rows for the kind stay in the store.
    relist(&mut app, |_| false);
    app.handle(Key::Char('g'));
    {
        let live = app.live.as_ref().unwrap();
        assert_eq!(live.store.table(&key).rows.len(), 0);
        assert!(
            live.merged(&key).rows.len() >= 3,
            "dr's rows are still held for the merged table"
        );
    }
    assert_eq!(app.selected_ext_id(), None, "the pane has no row");
    app.handle(Key::Char('a'));
    choose(&mut app, "power-on");
    assert_eq!(app.status.as_deref(), Some("no row selected"));
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);
    assert_eq!(journalled(&app, |_| true), []);
}

/// Marks on two writable Prism Centrals: each row goes to its own, once, and is journalled
/// under it.
#[tokio::test]
async fn a_bulk_across_two_contexts_sends_each_row_to_its_own_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('p'));
    assert_eq!(app.status.as_deref(), Some("2 actions started"));
    assert_eq!(
        journalled(&app, started),
        [
            ("lab".to_string(), "web-01".to_string(), "power-on"),
            ("dr".to_string(), "web-01".to_string(), "power-on"),
        ]
    );
    assert_eq!(journalled(&app, denied), []);
    common::settle_acted(&mut app).await;
    common::settle_acted(&mut app).await;
    let expected = [format!(
        "POST /api/vmm/v4.3/ahv/config/vms/{WEB_01}/$actions/power-on"
    )];
    assert_eq!(writes(&lab), expected);
    assert_eq!(writes(&dr), expected);
    assert!(app.marks().is_empty(), "the marks are spent");
}

/// Two rows called `web-01` on two Prism Centrals are two different machines. A confirm over
/// both says which is which beside each name, and the prompt above them is drawn whole.
#[tokio::test]
async fn a_confirm_over_marks_on_two_contexts_names_the_prism_central_of_each_row() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    let confirm = app.confirm.as_ref().unwrap();
    assert_eq!(confirm.names, ["on lab: web-01", "on dr: web-01"]);
    assert!(
        confirm.prompt.contains("2 Virtual Machines? [y/N]"),
        "the count is of rows: {}",
        confirm.prompt
    );
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("on lab: web-01"), "{frame}");
    assert!(frame.contains("on dr: web-01"), "{frame}");
    assert!(
        frame.contains("2 Virtual Machines? [y/N]"),
        "the prompt is drawn whole: {frame}"
    );
    assert_eq!(journalled(&app, |_| true), [], "nothing before the answer");

    app.handle(Key::Char('y'));
    common::settle_acted(&mut app).await;
    common::settle_acted(&mut app).await;
    let expected = [format!(
        "POST /api/vmm/v4.3/ahv/config/vms/{WEB_01}/$actions/power-off"
    )];
    assert_eq!(writes(&lab), expected);
    assert_eq!(writes(&dr), expected);
}

/// The same for the confirm that asks for a phrase: the phrase to type is still the count of
/// rows, and the box draws all of the line that asks for it.
#[tokio::test]
async fn a_type_name_confirm_over_marks_on_two_contexts_still_shows_what_to_type() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('a'));
    choose(&mut app, "delete");
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    let confirm = app.confirm.as_ref().unwrap();
    assert_eq!(confirm.expect.as_deref(), Some("DELETE 2"));
    assert_eq!(confirm.names, ["on lab: web-01", "on dr: web-01"]);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame.contains("Type DELETE 2 to confirm:"),
        "the prompt is drawn whole: {frame}"
    );
    assert!(frame.contains("on lab: web-01"), "{frame}");
    assert!(frame.contains("on dr: web-01"), "{frame}");
}

/// More rows than the confirm lists by name: the first five each after the Prism Central it
/// is on, and a last line that says where the rest are, so no context the bulk reaches is
/// hidden under a bare "and N more".
#[tokio::test]
async fn a_confirm_over_many_marks_on_two_contexts_has_a_line_for_each_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails("[[guardrails]]\nmax_bulk = 10\n");
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    for _ in 0..6 {
        app.handle(Key::Char(' '));
    }
    assert_eq!(app.marks().len(), 6);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    let confirm = app.confirm.as_ref().unwrap();
    assert!(
        confirm.prompt.contains("6 Virtual Machines? [y/N]"),
        "{}",
        confirm.prompt
    );
    assert_eq!(
        confirm.names,
        [
            "on lab: web-01",
            "on lab: web-02",
            "on lab: db-01",
            "on dr: web-01",
            "on dr: web-02",
        ]
    );
    assert_eq!(confirm.more, 1);
    assert_eq!(confirm.sites, ["lab", "lab", "lab", "dr", "dr", "dr"]);
    let frame = app.snapshot(120, 24).unwrap();
    assert!(frame.contains("on lab: db-01"), "{frame}");
    assert!(frame.contains("on dr: web-02"), "{frame}");
    assert!(frame.contains("… and 1 more: 1 on dr"), "{frame}");
}

/// Every name the confirm lists is on a line of its own, so a long one costs no other row its
/// place: at 80 columns the five listed rows are each drawn whole.
#[tokio::test]
async fn a_confirm_over_many_marks_on_two_contexts_draws_each_listed_name_whole() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails("[[guardrails]]\nmax_bulk = 10\n");
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    relist_in(&mut app, None, |e| {
        let mut e = e.clone();
        e.name = format!("production-database-replica-{}", &e.ext_id[30..]);
        e.raw["name"] = e.name.clone().into();
        Some(e)
    });
    for _ in 0..6 {
        app.handle(Key::Char(' '));
    }
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    let frame = app.snapshot(80, 24).unwrap();
    for n in 1..=3 {
        let line = format!("on lab: production-database-replica-00000{n}");
        assert!(frame.contains(&line), "{line}: {frame}");
    }
    assert!(frame.contains("on dr: web-01"), "{frame}");
    assert!(frame.contains("on dr: web-02"), "{frame}");
    assert!(frame.contains("… and 1 more: 1 on dr"), "{frame}");
}

/// The confirm a bulk asks for is the strongest any of its rows asks for: a rule for dr alone
/// puts a confirm in front of a bulk that has one row on dr.
#[tokio::test]
async fn the_strongest_confirm_among_marks_on_two_contexts_is_the_one_asked() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config = common::config_with_guardrails(
        "[[guardrails]]\ncontexts = [\"dr\"]\nactions = [\"power-on\"]\nconfirm = \"yes\"\n",
    );
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('p'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    assert_eq!(journalled(&app, |_| true), [], "nothing before the answer");
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// The bulk cap counts every marked row, whichever Prism Central each is on, and each row is
/// held to its own context's cap. The refusal names the context whose cap it was.
#[tokio::test]
async fn the_bulk_cap_counts_the_marks_of_every_context() {
    // A rule for dr alone, with one mark on each side: two is over dr's cap of one.
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config =
        common::config_with_guardrails("[[guardrails]]\ncontexts = [\"dr\"]\nmax_bulk = 1\n");
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('p'));
    assert_eq!(
        app.status.as_deref(),
        Some("dr: 2 marked, this guardrail allows 1 at a time")
    );
    assert_eq!(journalled(&app, started), []);
    assert_eq!(app.marks().len(), 2, "a refusal keeps the selection");
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);

    // dr's cap raised to ten does not raise lab's: six marks are over the default on lab.
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let config =
        common::config_with_guardrails("[[guardrails]]\ncontexts = [\"dr\"]\nmax_bulk = 10\n");
    let mut app = lab_with(&lab, &dr, config, &[]).await;
    join_dr(&mut app).await;
    for _ in 0..6 {
        app.handle(Key::Char(' '));
    }
    assert_eq!(app.marks().len(), 6);
    app.handle(Key::Char('p'));
    assert_eq!(
        app.status.as_deref(),
        Some("lab: 6 marked, this guardrail allows 5 at a time")
    );
    assert_eq!(journalled(&app, started), []);
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// An update reads the entity for its ETag and writes it back with `If-Match`. On a row of a
/// joined context both halves go to that Prism Central, and the session's own sees neither.
#[tokio::test]
async fn an_update_on_a_peer_row_reads_and_writes_that_prism_central_only() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    let single_gets = |pc: &MockPc| {
        pc.requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path.ends_with(&format!("/vms/{WEB_01}")))
            .count()
    };
    let (lab_before, dr_before) = (single_gets(&lab), single_gets(&dr));
    app.handle(Key::Char('a'));
    choose(&mut app, "update");
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    type_str(&mut app, "x");
    app.handle(Key::Enter);
    if app.mode == Mode::Confirm {
        app.handle(Key::Char('y'));
    }
    common::settle_acted(&mut app).await;
    assert_eq!(single_gets(&dr), dr_before + 1, "dr was read for the ETag");
    assert_eq!(single_gets(&lab), lab_before, "lab was not");
    let puts: Vec<_> = dr
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT")
        .collect();
    assert_eq!(puts.len(), 1, "dr got the write");
    assert!(puts[0].path.ends_with(&format!("/vms/{WEB_01}")));
    assert!(
        puts[0]
            .headers
            .iter()
            .any(|(k, v)| k == "if-match" && !v.is_empty()),
        "with the ETag it had just read"
    );
    assert_eq!(puts[0].body.as_ref().unwrap()["name"], "web-01x");
    assert_eq!(writes(&lab), [] as [String; 0], "lab got nothing");
    assert_eq!(
        journalled(&app, |_| true),
        [("dr".to_string(), "web-01".to_string(), "update")]
    );
}

/// A peer dropped while a confirm is open on one of its rows: the answer finds no Prism
/// Central to send to, and the session's own is not a substitute.
#[tokio::test]
async fn a_peer_dropped_under_an_open_confirm_is_not_sent_to() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm);
    app.live.as_mut().unwrap().peers.clear();
    app.handle(Key::Char('y'));
    assert_eq!(app.status.as_deref(), Some("dr is no longer joined"));
    assert_eq!(journalled(&app, started), [], "nothing was planned");
    assert_eq!(
        journalled(&app, denied),
        [("dr".to_string(), "web-01".to_string(), "power-off")]
    );
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0], "lab holds the same id");
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// A row that leaves the session's own table under an open confirm is gone. Another Prism
/// Central holding the same extId is not where it went: nothing is sent to either, and the
/// status line and the journal say the row was skipped.
#[tokio::test]
async fn a_row_gone_under_the_confirm_is_skipped_aloud_and_not_sent_to_a_peer_with_its_id() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_01));
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm);
    relist(&mut app, |id| id != WEB_01);
    {
        let live = app.live.as_ref().unwrap();
        let key = live.table().unwrap().key.clone();
        assert!(
            live.merged(&key)
                .rows
                .contains_key(&format!("dr\t{WEB_01}")),
            "dr still holds a row with that id"
        );
    }
    app.handle(Key::Char('y'));
    assert_eq!(app.mode, Mode::Table);
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone from lab: not sent")
    );
    assert_eq!(journalled(&app, started), []);
    assert_eq!(
        journalled(&app, denied),
        [("lab".to_string(), "web-01".to_string(), "power-off")]
    );
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(
        writes(&dr),
        [] as [String; 0],
        "dr's web-01 is another machine"
    );
}

/// In a bulk, a row that has gone is skipped and the rest still go: each remaining row was
/// confirmed by name, and what is sent is a subset of what was confirmed. The status line
/// counts both halves and the journal holds the skipped row beside the ones that started.
#[tokio::test]
async fn a_bulk_skips_a_row_that_is_gone_and_sends_the_rest() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char(' ')); // web-01
    app.handle(Key::Char(' ')); // web-02
    assert_eq!(app.marks(), [WEB_01.to_string(), WEB_02.to_string()]);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    relist(&mut app, |id| id != WEB_01);
    app.handle(Key::Char('y'));
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone: not sent (1 started, 1 not sent)")
    );
    assert_eq!(
        journalled(&app, denied),
        [("lab".to_string(), "web-01".to_string(), "power-off")]
    );
    assert_eq!(
        journalled(&app, started),
        [("lab".to_string(), "web-02".to_string(), "power-off")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_02}/$actions/power-off"
        )]
    );
    // The answer to the row that did go does not take the skipped one off the line.
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone: not sent; power-off web-02: task started")
    );
    // Nor does the line for how that row's task ended. The mock moves a task one step per
    // Tasks poll.
    for _ in 0..40 {
        if !app.status.as_deref().unwrap().ends_with(": task started") {
            break;
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_entity_once())
            .await
            .expect("the watched task is polled");
    }
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone: not sent; power-off web-02: succeeded")
    );
    // The next action is another one, and says nothing of the last one's skipped row.
    app.handle(Key::Char('g'));
    assert_eq!(app.selected_name(), Some("web-02"));
    app.handle(Key::Char('p'));
    common::settle_acted(&mut app).await;
    assert_eq!(app.status.as_deref(), Some("power-on web-02: task started"));
}

/// A form is checked against the row it will be sent for, found the way the send finds it. A
/// row that left the session's table while the form sat open is gone, and another Prism
/// Central's row with the same extId does not stand in for it.
#[tokio::test]
async fn a_form_whose_row_is_gone_is_not_checked_against_a_peer_row_with_its_id() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_01));
    app.handle(Key::Char('C'));
    assert_eq!(app.mode, Mode::Fields, "clone asks for a body");
    relist(&mut app, |id| id != WEB_01);
    type_str(&mut app, "web-01-copy");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields, "the form stays");
    assert_eq!(
        app.form.as_ref().and_then(|f| f.error.as_deref()),
        Some("the row this action was started on is gone")
    );
    assert_eq!(journalled(&app, started), []);
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// A confirm line is cut from the right when the name is long, so the Prism Central leads it:
/// two long names that differ in nothing are still told apart on the frame.
#[tokio::test]
async fn a_long_name_does_not_push_the_prism_central_off_a_confirm_line() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    let long = "a-virtual-machine-with-a-name-as-long-as-they-come-01";
    rename(&mut app, None, WEB_01, long);
    rename(&mut app, Some("dr"), WEB_01, long);
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    // Narrow enough that neither line fits whole.
    let frame = app.snapshot(80, 24).unwrap();
    assert!(
        !frame.contains(long),
        "the box is too narrow for it: {frame}"
    );
    assert!(
        frame.contains(&format!("on lab: {}", &long[..24])),
        "{frame}"
    );
    assert!(
        frame.contains(&format!("on dr: {}", &long[..24])),
        "{frame}"
    );
}

/// A child kind chosen in the `⏎` picker is listed under the row the picker was opened over,
/// from that row's Prism Central, whichever row a list cycle has since put under the cursor.
#[tokio::test]
async fn a_child_opened_from_the_picker_is_listed_from_the_pickers_rows_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    for _ in 0..2 {
        app.handle(Key::Char('j'));
    }
    let db_01 = app.selected_ext_id().unwrap();
    assert!(!db_01.contains('\t'), "the last of lab's own rows");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    // lab's table loses the row above, and the cursor's index is on dr's first row now.
    relist(&mut app, |id| id != WEB_01);
    assert_eq!(app.selected_ext_id(), Some(format!("dr\t{WEB_01}")));
    let (lab_disks, dr_disks) = (
        lab.requests_to("/disks").len(),
        dr.requests_to("/disks").len(),
    );
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table);
    {
        let view = app.view().unwrap();
        assert_eq!(view.key.kind.id, "vmm.ahv.config.Disk");
        assert_eq!(view.key.parents, vec![db_01]);
        assert_eq!(view.key.context, None, "lab's row, so lab's disks");
    }
    common::settle(&mut app).await;
    assert!(
        lab.requests_to("/disks").len() > lab_disks,
        "lab lists the disks"
    );
    assert_eq!(
        dr.requests_to("/disks").len(),
        dr_disks,
        "dr is not asked for the disks of lab's row"
    );
}

/// The line that says how a task ended names the Prism Central it ran on, as the line that
/// said it had started did: both `web-01`s can have a task running at once.
#[tokio::test]
async fn the_line_for_a_finished_task_names_the_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('p'));
    common::settle_acted(&mut app).await;
    assert_eq!(
        app.status.as_deref(),
        Some("power-on web-01 on dr: task started")
    );
    // The mock moves a task one step per Tasks poll.
    for _ in 0..40 {
        if app.status.as_deref() != Some("power-on web-01 on dr: task started") {
            break;
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_entity_once())
            .await
            .expect("the watched task is polled");
    }
    assert_eq!(
        app.status.as_deref(),
        Some("power-on web-01 on dr: succeeded")
    );
}

/// A table opened from a joined context's row is that context's, and so is what is created in
/// it: the form says so, and that Prism Central alone receives the request.
#[tokio::test]
async fn a_create_in_a_table_drilled_from_a_peer_row_goes_to_that_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Enter);
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    assert_eq!(app.view().unwrap().key.context.as_deref(), Some("dr"));
    common::settle(&mut app).await;
    app.handle(Key::Char('a'));
    choose(&mut app, "create");
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    assert!(
        app.form.as_ref().unwrap().title.ends_with(" on dr"),
        "{}",
        app.form.as_ref().unwrap().title
    );
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table, "{:?}", app.status);
    assert_eq!(
        journalled(&app, |_| true),
        [("dr".to_string(), "Disks".to_string(), "create")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&dr),
        [format!("POST /api/vmm/v4.3/ahv/config/vms/{WEB_01}/disks")]
    );
    assert_eq!(writes(&lab), [] as [String; 0], "lab got nothing");
    assert_eq!(
        app.status.as_deref(),
        Some("create Disks on dr: task started")
    );
}

/// A bulk across two Prism Centrals with one row gone: the line that reports the request that
/// did go still says which row did not, and on which Prism Central.
#[tokio::test]
async fn a_bulk_across_two_contexts_keeps_saying_which_row_was_not_sent() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    mark_a_web_01_on_each(&mut app);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    relist_in(&mut app, Some("dr"), |e| {
        (e.ext_id != WEB_01).then(|| e.clone())
    });
    app.handle(Key::Char('y'));
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone from dr: not sent (1 started, 1 not sent)")
    );
    assert_eq!(
        journalled(&app, denied),
        [("dr".to_string(), "web-01".to_string(), "power-off")]
    );
    assert_eq!(
        journalled(&app, started),
        [("lab".to_string(), "web-01".to_string(), "power-off")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(
        app.status.as_deref(),
        Some("web-01 is gone from dr: not sent; power-off web-01 on lab: task started")
    );
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_01}/$actions/power-off"
        )]
    );
    assert_eq!(writes(&dr), [] as [String; 0]);
}

/// The line of the frame that carries the `a` menu's title.
fn menu_title(app: &App, width: u16) -> String {
    let frame = app.snapshot(width, 30).unwrap();
    frame
        .lines()
        .find(|l| l.contains(" act on "))
        .unwrap_or_else(|| panic!("no menu on the frame: {frame}"))
        .to_string()
}

/// The menu's title is cut from the right, so with a peer joined the Prism Central leads the
/// name: two rows with one long name are told apart, and so are rows named by their extId.
#[tokio::test]
async fn a_long_name_does_not_push_the_prism_central_off_the_menu_title() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    let long = "a-virtual-machine-with-a-name-as-long-as-they-come-01";
    rename(&mut app, None, WEB_01, long);
    rename(&mut app, Some("dr"), WEB_01, long);
    app.handle(Key::Char('a'));
    let title = menu_title(&app, 160);
    assert!(
        !title.contains(long),
        "the title is too short for it: {title}"
    );
    assert!(title.contains("act on lab: a-virtual-machine"), "{title}");
    app.handle(Key::Esc);
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('a'));
    let title = menu_title(&app, 160);
    assert!(title.contains("act on dr: a-virtual-machine"), "{title}");
    app.handle(Key::Esc);

    // A disk has no name and is listed by its extId, which alone is longer than the title.
    app.handle(Key::Enter);
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    assert_eq!(app.view().unwrap().key.context.as_deref(), Some("dr"));
    common::settle(&mut app).await;
    let disk = app.selected_ext_id().expect("dr's web-01 has a disk");
    app.handle(Key::Char('a'));
    let title = menu_title(&app, 160);
    assert!(
        title.contains(&format!("act on dr: {}", &disk[..12])),
        "{title}"
    );
}

/// The `a` menu on a table is opened over the row under the cursor and names it. The cursor is
/// an index, and a list cycle under the open menu can put another row there: the action
/// chosen still runs on the row the menu names.
#[tokio::test]
async fn an_action_from_the_table_menu_runs_on_the_row_the_menu_was_opened_on() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char('j'));
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_02));
    app.handle(Key::Char('a'));
    assert!(menu_title(&app, 120).contains("act on web-02"));
    relist(&mut app, |id| id != WEB_01);
    assert_ne!(
        app.selected_ext_id().as_deref(),
        Some(WEB_02),
        "the table's cursor is on another row now"
    );
    choose(&mut app, "power-on");
    assert_eq!(
        journalled(&app, |_| true),
        [("lab".to_string(), "web-02".to_string(), "power-on")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_02}/$actions/power-on"
        )]
    );
}

/// And when the row the menu names has left the table, the action is refused: the row a list
/// cycle moved under the cursor is not the one the menu was opened on.
#[tokio::test]
async fn an_action_from_the_table_menu_is_refused_when_its_row_is_gone() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_01));
    app.handle(Key::Char('a'));
    assert!(menu_title(&app, 120).contains("act on web-01"));
    relist(&mut app, |id| id != WEB_01);
    assert_eq!(
        app.selected_ext_id().as_deref(),
        Some(WEB_02),
        "another row is under the cursor"
    );
    choose(&mut app, "power-on");
    assert_eq!(
        app.status.as_deref(),
        Some("the row this action was started on is gone")
    );
    assert_eq!(journalled(&app, |_| true), []);
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
}

/// A menu opened over an empty table is over no row, and stays so when rows arrive under it:
/// an action on a row is refused rather than run on the first row to land.
#[tokio::test]
async fn an_action_from_a_menu_opened_over_no_row_runs_on_no_row_that_arrives_later() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    let rows: Vec<nutsh_prism::Entity> = {
        let live = app.live.as_ref().unwrap();
        let key = live.table().unwrap().key.clone();
        live.store.table(&key).rows.values().cloned().collect()
    };
    relist(&mut app, |_| false);
    assert_eq!(app.selected_ext_id(), None);
    app.handle(Key::Char('a'));
    assert!(menu_title(&app, 120).contains("act on no row selected"));
    // The rows come back with the next list cycle.
    {
        let live = app.live.as_mut().unwrap();
        let key = live.table().unwrap().key.clone();
        let generation = live.store.table(&key).generation + 1000;
        let total = Some(rows.len() as u64);
        live.store.apply(
            &key,
            nutsh_core::store::Update::Page {
                generation,
                entities: rows,
                total,
            },
        );
        live.store
            .apply(&key, nutsh_core::store::Update::Complete { generation });
    }
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_01));
    choose(&mut app, "power-on");
    assert_eq!(app.status.as_deref(), Some("no row selected"));
    assert_eq!(journalled(&app, |_| true), []);
    app.drain().await;
    assert_eq!(writes(&lab), [] as [String; 0]);
}

/// A child kind chosen in the picker of a row whose Prism Central has since been dropped
/// opens nothing, and says why: the session's own Prism Central has no children of that row.
#[tokio::test]
async fn a_child_chosen_in_the_picker_of_a_dropped_peers_row_says_so() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    app.live.as_mut().unwrap().peers.clear();
    let lab_disks = lab.requests_to("/disks").len();
    type_str(&mut app, "disk");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table);
    assert_eq!(app.status.as_deref(), Some("dr is no longer joined"));
    assert_eq!(
        app.view().unwrap().key.kind.id,
        "vmm.ahv.config.Vm",
        "no child table was opened"
    );
    app.drain().await;
    assert_eq!(
        lab.requests_to("/disks").len(),
        lab_disks,
        "lab is not asked for the disks of dr's row"
    );
}

/// A create chosen in the menu of a pane over a joined context's row is still an action on the
/// table, not on that row: it goes to the session's own Prism Central, and the form says so
/// under a menu that named the other one.
#[tokio::test]
async fn a_create_from_a_pane_over_a_peer_row_goes_to_the_sessions_prism_central() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    onto_drs_web_01(&mut app);
    app.handle(Key::Char('y'));
    assert_eq!(app.mode, Mode::Detail);
    app.handle(Key::Char('a'));
    assert!(menu_title(&app, 120).contains("act on dr: web-01"));
    choose(&mut app, "create");
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    assert_eq!(app.form.as_ref().unwrap().title, "create on lab");
    type_str(&mut app, "newvm");
    app.handle(Key::Enter);
    assert_eq!(
        journalled(&app, |_| true),
        [("lab".to_string(), "newvm".to_string(), "create")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(writes(&lab), ["POST /api/vmm/v4.3/ahv/config/vms"]);
    assert_eq!(writes(&dr), [] as [String; 0], "dr got nothing");
    assert_eq!(
        app.status.as_deref(),
        Some("create newvm on lab: task started")
    );
}

/// With one Prism Central and no peer, the same holds: the `⏎` picker and the detail pane are
/// each over one row, an action from either runs on that row, and the marks are neither what
/// it runs on nor spent by it.
#[tokio::test]
async fn with_one_prism_central_the_picker_and_the_pane_act_on_their_row_and_keep_the_marks() {
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    app.handle(Key::Char(' ')); // web-01
    app.handle(Key::Char(' ')); // web-02
    let marks = [WEB_01.to_string(), WEB_02.to_string()];
    assert_eq!(app.marks(), marks);
    assert_eq!(app.selected_name(), Some("db-01"));
    let db_01 = app.selected_ext_id().unwrap();
    let power_on = format!("POST /api/vmm/v4.3/ahv/config/vms/{db_01}/$actions/power-on");

    app.handle(Key::Enter);
    pick(&mut app, "power-on");
    assert_eq!(
        journalled(&app, |_| true),
        [("lab".to_string(), "db-01".to_string(), "power-on")]
    );
    common::settle_acted(&mut app).await;
    assert_eq!(writes(&lab), std::slice::from_ref(&power_on));
    assert_eq!(app.marks(), marks, "the picker left the marks alone");

    app.handle(Key::Char('y'));
    assert_eq!(app.mode, Mode::Detail);
    app.handle(Key::Char('a'));
    assert!(menu_title(&app, 120).contains("act on db-01"));
    choose(&mut app, "power-on");
    common::settle_acted(&mut app).await;
    assert_eq!(writes(&lab), [power_on.clone(), power_on]);
    assert_eq!(app.marks(), marks, "and so did the pane");
}

/// What "gone" means to an action: the store can produce no document for the row. A list
/// cycle is cut at the kind's row budget, so a row it did not return is not thereby deleted,
/// and a row whose document a single read has fetched is still sent - to its own Prism
/// Central and under its own id, which answers for itself - and to no other.
#[tokio::test]
async fn a_row_the_list_dropped_is_still_sent_to_its_own_prism_central_while_its_document_is_held()
{
    let lab = MockPc::builder().start().await;
    let dr = MockPc::builder().start().await;
    let mut app = lab_with_dr(&lab, &dr).await;
    join_dr(&mut app).await;
    assert_eq!(app.selected_ext_id().as_deref(), Some(WEB_01));
    app.handle(Key::Char('y'));
    tokio::time::timeout(std::time::Duration::from_secs(10), app.settle_entity_once())
        .await
        .expect("the pane's own read lands");
    app.handle(Key::Esc);
    assert_eq!(app.mode, Mode::Table);
    app.handle(Key::Char('P'));
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    relist(&mut app, |id| id != WEB_01);
    app.handle(Key::Char('y'));
    assert_eq!(
        journalled(&app, |_| true),
        [("lab".to_string(), "web-01".to_string(), "power-off")]
    );
    assert!(started(&app.journal_for_test()[0].outcome));
    common::settle_acted(&mut app).await;
    assert_eq!(
        writes(&lab),
        [format!(
            "POST /api/vmm/v4.3/ahv/config/vms/{WEB_01}/$actions/power-off"
        )]
    );
    assert_eq!(
        writes(&dr),
        [] as [String; 0],
        "dr's web-01 is another machine"
    );
}
