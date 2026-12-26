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

/// Deleting asks for the key's name as revoking does, and nothing is sent until it is typed:
/// a wrong name sends nothing, the right one sends one DELETE for the row under the cursor.
#[tokio::test]
async fn a_key_is_deleted_only_after_its_name_is_typed() {
    let pc = MockPc::builder().start().await;
    let mut app = keys_of_the_service_account(&pc).await;
    create(&mut app, "ci-runner").await;
    app.handle(Key::Esc);
    app.handle(Key::Ctrl('r'));
    common::settle(&mut app).await;
    assert_eq!(app.selected_name(), Some("ci-runner"));
    let deletes = |pc: &MockPc| {
        pc.requests()
            .into_iter()
            .filter(|r| r.method == "DELETE")
            .map(|r| r.path)
            .collect::<Vec<_>>()
    };

    app.handle(Key::Char('a'));
    type_str(&mut app, "delete");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "{:?}", app.status);
    type_str(&mut app, "ci-runne");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm, "still asking");
    assert_eq!(app.status.as_deref(), Some("names do not match"));
    assert!(deletes(&pc).is_empty(), "a wrong name sends nothing");

    // The last letter completes the name.
    app.handle(Key::Char('r'));
    app.handle(Key::Enter);
    common::settle_acted(&mut app).await;

    let sent = deletes(&pc);
    assert_eq!(sent.len(), 1, "{sent:?} {:?}", app.status);
    assert!(sent[0].contains("/keys/"), "{sent:?}");
    assert!(
        !pc.requests()
            .iter()
            .any(|r| r.path.ends_with("/$actions/revoke")),
        "deleting is not revoking"
    );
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

/// One saved context that authenticates with an API key and has none stored, behind a seam
/// that can remove nothing: what the binary's own answers for a context whose created key
/// would stay valid. With `notes` it removes and logs in instead, and hands those back as
/// what the secret store had to add.
#[derive(Default)]
struct KeyContext {
    host: &'static str,
    notes: Vec<String>,
    /// The mock a login connects to, when the test has one.
    profile: Option<nutsh_prism::Profile>,
}

impl nutsh_core::contexts::Contexts for KeyContext {
    fn list(&self) -> anyhow::Result<Vec<nutsh_core::contexts::ContextRow>> {
        Ok(vec![nutsh_core::contexts::ContextRow {
            name: "backup-reader".into(),
            host: self.host.into(),
            port: 9440,
            username: "svc-backup".into(),
            cluster: None,
            readonly: true,
            insecure: false,
            current: false,
            has_password: false,
        }])
    }
    fn connect(
        &self,
        _req: nutsh_core::contexts::ConnectRequest,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<nutsh_core::contexts::Connected>> {
        let (profile, warnings) = (self.profile.clone(), self.notes.clone());
        Box::pin(async move {
            let Some(profile) = profile else {
                anyhow::bail!("nothing connects in this test")
            };
            let scope = nutsh_core::session::Scope::default();
            Ok(nutsh_core::contexts::Connected {
                session: nutsh_core::session::connect(&profile, "secret", scope, None).await?,
                warnings,
                cache_dir: None,
                restored: None,
            })
        })
    }
    fn auth(&self, _name: &str) -> nutsh_core::contexts::Auth {
        nutsh_core::contexts::Auth::ApiKey
    }
    fn remove(&self, name: &str) -> anyhow::Result<Vec<String>> {
        if !self.notes.is_empty() {
            return Ok(self.notes.clone());
        }
        anyhow::bail!(
            "{}",
            nutsh_core::contexts::key_stays_valid(
                name,
                self.host,
                &format!("nutsh ctx remove {name} --keep-key")
            )
        )
    }
}

fn contexts_screen() -> App {
    contexts_screen_on("pc.example.com")
}

fn contexts_screen_on(host: &'static str) -> App {
    App::disconnected(
        Box::new(KeyContext {
            host,
            ..KeyContext::default()
        }),
        "vm",
        None,
        None,
        common::config(),
    )
}

/// A key context is asked for its key, by that name, and the reason the box opened names the
/// key too.
#[test]
fn the_login_box_of_a_key_context_asks_for_an_api_key() {
    let mut app = contexts_screen();
    assert_eq!(app.mode, Mode::Contexts);
    app.handle(Key::Char('l'));
    assert_eq!(app.mode, Mode::Form);
    let frame = app.snapshot(100, 16).unwrap();
    assert!(frame.contains("API key for backup-reader"), "{frame}");
    assert!(frame.contains("▸ API key"), "{frame}");
    assert!(!frame.to_lowercase().contains("password"), "{frame}");

    // Submitted empty, the box complains without calling the missing key a password.
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Form);
    let frame = app.snapshot(100, 16).unwrap();
    assert!(frame.contains("nothing was typed"), "{frame}");
    assert!(!frame.to_lowercase().contains("password"), "{frame}");
}

