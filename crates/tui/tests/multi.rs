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
