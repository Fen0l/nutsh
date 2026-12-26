//! Security Profiles: one row per cluster, and one action that changes that cluster's hardening.
//!
//! The row has no name of its own, so the surfaces an action goes through - the menu, the
//! confirm, the status line, the task line, the journal - say the cluster's. The update asks
//! before it sends, and the confirm carries the profile it would set.

mod common;

use nutsh_mockpc::MockPc;
use nutsh_tui::app::Mode;
use nutsh_tui::{App, Key};
use serde_json::json;

const LIST: &str = "/security/v4.2/config/security-profiles";
/// The demo estate's first profile, and the cluster it is the profile of.
const PROFILE: &str = "5a000000-0a01-4000-8000-000000000001";
const CLUSTER: &str = "01000000-0a01-4000-8000-000000000001";

fn demo() -> nutsh_mockpc::Store {
    nutsh_mockpc::demo::store(nutsh_mockpc::demo::DEMO, common::now()).unwrap()
}

/// The table open on the profiles, with the cluster names in the cache: the warm-up lists the
/// clusters at connect, which is what a profile row is named from.
async fn app(pc: &MockPc) -> App {
    let session = common::session(pc).await;
    let mut app = App::open(
        session,
        Box::new(common::NoContexts),
        "security-profiles",
        common::config(),
    )
    .unwrap();
    common::settle(&mut app).await;
    common::settle_names(&mut app).await;
    app
}

/// `a`, then the one action the kind has.
fn open_update(app: &mut App) {
    app.handle(Key::Char('a'));
    assert_eq!(app.mode, Mode::Menu);
    assert_eq!(app.menu_selected_action(), Some("update"));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields, "the update asks for a profile");
}

fn puts(pc: &MockPc) -> Vec<nutsh_mockpc::RecordedRequest> {
    pc.requests()
        .into_iter()
        .filter(|r| r.method == "PUT")
        .collect()
}

/// The change of a whole cluster's hardening is asked about before it is sent, and the question
/// names the cluster and the profile: neither the form nor a bare `enter` can send it.
#[tokio::test]
async fn the_update_asks_first_and_names_the_cluster_and_the_new_profile() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = app(&pc).await;
    assert_eq!(app.selected_ext_id().as_deref(), Some(PROFILE));

    app.handle(Key::Char('a'));
    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame.contains("act on harbor-prod"),
        "the menu names the cluster, not the profile's id: {frame}"
    );
    assert!(frame.contains("Change cluster security profile"), "{frame}");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields);

    // The three profiles a cluster can be given, and no other: what a cluster *reports* when
    // it has none is not something to send it.
    assert_eq!(app.form.as_ref().unwrap().value("type"), "ELEVATED");
    let mut offered = Vec::new();
    for _ in 0..6 {
        app.handle(Key::Right);
        offered.push(app.form.as_ref().unwrap().value("type").to_string());
    }
    assert_eq!(
        offered,
        [
            "STRICT", "STANDARD", "ELEVATED", "STRICT", "STANDARD", "ELEVATED"
        ]
    );
    app.handle(Key::Right);
    assert_eq!(app.form.as_ref().unwrap().value("type"), "STRICT");

    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "the form's enter does not send");
    assert!(puts(&pc).is_empty(), "and nothing has been sent");
    let confirm = app.confirm.as_ref().expect("the confirm");
    assert_eq!(
        confirm.prompt,
        "Change cluster security profile harbor-prod? [y/N]"
    );
    assert_eq!(confirm.change_lines(), ["Profile: STRICT (now ELEVATED)"]);
    let settings = common::settings(&pc);
    settings
        .bind(|| insta::assert_snapshot!("confirm_profile_change", app.snapshot(120, 20).unwrap()));

    // Every key but `y` cancels, `enter` included.
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Table);
    assert!(puts(&pc).is_empty(), "a second enter sends nothing either");

    open_update(&mut app);
    app.handle(Key::Right);
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    app.handle(Key::Char('y'));
    common::settle_acted(&mut app).await;
    let sent = puts(&pc);
    assert_eq!(sent.len(), 1, "one request, after the yes");
    assert!(sent[0].path.ends_with(&format!("{LIST}/{PROFILE}")));
    assert_eq!(
        sent[0].body.as_ref().and_then(|b| b.get("type")),
        Some(&json!("STRICT"))
    );
    assert_eq!(
        app.status.as_deref(),
        Some("update harbor-prod: task started"),
        "the status line names the cluster"
    );
    let journal = app.journal_for_test();
    let entry = journal.last().expect("the attempt is journalled");
    assert_eq!(
        (entry.name.as_str(), entry.ext_id.as_str(), entry.action),
        ("harbor-prod", PROFILE, "update"),
        "and so does the journal, beside the profile's own id"
    );
    let frame = app.snapshot(120, 24).unwrap();
    assert!(
        frame.contains(" update harbor-prod "),
        "and the task line under the table: {frame}"
    );
    assert!(
        !frame.contains(PROFILE),
        "and none of them falls back on the profile's own id: {frame}"
    );
}