/// `:ctx NAME` on a key context with no key stored opens the same box and says why inside it,
/// naming the key and not a password.
#[tokio::test]
async fn switching_to_a_key_context_with_no_key_asks_for_the_key() {
    let pc = MockPc::builder().start().await;
    let session = common::session(&pc).await;
    let mut app = App::open(
        session,
        Box::new(KeyContext {
            host: "pc.example.com",
            ..KeyContext::default()
        }),
        "cluster",
        common::config(),
    )
    .unwrap();
    common::settle(&mut app).await;
    app.handle(Key::Char(':'));
    type_str(&mut app, "ctx backup-reader");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Form);
    let frame = app.snapshot(100, 19).unwrap();
    assert!(frame.contains("API key for backup-reader"), "{frame}");
    assert!(
        frame.contains(
            "no stored API key for backup-reader; run `nutsh ctx login backup-reader` or type it here"
        ),
        "{frame}"
    );
    assert!(!frame.contains("password"), "{frame}");
}

/// Joining a key context that has no key stored is refused for the want of a key, not of a
/// password.
#[tokio::test]
async fn joining_a_key_context_with_no_key_says_a_key_is_missing() {
    let pc = MockPc::builder().start().await;
    let session = common::session(&pc).await;
    let mut app = App::open(
        session,
        Box::new(KeyContext {
            host: "pc.example.com",
            ..KeyContext::default()
        }),
        "cluster",
        common::config(),
    )
    .unwrap();
    common::settle(&mut app).await;
    app.join(&["backup-reader".to_string()]).await;
    assert_eq!(
        app.status.as_deref(),
        Some("backup-reader: no stored API key; run `nutsh ctx login backup-reader` first")
    );
}

/// The column says what it holds for either kind of context.
#[test]
fn the_contexts_screen_heads_its_last_column_secret() {
    let app = contexts_screen();
    let frame = app.snapshot(100, 16).unwrap();
    assert!(frame.contains("FLAGS              SECRET"), "{frame}");
    assert!(!frame.contains("PASSWORD"), "{frame}");
}

/// Deleting a context whose created key would stay valid is refused on the screen as it is on
/// the command line, and the whole refusal is readable: both commands, uncut, at eighty
/// columns.
#[test]
fn deleting_a_context_whose_key_would_stay_valid_is_refused_in_full() {
    let mut app = contexts_screen();
    app.handle(Key::Char('d'));
    app.handle(Key::Char('y'));
    let frame = app.snapshot(80, 16).unwrap();
    let lines = [
        "revoke its key first: nutsh ctx key revoke backup-reader --from CONTEXT",
        "or keep the key valid: nutsh ctx remove backup-reader --keep-key",
        "context backup-reader records an API key that would stay valid on pc.example.com",
    ];
    let mut from = 0;
    for line in lines {
        // Whole, and in this order: the commands are above the reason.
        let at = frame[from..]
            .find(line)
            .unwrap_or_else(|| panic!("{line}\n{frame}"));
        from += at + line.len();
    }
    assert!(
        frame.contains(">  backup-reader"),
        "the row is still there: {frame}"
    );
}

