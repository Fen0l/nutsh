//! The confirm over an edit form: what it says of the edit, and what that never costs.
//!
//! The lines under the question are the newest thing in the box and the least important one.
//! The question, the field a name is typed into and the rows a bulk action touches were there
//! first, and a short terminal takes the change lines before it takes any of those.

mod common;

use nutsh_mockpc::MockPc;
use nutsh_tui::app::{Config, Mode};
use nutsh_tui::{App, Key};

fn demo() -> nutsh_mockpc::Store {
    nutsh_mockpc::demo::store(nutsh_mockpc::demo::DEMO, common::now()).unwrap()
}

/// The clusters table of the demo estate, with the update's form open on the first row.
async fn cluster_form(pc: &MockPc, config: Config) -> App {
    let session = common::session(pc).await;
    let mut app = App::open(session, Box::new(common::NoContexts), "clusters", config).unwrap();
    common::settle(&mut app).await;
    common::settle_names(&mut app).await;
    app.handle(Key::Char('a'));
    assert_eq!(app.mode, Mode::Menu);
    for _ in 0..app.menu_actions().len() {
        if app.menu_selected_action() == Some("update") {
            break;
        }
        app.handle(Key::Down);
    }
    assert_eq!(app.menu_selected_action(), Some("update"));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Fields);
    app
}

/// The lines of the frame that are inside the confirm box, by column: the frame is one cell a
/// character here, and a byte offset would not be.
fn boxed(frame: &str) -> Vec<String> {
    let lines: Vec<Vec<char>> = frame.lines().map(|l| l.chars().collect()).collect();
    let title: Vec<char> = "╭ confirm ".chars().collect();
    let (top, left) = lines
        .iter()
        .enumerate()
        .find_map(|(y, l)| Some((y, l.windows(title.len()).position(|w| w == title)?)))
        .unwrap_or_else(|| panic!("no confirm box: {frame}"));
    let right = left
        + lines[top][left..]
            .iter()
            .position(|c| *c == '╮')
            .expect("the box's corner");
    let mut out = Vec::new();
    for line in &lines[top + 1..] {
        if line.get(left) != Some(&'│') {
            break;
        }
        let inner: String = line[left + 1..right].iter().collect();
        out.push(inner.trim().to_string());
    }
    out
}

fn puts(pc: &MockPc) -> usize {
    pc.requests().iter().filter(|r| r.method == "PUT").count()
}

/// A rule that makes every update type the row's name: the confirm then has a field to type
/// into, and that field is what a short terminal must not lose to the change lines.
fn typed() -> Config {
    common::config_with_guardrails(
        "[[guardrails]]\nactions = [\"update\"]\nconfirm = \"type-name\"\n",
    )
}

/// Wherever the field a name is typed into was on the frame before the confirm listed the
/// edit, it still is: the change lines get the rows that are left, and say how many of them
/// there was no room for.
#[tokio::test]
async fn the_typed_name_is_on_screen_at_every_height_it_was() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = cluster_form(&pc, typed()).await;
    let name = app.form.as_ref().unwrap().value("name").to_string();
    // Every field changed, so there are more change lines than a short body has rows.
    app.handle(Key::Char('x'));
    let names: Vec<&str> = app
        .form
        .as_ref()
        .unwrap()
        .fields
        .iter()
        .map(|f| f.name)
        .collect();
    let mut documents = 0;
    for name in &names[1..] {
        app.handle(Key::Down);
        // The fields the row has a document for; the others opened empty and stay so.
        if !app.form.as_ref().unwrap().value(name).ends_with('}') {
            continue;
        }
        documents += 1;
        app.handle(Key::End);
        app.handle(Key::Backspace);
        for ch in ",\"marker\":7}".chars() {
            app.handle(Key::Char(ch));
        }
    }
    assert_eq!(documents, 3, "nodes, config and network: {names:?}");
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    for ch in "abc".chars() {
        app.handle(Key::Char(ch));
    }
    for (width, height) in [(120, 24), (100, 16), (100, 14), (100, 13)] {
        let frame = app.snapshot(width, height).unwrap();
        let lines = boxed(&frame);
        assert!(
            lines.iter().any(|l| l == "abc█"),
            "{width}x{height}: what is typed is drawn: {frame}"
        );
        assert!(
            lines[0].ends_with("Type the name to confirm:"),
            "{width}x{height}: and so is the question, whole: {frame}"
        );
    }
    let tall = boxed(&app.snapshot(120, 24).unwrap());
    assert_eq!(
        tall[1..5],
        [
            format!("Name: {name}x (now {name})"),
            "Nodes › marker: 7".to_string(),
            "Config › marker: 7".to_string(),
            "Network › marker: 7".to_string(),
        ],
        "with room, every change is listed"
    );
    // Eight body rows: the question, two of the four changes, the count of the rest, the field.
    let short = boxed(&app.snapshot(100, 16).unwrap());
    assert_eq!(
        short[1..],
        [
            format!("Name: {name}x (now {name})"),
            "Nodes › marker: 7".to_string(),
            "… and 2 more".to_string(),
            "abc█".to_string(),
        ],
        "without, the ones that fit and how many did not"
    );
    app.handle(Key::Esc);
    assert_eq!(puts(&pc), 0);
}

