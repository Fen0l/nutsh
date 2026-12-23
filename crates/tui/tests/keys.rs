//! A service account's API keys, from the table under its user: made, read once, revoked.

mod common;

use nutsh_mockpc::MockPc;
use nutsh_tui::app::Mode;
use nutsh_tui::{App, Key};

fn type_str(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle(Key::Char(c));
    }
}

/// The Keys table of the fixture's one service account, which holds none yet.
async fn keys_of_the_service_account(pc: &MockPc) -> App {
    let session = common::session(pc).await;
    let mut app = App::open(
        session,
        Box::new(common::NoContexts),
        "users",
        common::config(),
    )
    .unwrap();
    common::settle(&mut app).await;
    app.handle(Key::Char('j'));
    app.handle(Key::Char('j'));
    assert_eq!(app.selected_name(), Some("Backup service"));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Picker);
    // The second of the two related kinds; `keys` typed as a filter matches both.
    app.handle(Key::Down);
    app.handle(Key::Enter);
    common::settle(&mut app).await;
    assert_eq!(app.view().unwrap().key.kind.id, "iam.authn.Key");
    app
}

/// `Create API key` and its name, through to the answer.
async fn create(app: &mut App, name: &str) {
    app.handle(Key::Char('a'));
    assert_eq!(app.mode, Mode::Menu);
    type_str(app, "create");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields, "{:?}", app.status);
    type_str(app, name);
    app.handle(Key::Enter);
    common::settle_acted(app).await;
}

/// A key is made on a table that has no row to act on, because making one acts on none: the
/// request goes to the user the table was opened under, and the answer, the only place the
/// value ever is, is opened where it can be read.
#[tokio::test]
async fn a_key_is_created_from_an_empty_table_and_its_value_is_shown_once() {
    let pc = MockPc::builder().start().await;
    let mut app = keys_of_the_service_account(&pc).await;
    assert!(app.snapshot(120, 20).unwrap().contains("no rows"));

    create(&mut app, "ci-runner").await;

    let sent: Vec<_> = pc
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].path.ends_with("/keys"), "{}", sent[0].path);
    assert_eq!(
        sent[0].body,
        Some(serde_json::json!({"name": "ci-runner", "keyType": "API_KEY"}))
    );

    assert_eq!(app.mode, Mode::Detail, "the answer is opened");
    let frame = app.snapshot(120, 30).unwrap();
    assert!(frame.contains("Create API key ci-runner"), "{frame}");
    let value = frame
        .split_whitespace()
        .find(|w| w.len() == 32 && w.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| panic!("no key value on the pane:\n{frame}"));

    // Closed, it is gone: the list never carries the value, only that the key exists.
    app.handle(Key::Esc);
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    let frame = app.snapshot(120, 20).unwrap();
    assert!(
        frame.contains("ci-runner") && frame.contains("VALID"),
        "{frame}"
    );
    assert!(!frame.contains(value), "{frame}");
}

/// Revoking asks for the key's name, and what it revokes is the row under the cursor.
#[tokio::test]
async fn a_key_is_revoked_after_its_name_is_typed() {
    let pc = MockPc::builder().start().await;
    let mut app = keys_of_the_service_account(&pc).await;
    create(&mut app, "ci-runner").await;
    app.handle(Key::Esc);
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    assert_eq!(app.selected_name(), Some("ci-runner"));

    app.handle(Key::Char('a'));
    type_str(&mut app, "revoke");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    type_str(&mut app, "ci-runner");
    app.handle(Key::Enter);
    common::settle_acted(&mut app).await;

    assert!(
        pc.requests()
            .iter()
            .any(|r| r.method == "POST" && r.path.ends_with("/$actions/revoke")),
        "{:?}",
        app.status
    );
    app.handle(Key::Esc);
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    let frame = app.snapshot(120, 20).unwrap();
    assert!(frame.contains("REVOKED"), "{frame}");
}

/// A read-only session makes no key, and says so in the journal though there was no row.
#[tokio::test]
async fn a_read_only_session_creates_no_key() {
    let pc = MockPc::builder().start().await;
    let mut session = common::session(&pc).await;
    session.readonly = true;
    let mut app = App::open(
        session,
        Box::new(common::NoContexts),
        "users",
        common::config(),
    )
    .unwrap();
    common::settle(&mut app).await;
    app.handle(Key::Char('j'));
    app.handle(Key::Char('j'));
    app.handle(Key::Enter);
    app.handle(Key::Down);
    app.handle(Key::Enter);
    common::settle(&mut app).await;
    app.handle(Key::Char('a'));
    type_str(&mut app, "create");
    app.handle(Key::Enter);
    assert_ne!(app.mode, Mode::Fields);
    assert!(
        app.status
            .as_deref()
            .is_some_and(|s| s.contains("read-only")),
        "{:?}",
        app.status
    );
    assert!(pc.requests().iter().all(|r| r.method == "GET"));
}

/// Making a key uses no row, so the rows marked for something else stay marked: the next
/// action is still about the selection, not about the cursor alone.
#[tokio::test]
async fn creating_a_key_leaves_the_marks_alone() {
    let pc = MockPc::builder().start().await;
    let mut app = keys_of_the_service_account(&pc).await;
    create(&mut app, "first").await;
    app.handle(Key::Esc);
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    app.handle(Key::Char(' '));
    assert_eq!(app.view().unwrap().marks.len(), 1);

    create(&mut app, "second").await;
    app.handle(Key::Esc);
    assert_eq!(app.view().unwrap().marks.len(), 1, "still marked");
    let made = pc
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/keys"))
        .count();
    assert_eq!(made, 2);
}