/// A form sent as it opened changes nothing and is still a request: the form sends what it
/// holds. The confirm says what it carries and that the cluster already has it, so it is never
/// a question about nothing.
#[tokio::test]
async fn an_untouched_form_is_confirmed_as_what_it_is() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = app(&pc).await;
    open_update(&mut app);
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let confirm = app.confirm.as_ref().expect("the confirm");
    assert_eq!(
        confirm.prompt,
        "Change cluster security profile harbor-prod? [y/N]"
    );
    assert_eq!(confirm.change_lines(), ["Profile: ELEVATED (unchanged)"]);
    let frame = app.snapshot(120, 20).unwrap();
    assert!(
        frame.contains("Profile: ELEVATED (unchanged)"),
        "and it is drawn: {frame}"
    );
    app.handle(Key::Char('n'));
    assert_eq!(app.mode, Mode::Table);
    assert!(puts(&pc).is_empty(), "declined, so nothing is sent");
}

/// A cluster that reports `NOT_SET` or `NOT_SUPPORTED` has a state, not a profile: the form
/// opens with nothing chosen, an untouched `enter` is refused where it is typed, and the state
/// is never sent back as though it had been picked.
#[tokio::test]
async fn a_state_the_cluster_reports_is_never_offered_or_sent() {
    for (state, shown) in [("NOT_SET", "Not set"), ("NOT_SUPPORTED", "Not supported")] {
        let mut store = demo();
        store.insert(
            LIST,
            vec![json!({
                "$objectType": "security.v4.config.SecurityProfile",
                "extId": PROFILE,
                "clusterExtId": CLUSTER,
                "type": state,
            })],
        );
        let pc = MockPc::builder()
            .store(store)
            .honours_filter()
            .start()
            .await;
        let mut app = app(&pc).await;
        let frame = app.snapshot(120, 20).unwrap();
        assert!(frame.contains(shown), "the table still shows it: {frame}");

        open_update(&mut app);
        assert_eq!(app.form.as_ref().unwrap().value("type"), "", "{state}");
        app.handle(Key::Enter);
        assert_eq!(app.mode, Mode::Fields, "nothing chosen is not a change");
        assert_eq!(
            app.form.as_ref().unwrap().error.as_deref(),
            Some("Profile is required")
        );

        app.handle(Key::Right);
        assert_eq!(app.form.as_ref().unwrap().value("type"), "STANDARD");
        app.handle(Key::Left);
        app.handle(Key::Left);
        assert_eq!(
            app.form.as_ref().unwrap().value("type"),
            "ELEVATED",
            "the cycle is the three profiles and wraps over nothing else"
        );
        app.handle(Key::Enter);
        assert_eq!(app.mode, Mode::Confirm);
        assert_eq!(
            app.confirm.as_ref().unwrap().change_lines(),
            [format!("Profile: ELEVATED (now {state})")]
        );
        assert!(puts(&pc).is_empty(), "{state}: nothing before the yes");
        app.handle(Key::Char('y'));
        common::settle_acted(&mut app).await;
        let sent = puts(&pc);
        assert_eq!(sent.len(), 1, "{state}: one request");
        let body = sent[0].body.as_ref().expect("a body");
        assert_eq!(
            body.get("type"),
            Some(&json!("ELEVATED")),
            "{state}: the profile that was picked, over the state the read came back with"
        );
        assert!(
            !body.to_string().contains(state),
            "{state}: and the state is nowhere in what was sent: {body}"
        );
    }
}