/// What a narrow or a short terminal takes from the refusal is never a command. A host name
/// longer than the line has room for loses its own tail and nothing else, and a terminal
/// with room for one line of message shows the command that revokes, whole.
#[test]
fn the_refusal_keeps_its_commands_whatever_the_host_and_the_height() {
    const REVOKE: &str = "revoke its key first: nutsh ctx key revoke backup-reader --from CONTEXT";
    const KEEP: &str = "or keep the key valid: nutsh ctx remove backup-reader --keep-key";
    let refused = |rows: u16| {
        let mut app = contexts_screen_on("prism-central.prod.example.com");
        app.handle(Key::Char('d'));
        app.handle(Key::Char('y'));
        app.snapshot(80, rows).unwrap()
    };

    let frame = refused(16);
    for line in [REVOKE, KEEP] {
        assert!(frame.contains(line), "{line}\n{frame}");
    }
    assert!(
        frame.contains("context backup-reader records an API key that would stay valid on prism-"),
        "the host is what the width cut: {frame}"
    );

    let frame = refused(13);
    for line in [REVOKE, KEEP] {
        assert!(frame.contains(line), "{line}\n{frame}");
    }
    for rows in [12, 11] {
        let frame = refused(rows);
        assert!(frame.contains(REVOKE), "{rows} rows\n{frame}");
    }
}

/// What the secret store says when a file under a key's earlier name went with the key: two
/// lines, the second of which is what to do if the file was somebody's password.
const WENT: &str = "removed /state/nutsh/secrets/apikey_svc-backup@pc.example.com_9440, the file this API key was read from\nif it held the password of user apikey_svc-backup instead, store that again";

/// The screen cannot print, so what the store removed with a deleted context's key is in the
/// message under the rows. The second line is whole at eighty columns: it is the one that
/// says what to do.
#[test]
fn a_delete_shows_what_the_store_removed_with_the_key() {
    let mut app = App::disconnected(
        Box::new(KeyContext {
            host: "pc.example.com",
            notes: vec![WENT.to_string()],
            profile: None,
        }),
        "vm",
        None,
        None,
        common::config(),
    );
    app.handle(Key::Char('d'));
    app.handle(Key::Char('y'));
    let frame = app.snapshot(80, 16).unwrap();
    assert!(
        frame.contains("removed backup-reader; removed /state/nutsh/secrets/apikey_svc-backup@"),
        "{frame}"
    );
    assert!(
        frame.contains(
            "if it held the password of user apikey_svc-backup instead, store that again"
        ),
        "{frame}"
    );
}

/// After a login the same two lines are the status, which is one line: they are joined as two
/// notes are, and not run together. Behind the table the Contexts screen keeps them as lines.
#[tokio::test]
async fn a_login_shows_what_the_store_removed_with_the_key() {
    let pc = MockPc::builder().start().await;
    let mut app = App::disconnected(
        Box::new(KeyContext {
            host: "pc.example.com",
            notes: vec![WENT.to_string()],
            profile: Some(common::profile(&pc)),
        }),
        "vm",
        None,
        None,
        common::config(),
    );
    app.handle(Key::Char('l'));
    for c in "secret".chars() {
        app.handle(Key::Char(c));
    }
    app.handle(Key::Enter);
    common::finish_connect(&mut app).await;
    assert_eq!(app.mode, Mode::Table);
    assert_eq!(
        app.status.as_deref(),
        Some(WENT.replace('\n', "; ").as_str())
    );
    assert_eq!(app.screen.message.as_deref(), Some(WENT));
    // The status is cut where its room ends; what matters in the frame is the seam.
    let frame = app.snapshot(200, 16).unwrap();
    assert!(
        frame.contains("this API key was read from; if it held the password of user"),
        "{frame}"
    );
}