/// A form sent as it opened says so in one line. Four documents cut at the edge of the box
/// say nothing, and three of them without the word that marks them as untouched say the
/// opposite.
#[tokio::test]
async fn an_untouched_form_of_several_fields_is_one_line() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = cluster_form(&pc, common::config()).await;
    let name = app.form.as_ref().unwrap().value("name").to_string();
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let frame = app.snapshot(140, 24).unwrap();
    let lines = boxed(&frame);
    assert_eq!(
        lines,
        [
            format!("Update cluster {name}? [y/N]"),
            "nothing changed: 4 fields are sent as they are".to_string(),
        ],
        "{frame}"
    );
    let settings = common::settings(&pc);
    settings.bind(|| insta::assert_snapshot!("cluster_update_untouched", frame));
    app.handle(Key::Char('n'));
    assert_eq!(puts(&pc), 0);
}

/// One field changed is one line, beside what it replaces, and the fields left alone are not
/// listed with it.
#[tokio::test]
async fn one_changed_field_is_the_one_line() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = cluster_form(&pc, common::config()).await;
    let name = app.form.as_ref().unwrap().value("name").to_string();
    app.handle(Key::Char('-'));
    app.handle(Key::Char('2'));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let frame = app.snapshot(140, 24).unwrap();
    assert_eq!(
        boxed(&frame),
        [
            format!("Update cluster {name}? [y/N]"),
            format!("Name: {name}-2 (now {name})"),
        ],
        "{frame}"
    );
    let settings = common::settings(&pc);
    settings.bind(|| insta::assert_snapshot!("cluster_update_one_change", frame));
    app.handle(Key::Char('n'));
    assert_eq!(puts(&pc), 0);
}

/// A document is compared as what it says, not as how it is spaced, and a change inside one
/// is named by where it is: the head of a two thousand character line is the same for a
/// changed document as for an untouched one.
#[tokio::test]
async fn a_change_inside_a_document_is_named_by_its_place() {
    let pc = MockPc::builder()
        .store(demo())
        .honours_filter()
        .start()
        .await;
    let mut app = cluster_form(&pc, common::config()).await;
    let form = app.form.as_ref().unwrap();
    let at = form
        .fields
        .iter()
        .position(|f| f.name == "nodes")
        .expect("the nodes document");
    let nodes = form.value("nodes").to_string();
    assert!(nodes.ends_with('}'), "an object: {nodes}");
    for _ in 0..at {
        app.handle(Key::Down);
    }
    // A space after the document: the same JSON, so the same request.
    app.handle(Key::End);
    app.handle(Key::Char(' '));
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let lines = boxed(&app.snapshot(140, 24).unwrap());
    assert_eq!(
        lines[1..],
        ["nothing changed: 4 fields are sent as they are"],
        "spacing is not a change"
    );
    app.handle(Key::Char('n'));

    // One key added at the end of the same document.
    let mut app = cluster_form(&pc, common::config()).await;
    for _ in 0..at {
        app.handle(Key::Down);
    }
    app.handle(Key::End);
    app.handle(Key::Backspace);
    for ch in ",\"marker\":7}".chars() {
        app.handle(Key::Char(ch));
    }
    app.handle(Key::Enter);
    assert_eq!(app.mode, Mode::Confirm);
    let frame = app.snapshot(140, 24).unwrap();
    let lines = boxed(&frame);
    assert_eq!(lines[1..], ["Nodes › marker: 7"], "{frame}");
    assert!(
        !frame.contains("$objectType"),
        "and the document itself is not printed: {frame}"
    );
    app.handle(Key::Char('n'));
    assert_eq!(puts(&pc), 0);
}