/// Several clusters at once: the question counts the rows and lists their clusters, and says
/// what the tier of one request a minute makes of it, because the rows after the first wait
/// inside the client with nothing on screen to say so.
#[tokio::test]
async fn several_clusters_are_named_and_the_wait_is_said() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = app(&pc).await;
    app.handle(Key::Char(' '));
    app.handle(Key::Down);
    app.handle(Key::Char(' '));
    assert_eq!(app.marks().len(), 2);
    app.handle(Key::Char('a'));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields);
    // Nothing is prefilled over several rows, and the profile is required.
    assert_eq!(app.form.as_ref().unwrap().value("type"), "");
    app.handle(Key::Right);
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let confirm = app.confirm.as_ref().expect("the confirm");
    assert_eq!(
        confirm.prompt,
        "Change cluster security profile 2 Security Profiles? [y/N]"
    );
    assert_eq!(confirm.names, ["harbor-prod", "harbor-edge"]);
    assert_eq!(confirm.change_lines(), ["Profile: STANDARD"]);
    assert_eq!(
        confirm.pacing.as_deref(),
        Some("paced at 1 per 60 s: 2 rows take at least 1 min")
    );
    let settings = common::settings(&pc);
    settings
        .bind(|| insta::assert_snapshot!("confirm_two_profiles", app.snapshot(120, 20).unwrap()));
    // Declined: the second request of a yes would be held a minute, which no test waits for.
    app.handle(Key::Char('n'));
    assert_eq!(app.mode, Mode::Table);
    assert!(puts(&pc).is_empty());
}

/// A cluster the name cache does not know is called what its CLUSTER cell shows, and a row
/// with no cluster at all is called by its own id and not as though that were a cluster's.
/// Either way the end of the question, which is how it is answered, is on the frame.
#[tokio::test]
async fn a_cluster_with_no_known_name_is_called_what_its_cell_shows() {
    const STRANGER: &str = "99999999-9999-4999-8999-999999999999";
    for (cluster, cell, called) in [
        (Some(STRANGER), "99999999", "99999999"),
        (None, "-", PROFILE),
    ] {
        let mut row = json!({
            "$objectType": "security.v4.config.SecurityProfile",
            "extId": PROFILE,
            "type": "STANDARD",
        });
        if let Some(cluster) = cluster {
            row["clusterExtId"] = json!(cluster);
        }
        let mut store = demo();
        store.insert(LIST, vec![row]);
        let pc = MockPc::builder()
            .store(store)
            .honours_filter()
            .start()
            .await;
        let mut app = app(&pc).await;
        let frame = app.snapshot(120, 20).unwrap();
        let shown = frame
            .lines()
            .find(|l| l.contains("Standard"))
            .unwrap_or_else(|| panic!("the row: {frame}"));
        assert!(
            shown.contains(&format!("▌ {cell} ")),
            "the CLUSTER cell: {shown}"
        );
        open_update(&mut app);
        app.handle(Key::Right);
        app.handle(Key::Enter);
        assert_eq!(app.mode, Mode::Confirm);
        let prompt = format!("Change cluster security profile {called}? [y/N]");
        assert_eq!(app.confirm.as_ref().unwrap().prompt, prompt);
        let frame = app.snapshot(120, 20).unwrap();
        assert!(
            frame.contains(&format!("│ {prompt} ")),
            "whole where the body is wide enough for it: {frame}"
        );
        // A hundred columns hold the short one whole. The long one is wider than the body,
        // and loses the end of the id and keeps the question.
        let frame = app.snapshot(100, 20).unwrap();
        let asked = frame
            .lines()
            .find(|l| l.contains("Change cluster security profile"))
            .unwrap_or_else(|| panic!("the prompt: {frame}"));
        if cluster.is_some() {
            assert!(asked.contains(&format!("│ {prompt} ")), "{asked}");
        } else {
            assert!(
                asked.contains("│ Change cluster security profile 5a000000-")
                    && asked.contains("…? [y/N] │"),
                "{asked}"
            );
        }
        app.handle(Key::Char('n'));
        assert!(puts(&pc).is_empty());
    }
}

/// The table is the cluster, its profile and how many nodes the last change failed on; the pane
/// says which nodes and why.
#[tokio::test]
async fn the_table_and_the_pane_show_what_a_failed_change_left() {
    let mut store = demo();
    store.insert(
        LIST,
        vec![json!({
            "$objectType": "security.v4.config.SecurityProfile",
            "extId": PROFILE,
            "clusterExtId": CLUSTER,
            "type": "STANDARD",
            "failureDetails": [
                { "softwareType": "AHV", "nodeIp": "192.0.2.21", "errorMsg": "timed out" },
            ],
        })],
    );
    let pc = MockPc::builder()
        .store(store)
        .honours_filter()
        .start()
        .await;
    let mut app = app(&pc).await;
    let settings = common::settings(&pc);
    settings.bind(|| insta::assert_snapshot!("profiles_table", app.snapshot(140, 14).unwrap()));
    app.handle(Key::Char('y'));
    let frame = app.snapshot(140, 30).unwrap();
    for wanted in ["FAILED NODES", "AHV", "192.0.2.21", "timed out"] {
        assert!(frame.contains(wanted), "{wanted}: {frame}");
    }
}
