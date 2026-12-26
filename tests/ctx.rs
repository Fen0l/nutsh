use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use nutsh_mockpc::MockPc;

struct Env {
    _dir: tempfile::TempDir,
    config: PathBuf,
    state: PathBuf,
}

impl Env {
    fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        Env {
            config: dir.path().join("config.toml"),
            state: dir.path().join("state"),
            _dir: dir,
        }
    }

    /// The binary against this env's config and state, with every `NUTSH_*` input cleared and
    /// no stdin. Null stdin is what makes the "no terminal to prompt at" branch deterministic:
    /// otherwise a test run from a terminal inherits one and blocks on the prompt.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nutsh"));
        cmd.args(args)
            .env("NUTSH_CONFIG", &self.config)
            .env("XDG_STATE_HOME", &self.state)
            .env("NUTSH_KEYRING", "0")
            .env_remove("NUTSH_CONTEXT")
            .env_remove("NUTSH_HOST")
            .env_remove("NUTSH_USERNAME")
            .env_remove("NUTSH_PORT")
            .env_remove("NUTSH_PASSWORD")
            .env_remove("NUTSH_API_KEY")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, args: &[&str], password: Option<&str>) -> Output {
        let mut cmd = self.cmd(args);
        if let Some(p) = password {
            cmd.env("NUTSH_PASSWORD", p);
        }
        cmd.output().expect("run nutsh")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args, None);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{:?}\n{}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn fails(&self, args: &[&str], password: Option<&str>) -> String {
        let out = self.run(args, password);
        assert_eq!(
            out.status.code(),
            Some(3),
            "{:?}\n{}",
            args,
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).to_string()
    }

    fn config_text(&self) -> String {
        std::fs::read_to_string(&self.config).unwrap_or_default()
    }
}

#[test]
fn add_list_show_use_remove() {
    let e = Env::new();
    e.ok(&[
        "ctx",
        "add",
        "lab",
        "--host",
        "pc.lab",
        "--username",
        "admin",
        "--cluster",
        "prod-01",
        "--insecure",
        "--write",
    ]);
    let text = e.config_text();
    assert!(text.contains("current_context = \"lab\""), "{text}");
    assert!(
        text.contains("[contexts.lab]")
            && text.contains("verify_tls = false")
            && text.contains("cluster = \"prod-01\""),
        "{text}"
    );
    assert!(!text.contains("password"));

    e.ok(&[
        "ctx",
        "add",
        "prod",
        "--host",
        "pc.prod",
        "--username",
        "svc",
        "--readonly",
    ]);
    assert!(
        e.config_text().contains("current_context = \"lab\""),
        "adding a second context must not change current"
    );

    let list = e.ok(&["ctx", "list"]);
    let lab = list
        .lines()
        .find(|l| l.contains(" lab "))
        .unwrap_or_else(|| panic!("{list}"));
    assert!(lab.starts_with('*'), "{lab}");
    for col in [
        "pc.lab",
        "admin",
        "prod-01",
        "insecure",
        "read-write",
        "none",
    ] {
        assert!(lab.contains(col), "missing {col} in {lab}");
    }
    let prod = list.lines().find(|l| l.contains(" prod ")).unwrap();
    assert!(
        prod.contains("read-only") && prod.contains("verify"),
        "{prod}"
    );

    let show = e.ok(&["ctx", "show", "prod"]);
    assert!(
        show.contains("host = \"pc.prod\"") && show.contains("readonly = true"),
        "{show}"
    );
    assert!(!show.contains("password"));

    e.ok(&["ctx", "use", "prod"]);
    assert!(e.config_text().contains("current_context = \"prod\""));
    // `show` with no NAME honours the global `-c` (which `NUTSH_CONTEXT` also feeds) rather
    // than jumping straight to current_context.
    let by_flag = e.ok(&["ctx", "show", "-c", "lab"]);
    assert!(by_flag.contains("host = \"pc.lab\""), "{by_flag}");
    assert!(
        e.fails(&["ctx", "use", "nope"], None)
            .contains("unknown context nope")
    );

    assert!(
        e.fails(
            &["ctx", "add", "prod", "--host", "x", "--username", "y"],
            None
        )
        .contains("--force")
    );
    e.ok(&[
        "ctx",
        "add",
        "prod",
        "--host",
        "pc.prod2",
        "--username",
        "svc",
        "--force",
    ]);
    assert!(e.config_text().contains("pc.prod2"));
    assert!(
        e.fails(
            &["ctx", "add", "bad name", "--host", "x", "--username", "y"],
            None
        )
        .contains("invalid context name")
    );

    e.ok(&["ctx", "remove", "prod"]);
    let text = e.config_text();
    assert!(!text.contains("[contexts.prod]"), "{text}");
    assert!(
        !text.contains("current_context"),
        "removing the current context clears it:\n{text}"
    );
    assert!(
        e.fails(&["ctx", "show", "prod"], None)
            .contains("unknown context prod")
    );
}

/// A config file with a password in it is refused - and the refusal never repeats the
/// password. The error goes to stderr and into a TUI frame, so quoting the line it sits on
/// would put the secret in both, and a half-typed password (an unterminated string) is exactly
/// the line the parser wants to quote.
#[test]
fn a_password_in_the_config_is_refused_without_being_echoed() {
    let e = Env::new();
    for text in [
        "[contexts.lab]\nhost = \"pc.lab\"\nusername = \"admin\"\npassword = \"hunter2\"\n",
        "[contexts.lab]\nhost = \"pc.lab\"\nusername = \"admin\"\npassword = \"hunter2\n",
        "password = \"hunter2\"\n[contexts.lab]\nhost = \"pc.lab\"\nusername = \"admin\"\n",
        "current_context = \"hunter2\n",
    ] {
        std::fs::write(&e.config, text).unwrap();
        let out = e.run(&["ctx", "list"], None);
        assert_eq!(out.status.code(), Some(3), "{text:?} was accepted");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("hunter2"), "{text:?} leaked: {stderr}");
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("hunter2"),
            "{text:?}"
        );
        assert!(stderr.contains("config.toml"), "{stderr}");
    }
}

#[test]
fn check_without_any_context_explains() {
    let e = Env::new();
    let err = e.fails(&["--check", "--plain-http"], Some("x"));
    assert!(err.contains("no context selected"), "{err}");
    assert!(err.contains("config.toml"), "{err}");
}

#[cfg(unix)]
#[test]
fn config_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    e.ok(&[
        "ctx",
        "add",
        "lab",
        "--host",
        "pc.lab",
        "--username",
        "admin",
    ]);
    assert_eq!(
        std::fs::metadata(&e.config).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// `--force` onto a different account must not orphan the old account's stored password: the
/// context can no longer reach it, so nothing ever would.
#[test]
fn force_repoints_context_and_drops_the_old_secret() {
    let e = Env::new();
    e.ok(&["ctx", "add", "x", "--host", "pc.x", "--username", "admin"]);
    let dir = e.state.join("nutsh").join("secrets");
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("admin@pc.x_9440");
    std::fs::write(&old, "s3cret").unwrap();
    assert_eq!(secret_column(&e.ok(&["ctx", "list"]), "x"), "file");

    e.ok(&[
        "ctx",
        "add",
        "x",
        "--host",
        "pc.x",
        "--username",
        "other",
        "--force",
    ]);
    assert!(!old.exists(), "the old account's password was orphaned");
    let list = e.ok(&["ctx", "list"]);
    assert_eq!(secret_column(&list, "x"), "none", "{list}");
}

/// The SECRET column of the row for `name`. The `*` marker on the current context is its own
/// whitespace-separated column, so the name is either the first field or the second.
fn secret_column(list: &str, name: &str) -> String {
    let row = list
        .lines()
        .skip(1)
        .find(|l| {
            let mut cols = l.split_whitespace();
            match cols.next() {
                Some("*") => cols.next() == Some(name),
                first => first == Some(name),
            }
        })
        .unwrap_or_else(|| panic!("no row for {name} in:\n{list}"));
    row.split_whitespace().last().unwrap_or("").to_string()
}

fn add_mock_context(e: &Env, pc: &MockPc, name: &str, cluster: Option<&str>) {
    let host = pc.host();
    let port = pc.port().to_string();
    let mut args = vec![
        "ctx",
        "add",
        name,
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "admin",
    ];
    if let Some(c) = cluster {
        args.extend(["--cluster", c]);
    }
    e.ok(&args);
}

/// The Secret Service is on by default on Linux, so a machine without one - no session bus,
/// a container, WSL - must still store the password, in the file, and without waiting on a
/// bus that will never answer.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_falls_back_to_the_file_when_no_secret_service_answers() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", None);
    let no_bus = format!("unix:path={}", e.state.join("no-bus").display());
    let started = std::time::Instant::now();
    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "ctx", "login", "lab"])
            .env_remove("NUTSH_KEYRING")
            .env("DBUS_SESSION_BUS_ADDRESS", &no_bus)
            .env("NUTSH_PASSWORD", "secret")
            .output()
            .expect("run nutsh")
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("in file"), "{stdout}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "the fallback waited {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_verifies_and_stores_then_check_uses_it() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", Some("lab-cluster"));

    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "ctx", "login", "lab"], Some("wrong"))
    });
    assert!(err.contains("rejected"), "{err}");
    let secrets = e.state.join("nutsh").join("secrets");
    assert!(
        std::fs::read_dir(&secrets)
            .map(|d| d.count() == 0)
            .unwrap_or(true),
        "nothing may be stored after a failed login"
    );

    let msg = tokio::task::block_in_place(|| {
        let out = e.run(&["--plain-http", "ctx", "login", "lab"], Some("secret"));
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    });
    assert!(
        msg.contains("file"),
        "must say the file backend was used: {msg}"
    );
    let secret_file = secrets.join(format!("admin@{}_{}", pc.host(), pc.port()));
    assert_eq!(std::fs::read_to_string(&secret_file).unwrap(), "secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&secret_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let list = tokio::task::block_in_place(|| e.ok(&["ctx", "list"]));
    assert_eq!(secret_column(&list, "lab"), "file", "{list}");

    let out = tokio::task::block_in_place(|| {
        e.run(&["--plain-http", "--check", "--context", "lab"], None)
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let header = stdout.lines().next().unwrap();
    assert!(header.starts_with("context lab"), "{header}");
    assert!(
        header.contains("cluster lab-cluster (0006158a-2f0d-4d5a-8e2d-000000000010)"),
        "{header}"
    );

    // The same run with no flag at all: NUTSH_CONTEXT must pick the context.
    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "--check"])
            .env("NUTSH_CONTEXT", "lab")
            .output()
            .expect("run nutsh")
    });
    assert_eq!(
        out.status.code(),
        Some(0),
        "NUTSH_CONTEXT must select the context: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    tokio::task::block_in_place(|| e.ok(&["ctx", "remove", "lab"]));
    assert!(
        !secret_file.exists(),
        "remove must delete the stored password"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_reports_missing_and_ambiguous_clusters() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_mock_context(&e, &pc, "bad", Some("nope"));
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &["--plain-http", "--check", "--context", "bad"],
            Some("secret"),
        )
    });
    assert!(
        err.contains("not found") && err.contains("lab-cluster"),
        "{err}"
    );

    let amb = MockPc::builder()
        .fixtures(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/crates/mockpc/fixtures-ambiguous"
        ))
        .start()
        .await;
    add_mock_context(&e, &amb, "amb", Some("lab-cluster"));
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &["--plain-http", "--check", "--context", "amb"],
            Some("secret"),
        )
    });
    assert!(
        err.contains("ambiguous") && err.contains("000000000011"),
        "{err}"
    );
}

/// A password the store has but the Prism Central rejects looks, from the user's side, exactly
/// like a missing one; both must name the command that fixes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stored_password_that_stops_working_points_to_login() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", None);
    let dir = e.state.join("nutsh").join("secrets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("admin@{}_{}", pc.host(), pc.port())),
        "stale",
    )
    .unwrap();
    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "--check", "--context", "lab"], None)
    });
    // "rejected" is what separates this from the there-is-no-password message, which names
    // the same command.
    assert!(
        err.contains("stored password for lab rejected")
            && err.contains("run `nutsh ctx login lab`"),
        "{err}"
    );
}

/// A 403 on the cluster list means the PC knows this account and will not let it list
/// clusters. The password is proven, so login must store it: otherwise no read-restricted
/// account could ever log in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_accepts_forbidden_as_verified() {
    let pc = MockPc::builder()
        .forbid_namespace("clustermgmt")
        .start()
        .await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", None);
    let msg = tokio::task::block_in_place(|| {
        let out = e.run(&["--plain-http", "ctx", "login", "lab"], Some("secret"));
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    });
    assert!(msg.contains("not permitted"), "{msg}");
    let stored =
        e.state
            .join("nutsh")
            .join("secrets")
            .join(format!("admin@{}_{}", pc.host(), pc.port()));
    assert_eq!(std::fs::read_to_string(&stored).unwrap(), "secret");
}

/// `-u` moves the effective account, and login must key the secret off that same account, or
/// it writes a password that connecting will never read back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_stores_under_the_username_override() {
    let pc = MockPc::builder()
        .credentials("other", "secret")
        .start()
        .await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", None);
    tokio::task::block_in_place(|| {
        let out = e.run(
            &["--plain-http", "ctx", "login", "lab", "-u", "other"],
            Some("secret"),
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
    let stored =
        e.state
            .join("nutsh")
            .join("secrets")
            .join(format!("other@{}_{}", pc.host(), pc.port()));
    assert_eq!(std::fs::read_to_string(&stored).unwrap(), "secret");

    // The context's own account was never written, and connecting under `-u other` finds the
    // key login wrote without any NUTSH_PASSWORD.
    assert!(
        !e.state
            .join("nutsh")
            .join("secrets")
            .join(format!("admin@{}_{}", pc.host(), pc.port()))
            .exists()
    );
    let out = tokio::task::block_in_place(|| {
        e.run(
            &[
                "--plain-http",
                "--check",
                "--context",
                "lab",
                "--username",
                "other",
            ],
            None,
        )
    });
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `ctx login --host` has no context to key a password against; say so instead of resolving
/// to some unrelated current context.
#[test]
fn login_refuses_host_flag() {
    let e = Env::new();
    let err = e.fails(&["ctx", "login", "-H", "pc.lab", "-u", "admin"], Some("x"));
    assert!(err.contains("not --host"), "{err}");
}

/// A PC that serves older API versions: login verifies at the version clustermgmt answers,
/// and `--check` shows the step-down and the PC version.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_and_check_step_down_to_the_versions_the_pc_serves() {
    let pc = MockPc::builder()
        .serve_versions("clustermgmt", &["v4.0"])
        .serve_versions("vmm", &["v4.1", "v4.0"])
        .start()
        .await;
    let e = Env::new();
    add_mock_context(&e, &pc, "old", Some("lab-cluster"));
    tokio::task::block_in_place(|| {
        let out = e.run(&["--plain-http", "ctx", "login", "old"], Some("secret"));
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
    let stdout =
        tokio::task::block_in_place(|| e.ok(&["--plain-http", "--check", "--context", "old"]));
    let header = stdout.lines().next().unwrap_or("");
    assert!(header.starts_with("context old"), "{header}");
    assert!(header.contains("pc.2024.3"), "{header}");
    assert!(header.contains("lab-cluster"), "{header}");
    let columns = |namespace: &str| -> Vec<String> {
        stdout
            .lines()
            .map(|l| l.split_whitespace().map(str::to_string).collect::<Vec<_>>())
            .find(|c| c.first().map(String::as_str) == Some(namespace))
            .unwrap_or_else(|| panic!("no row for {namespace} in:\n{stdout}"))
    };
    assert_eq!(
        columns("clustermgmt"),
        ["clustermgmt", "v4.0", "(catalog", "v4.4)", "ok"]
    );
    assert_eq!(columns("vmm"), ["vmm", "v4.1", "(catalog", "v4.3)", "ok"]);
}

/// A PC that answers at no version of clustermgmt: the password was never put to the PC, so
/// login must say it could not verify rather than store an unproven credential.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_refuses_a_pc_that_serves_no_clustermgmt() {
    let pc = MockPc::builder()
        .serve_versions("clustermgmt", &[])
        .start()
        .await;
    let e = Env::new();
    add_mock_context(&e, &pc, "x", None);
    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "ctx", "login", "x"], Some("secret"))
    });
    assert!(
        err.contains("cannot verify") && err.contains("not served at"),
        "{err}"
    );
    let secrets = e.state.join("nutsh").join("secrets");
    assert!(
        std::fs::read_dir(&secrets)
            .map(|d| d.count() == 0)
            .unwrap_or(true),
        "nothing may be stored when the password could not be verified"
    );
}

/// A `current_context` naming nothing marks no row, and a list where nothing is marked looks
/// exactly like a list where nothing was ever selected. The file still loads - that is what
/// makes it repairable - so `ctx list` is where the pointer gets named, along with the command
/// that rewrites it.
#[test]
fn list_names_a_current_context_that_points_at_nothing() {
    let e = Env::new();
    e.ok(&[
        "ctx",
        "add",
        "lab",
        "--host",
        "10.0.0.1",
        "--username",
        "admin",
    ]);
    let text = e.config_text().replace("lab\"", "gone\"");
    assert!(text.contains("current_context = \"gone\""), "{text}");
    std::fs::write(&e.config, text).unwrap();

    let out = e.ok(&["ctx", "list"]);
    assert!(out.contains("lab"), "the rows are still there: {out}");
    assert!(!out.contains('*'), "nothing is marked current: {out}");
    assert!(
        out.contains("current_context gone names no context"),
        "{out}"
    );
    assert!(out.contains("nutsh ctx use <name>"), "{out}");

    // And the advice works: the pointer is repaired without editing the file by hand.
    e.ok(&["ctx", "use", "lab"]);
    let out = e.ok(&["ctx", "list"]);
    assert!(out.contains("* lab"), "{out}");
    assert!(!out.contains("names no context"), "{out}");
}

/// A context that may write, on the mock, with the admin's password already in the store.
fn add_writer(e: &Env, pc: &MockPc, name: &str) {
    let host = pc.host();
    let port = pc.port().to_string();
    e.ok(&[
        "ctx",
        "add",
        name,
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "admin",
        "--write",
    ]);
    let dir = e.state.join("nutsh").join("secrets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("admin@{host}_{port}")), "secret").unwrap();
}

/// Where the file store keeps the API key of `account` on this mock: a directory of its own,
/// which no user name can spell.
fn key_file(e: &Env, pc: &MockPc, account: &str) -> PathBuf {
    e.state
        .join("nutsh")
        .join("secrets")
        .join("apikey")
        .join(format!("{account}@{}_{}", pc.host(), pc.port()))
}

/// The whole life of a key: an account that may write creates it for a service account, the
/// value goes to the secret store and nowhere else, the new context authenticates with it in
/// its own header, and revoking it takes the context and the stored value with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_is_created_stored_used_and_revoked() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");

    let out = tokio::task::block_in_place(|| {
        e.run(
            &[
                "--plain-http",
                "ctx",
                "key",
                "create",
                "svc",
                "--from",
                "admin",
                "--service-account",
                "svc-backup",
            ],
            None,
        )
    });
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");

    let stored = key_file(&e, &pc, "svc-backup");
    let key = std::fs::read_to_string(&stored).expect("the key is in the secret store");
    assert_eq!(key.len(), 32, "the value the Prism Central returned");
    for place in [&stdout, &stderr, &e.config_text()] {
        assert!(
            !place.contains(&key),
            "the key value was written out: {place}"
        );
    }
    let created = pc
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/keys"))
        .expect("one key was created");
    assert_eq!(
        created.body.as_ref().and_then(|b| b["name"].as_str()),
        Some("nutsh-svc")
    );

    let shown = tokio::task::block_in_place(|| e.ok(&["ctx", "show", "svc"]));
    assert!(shown.contains("auth = \"api-key\""), "{shown}");
    assert!(shown.contains("username = \"svc-backup\""), "{shown}");
    assert!(shown.contains("readonly = true"), "{shown}");

    let before = pc.requests().len();
    let out = tokio::task::block_in_place(|| {
        e.run(&["--plain-http", "--check", "--context", "svc"], None)
    });
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = &pc.requests()[before..];
    assert_eq!(run[0].header("x-ntnx-api-key"), Some(key.as_str()));
    assert!(
        run.iter().all(|r| r.header("authorization").is_none()),
        "a key context never sends Basic"
    );

    let out = tokio::task::block_in_place(|| {
        e.run(
            &[
                "--plain-http",
                "ctx",
                "key",
                "revoke",
                "svc",
                "--from",
                "admin",
            ],
            None,
        )
    });
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        pc.requests()
            .iter()
            .any(|r| r.method == "POST" && r.path.ends_with("/$actions/revoke")),
        "the key was revoked on the Prism Central"
    );
    assert!(!stored.exists(), "the stored key went with the context");
    assert!(!e.config_text().contains("[contexts.svc]"));
}

/// Creating a key changes the Prism Central, so a context that may not write is refused
/// before anything is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_context_cannot_create_a_key() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_mock_context(&e, &pc, "admin", None);
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &[
                "--plain-http",
                "ctx",
                "key",
                "create",
                "svc",
                "--from",
                "admin",
                "--service-account",
                "svc-backup",
            ],
            Some("secret"),
        )
    });
    assert!(err.contains("read-only"), "{err}");
    assert!(pc.requests().is_empty(), "nothing was sent");
}

/// Only a service account holds an API key. A person's account named by mistake gets no key
/// and no context.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_is_only_created_for_a_service_account() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &[
                "--plain-http",
                "ctx",
                "key",
                "create",
                "svc",
                "--from",
                "admin",
                "--service-account",
                "nutanix",
            ],
            None,
        )
    });
    assert!(err.contains("not a service account"), "{err}");
    assert!(pc.requests().iter().all(|r| r.method == "GET"));
    assert!(!e.config_text().contains("[contexts.svc]"));
}

/// `--force` is what the certificate advice tells a user to run, so it must not turn a key
/// context back into a password context, nor drop its skin.
#[test]
fn force_keeps_what_no_flag_sets() {
    let e = Env::new();
    e.ok(&[
        "ctx",
        "add",
        "x",
        "--host",
        "pc.x",
        "--username",
        "svc",
        "--auth",
        "api-key",
    ]);
    let pinned = e
        .config_text()
        .replace("auth = \"api-key\"", "auth = \"api-key\"\nskin = \"mono\"");
    std::fs::write(&e.config, pinned).unwrap();
    e.ok(&[
        "ctx",
        "add",
        "x",
        "--host",
        "pc.x",
        "--username",
        "svc",
        "--insecure",
        "--force",
    ]);
    let shown = e.ok(&["ctx", "show", "x"]);
    assert!(shown.contains("auth = \"api-key\""), "{shown}");
    assert!(shown.contains("skin = \"mono\""), "{shown}");
}

/// A key context logs in with a key: asked for by its own name, taken from its own variable,
/// and a password in the environment is never sent in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_on_a_key_context_takes_the_key_and_never_the_password() {
    let pc = MockPc::builder()
        .api_key("0123456789abcdef0123456789abcdef")
        .start()
        .await;
    let e = Env::new();
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    // Only a password in the environment: there is no key to send, and nobody to ask.
    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "ctx", "login", "svc"], Some("secret"))
    });
    assert!(err.contains("NUTSH_API_KEY"), "{err}");
    assert!(pc.requests().is_empty(), "the password went nowhere");

    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "ctx", "login", "svc"])
            .env("NUTSH_API_KEY", "0123456789abcdef0123456789abcdef")
            .output()
            .expect("run nutsh")
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("stored API key for svc"), "{stdout}");
}

/// The secret store keys a stored key on the service account and the Prism Central, so two
/// contexts on one account would share one stored value. The second is refused, and so is
/// replacing a context whose key would otherwise stay valid with nothing left to name it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_context_holds_the_key_of_one_service_account() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let create = |name: &'static str, force: bool| {
        let mut args = vec![
            "--plain-http",
            "ctx",
            "key",
            "create",
            name,
            "--from",
            "admin",
            "--service-account",
            "svc-backup",
        ];
        if force {
            args.push("--force");
        }
        tokio::task::block_in_place(|| e.run(&args, None))
    };
    assert_eq!(create("one", false).status.code(), Some(0));
    let created = |pc: &MockPc| {
        pc.requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/keys"))
            .count()
    };
    assert_eq!(created(&pc), 1);

    let second = create("two", false);
    let err = String::from_utf8_lossy(&second.stderr).to_string();
    assert_eq!(second.status.code(), Some(3), "{err}");
    assert!(err.contains("context one already holds a key"), "{err}");
    assert!(
        err.contains("`nutsh ctx key revoke one --from admin`"),
        "a created holder can be revoked, and the message says how: {err}"
    );

    let replaced = create("one", true);
    let err = String::from_utf8_lossy(&replaced.stderr).to_string();
    assert_eq!(replaced.status.code(), Some(3), "{err}");
    assert!(err.contains("revoke it first"), "{err}");
    assert_eq!(created(&pc), 1, "no second key was made");
}

/// A rule that denies the action in the creating context stops it like read-only does,
/// before anything is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guardrail_that_denies_stops_a_key_being_created() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let ruled = format!(
        "{}\n[[guardrails]]\ncontexts = [\"admin\"]\nkinds = [\"iam.authn.Key\"]\ndeny = true\nreason = \"keys are made in the console\"\n",
        e.config_text()
    );
    std::fs::write(&e.config, ruled).unwrap();
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &[
                "--plain-http",
                "ctx",
                "key",
                "create",
                "svc",
                "--from",
                "admin",
                "--service-account",
                "svc-backup",
            ],
            None,
        )
    });
    assert!(err.contains("keys are made in the console"), "{err}");
    assert!(pc.requests().is_empty(), "nothing was sent");
}

/// A key is stored apart from a password for the same account name. A key context that names
/// a person's account neither overwrites that person's stored password nor is ever handed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_and_a_password_for_one_account_name_are_stored_apart() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let pc = MockPc::builder().api_key(KEY).start().await;
    let e = Env::new();
    add_writer(&e, &pc, "home");
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "ops",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "admin",
        "--auth",
        "api-key",
    ]);
    let secrets = e.state.join("nutsh").join("secrets");
    let password = secrets.join(format!("admin@{host}_{port}"));

    // With only the password stored, the key context has nothing to send and says so.
    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "--check", "--context", "ops"], None)
    });
    assert!(err.contains("no stored API key"), "{err}");
    assert!(
        pc.requests().is_empty(),
        "the password was not sent as a key"
    );

    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "ctx", "login", "ops"])
            .env("NUTSH_API_KEY", KEY)
            .output()
            .expect("run nutsh")
    });
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&password).unwrap(), "secret");
    assert_eq!(
        std::fs::read_to_string(key_file(&e, &pc, "admin")).unwrap(),
        KEY
    );
}

/// `--readonly` refuses every mutation, and making a key is one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_readonly_flag_stops_a_key_being_created() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &[
                "--readonly",
                "--plain-http",
                "ctx",
                "key",
                "create",
                "svc",
                "--from",
                "admin",
                "--service-account",
                "svc-backup",
            ],
            None,
        )
    });
    assert!(err.contains("--readonly"), "{err}");
    assert!(pc.requests().is_empty(), "nothing was sent");
}

/// Revoking names one key: the one this context was made with. A key context added by hand
/// records none, and nothing is revoked on its behalf by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoke_takes_the_recorded_key_and_no_other() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let run = |args: &[&str]| tokio::task::block_in_place(|| e.run(args, None));
    let made = run(&[
        "--plain-http",
        "ctx",
        "key",
        "create",
        "svc",
        "--from",
        "admin",
        "--service-account",
        "svc-backup",
    ]);
    assert_eq!(made.status.code(), Some(0));
    assert!(e.config_text().contains("key_id = "), "{}", e.config_text());

    // The same context with what `ctx key create` recorded taken away.
    let recorded = e.config_text();
    let bare: String = recorded
        .lines()
        .filter(|l| !l.starts_with("key_id"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&e.config, bare).unwrap();
    let refused = run(&[
        "--plain-http",
        "ctx",
        "key",
        "revoke",
        "svc",
        "--from",
        "admin",
    ]);
    let err = String::from_utf8_lossy(&refused.stderr).to_string();
    assert_eq!(refused.status.code(), Some(3), "{err}");
    assert!(err.contains("records no key"), "{err}");
    assert!(
        !pc.requests()
            .iter()
            .any(|r| r.path.ends_with("/$actions/revoke")),
        "nothing was revoked by name"
    );

    std::fs::write(&e.config, recorded).unwrap();
    let revoked = run(&[
        "--plain-http",
        "ctx",
        "key",
        "revoke",
        "svc",
        "--from",
        "admin",
    ]);
    assert_eq!(
        revoked.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&revoked.stderr)
    );
    let hits = pc
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/$actions/revoke"))
        .count();
    assert_eq!(hits, 1, "one key, by its id");
}

// What follows holds the commands to what they say when a step fails halfway, and to never
// leaving a key valid on a Prism Central without saying which.

fn text(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// `ctx key create NAME --from admin --service-account svc-backup`, plus `extra`.
fn create_key(e: &Env, name: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "--plain-http",
        "ctx",
        "key",
        "create",
        name,
        "--from",
        "admin",
        "--service-account",
        "svc-backup",
    ];
    args.extend_from_slice(extra);
    tokio::task::block_in_place(|| e.run(&args, None))
}

/// `[lead] ctx key revoke NAME --from FROM`, with the writer's password in the environment
/// when `password` says so.
fn revoke_key(e: &Env, lead: &[&str], name: &str, from: &str, password: Option<&str>) -> Output {
    let mut args = lead.to_vec();
    args.extend_from_slice(&["--plain-http", "ctx", "key", "revoke", name, "--from", from]);
    tokio::task::block_in_place(|| e.run(&args, password))
}

/// The `key_id` the config file records for one context.
fn recorded_key_id(e: &Env, name: &str) -> Option<String> {
    let text = e.config_text();
    let section = text.split(&format!("[contexts.{name}]\n")).nth(1)?;
    section
        .lines()
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("key_id = \""))
        .map(|rest| rest.trim_end_matches('"').to_string())
}

fn posts_to(pc: &MockPc, suffix: &str) -> Vec<String> {
    pc.requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with(suffix))
        .map(|r| r.path)
        .collect()
}

/// A directory nothing can be created in or removed from, until this is dropped.
#[cfg(unix)]
struct Locked(PathBuf);

#[cfg(unix)]
impl Locked {
    fn mode(dir: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// `None` where the mode does not bind, which is root: the test has nothing to show there.
    fn new(dir: &std::path::Path) -> Option<Locked> {
        Locked::mode(dir, 0o555);
        let probe = dir.join(".probe");
        if std::fs::write(&probe, "").is_ok() {
            let _ = std::fs::remove_file(&probe);
            Locked::mode(dir, 0o700);
            return None;
        }
        Some(Locked(dir.to_path_buf()))
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        Locked::mode(&self.0, 0o700);
    }
}

/// The key exists on the Prism Central from the moment it answers. When the context cannot be
/// written afterwards, the error names the key, the account, the host and the key's id, and
/// what it says to do works: the id it printed is the one a revoke then takes.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_whose_context_could_not_be_written_is_named_with_its_id() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let Some(locked) = Locked::new(e.config.parent().unwrap()) else {
        return;
    };
    let out = create_key(&e, "svc", &[]);
    drop(locked);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{stderr}");
    assert_eq!(posts_to(&pc, "/keys").len(), 1, "the key was made");
    assert!(!e.config_text().contains("[contexts.svc]"));

    for word in ["nutsh-svc", "svc-backup", &pc.host(), "is valid there"] {
        assert!(stderr.contains(word), "{word} missing: {stderr}");
    }
    let id = stderr
        .split("(id ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .unwrap_or_else(|| panic!("no key id: {stderr}"))
        .to_string();
    let value = std::fs::read_to_string(key_file(&e, &pc, "svc-backup"))
        .expect("the value is where the message says it is");
    for place in [&stdout, &stderr] {
        assert!(
            !place.contains(&value),
            "the key value was printed: {place}"
        );
    }

    // Running the command again is the obvious next move and the one thing not to do: it
    // makes a second key, and the message says so.
    assert!(
        stderr.contains("running this command again instead creates a second key named nutsh-svc"),
        "{stderr}"
    );

    // What the message says to do: add the context by hand and give it the id.
    let (host, port) = (pc.host(), pc.port().to_string());
    assert!(stderr.contains("--auth api-key"), "{stderr}");
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let with_id = e.config_text().replace(
        "auth = \"api-key\"",
        &format!("auth = \"api-key\"\nkey_id = \"{id}\""),
    );
    std::fs::write(&e.config, with_id).unwrap();
    let out = revoke_key(&e, &[], "svc", "admin", None);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out).1);
    let revoked = posts_to(&pc, "/$actions/revoke");
    assert_eq!(revoked.len(), 1);
    assert!(revoked[0].contains(&id), "{revoked:?} does not name {id}");
}

/// The same when it is the secret store that refuses: the value is gone with the process, so
/// the message says the key is there, by id, and that it has to be revoked.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_that_could_not_be_stored_is_named_with_its_id() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let Some(locked) = Locked::new(&e.state.join("nutsh").join("secrets")) else {
        return;
    };
    let out = create_key(&e, "svc", &[]);
    drop(locked);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{stderr}");
    assert_eq!(posts_to(&pc, "/keys").len(), 1, "the key was made");
    for word in [
        "nutsh-svc",
        "svc-backup",
        &pc.host(),
        "is valid there",
        "could not be stored",
        "revoke",
    ] {
        assert!(stderr.contains(word), "{word} missing: {stderr}");
    }
    let id = stderr
        .split("(id ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .unwrap_or_else(|| panic!("no key id: {stderr}"));
    assert!(!id.is_empty(), "{stderr}");
    assert!(!e.config_text().contains("[contexts.svc]"));
}

/// The mirror: the Prism Central revoked the key and the context could not be removed. The
/// error says the key is revoked, by id, and names a command that still removes the context.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_key_whose_context_could_not_be_removed_says_it_was_revoked() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let id = recorded_key_id(&e, "svc").expect("a created context records its key");
    let Some(locked) = Locked::new(e.config.parent().unwrap()) else {
        return;
    };
    let out = revoke_key(&e, &[], "svc", "admin", None);
    drop(locked);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{stderr}");
    assert_eq!(posts_to(&pc, "/$actions/revoke").len(), 1);
    for word in [
        "nutsh-svc",
        id.as_str(),
        &pc.host(),
        "was revoked",
        "`nutsh ctx remove svc --keep-key`",
    ] {
        assert!(stderr.contains(word), "{word} missing: {stderr}");
    }
    assert!(e.config_text().contains("[contexts.svc]"));

    let sent = pc.requests().len();
    let out = e.ok(&["ctx", "remove", "svc", "--keep-key"]);
    assert!(out.contains("removed context svc"), "{out}");
    assert!(!e.config_text().contains("[contexts.svc]"));
    assert!(!key_file(&e, &pc, "svc-backup").exists());
    assert_eq!(pc.requests().len(), sent, "removing sends nothing");
}

/// A stored key that could not be deleted after a revoke is a warning about a key, and the
/// revoke and the removal still stand.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_key_that_could_not_be_deleted_is_a_warning_about_a_key() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let stored = key_file(&e, &pc, "svc-backup");
    let value = std::fs::read_to_string(&stored).expect("the key is stored");
    let Some(locked) = Locked::new(stored.parent().unwrap()) else {
        return;
    };
    let out = revoke_key(&e, &[], "svc", "admin", None);
    drop(locked);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("revoked key nutsh-svc"), "{stdout}");
    assert!(
        stderr.contains("warning: could not delete the stored API key"),
        "{stderr}"
    );
    assert!(stderr.contains("a stored key may remain there"), "{stderr}");
    assert!(!stderr.contains("password"), "{stderr}");
    assert!(!stderr.contains(&value) && !stdout.contains(&value));
    assert!(!e.config_text().contains("[contexts.svc]"));
}

/// Removing a context that records a created key would leave that key valid with nothing
/// left to name it, so it is refused with the way to revoke it. `--keep-key` is the explicit
/// way through: it says which key stays, and it revokes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_context_never_orphans_its_key_silently() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let id = recorded_key_id(&e, "svc").expect("a created context records its key");
    let sent = pc.requests().len();

    let err = e.fails(&["ctx", "remove", "svc"], None);
    assert!(
        err.contains("nutsh ctx key revoke svc --from CONTEXT"),
        "{err}"
    );
    assert!(err.contains("nutsh ctx remove svc --keep-key"), "{err}");
    assert!(err.contains(&pc.host()), "{err}");
    assert!(e.config_text().contains("[contexts.svc]"));
    assert!(key_file(&e, &pc, "svc-backup").exists());

    let out = e.ok(&["ctx", "remove", "svc", "--keep-key"]);
    assert!(out.contains("removed context svc"), "{out}");
    for word in ["nutsh-svc", id.as_str(), &pc.host(), "stays valid"] {
        assert!(out.contains(word), "{word} missing: {out}");
    }
    assert!(!e.config_text().contains("[contexts.svc]"));
    assert_eq!(
        pc.requests().len(),
        sent,
        "nothing was revoked on anyone's behalf"
    );

    // A key context added by hand records no key, so there is nothing to leave behind.
    e.ok(&[
        "ctx",
        "add",
        "byhand",
        "--host",
        "pc.example.com",
        "--username",
        "svc-other",
        "--auth",
        "api-key",
    ]);
    e.ok(&["ctx", "remove", "byhand"]);
}

/// `ctx add --force` keeps the recorded key while the context is still that account on that
/// Prism Central, and refuses to drop it when it is not, unless told to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_never_drops_a_recorded_key_silently() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let id = recorded_key_id(&e, "svc").expect("a created context records its key");
    let (host, port) = (pc.host(), pc.port().to_string());
    let sent = pc.requests().len();

    // The certificate advice: the same account, one more flag.
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--insecure",
        "--force",
    ]);
    assert_eq!(recorded_key_id(&e, "svc").as_deref(), Some(id.as_str()));

    // Another account, and the same one with the port left to its default.
    let other = [
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "somebody-else",
        "--force",
    ];
    let no_port = [
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--username",
        "svc-backup",
        "--force",
    ];
    for args in [&other[..], &no_port[..]] {
        let err = e.fails(args, None);
        assert!(
            err.contains("nutsh ctx key revoke svc --from CONTEXT"),
            "{err}"
        );
        assert!(err.contains("--keep-key"), "{err}");
        assert_eq!(recorded_key_id(&e, "svc").as_deref(), Some(id.as_str()));
        assert!(key_file(&e, &pc, "svc-backup").exists());
    }

    let mut kept = other.to_vec();
    kept.push("--keep-key");
    let out = e.ok(&kept);
    for word in [
        "added context svc",
        id.as_str(),
        host.as_str(),
        "stays valid",
    ] {
        assert!(out.contains(word), "{word} missing: {out}");
    }
    assert_eq!(recorded_key_id(&e, "svc"), None);
    assert_eq!(
        pc.requests().len(),
        sent,
        "nothing was revoked on anyone's behalf"
    );
}

/// The context that creates the key is not the one the key context replaces.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_context_never_replaces_the_context_that_made_it() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let before = e.config_text();
    let out = create_key(&e, "admin", &["--force"]);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("--from"), "{stderr}");
    assert!(pc.requests().is_empty(), "nothing was sent");
    assert_eq!(e.config_text(), before);
}

/// `--force` over a password context takes that context's stored password with it and says
/// so, because nothing would ever look it up again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_over_a_password_context_drops_its_password_and_says_so() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "old",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "bob",
    ]);
    let secrets = e.state.join("nutsh").join("secrets");
    let bob = secrets.join(format!("bob@{host}_{port}"));
    std::fs::write(&bob, "bobs-password").unwrap();

    let out = create_key(&e, "old", &["--force"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(!bob.exists(), "the replaced context's password is gone");
    assert!(
        stdout.contains(&format!("the password stored for bob@{host} was removed")),
        "{stdout}"
    );
    assert!(!stdout.contains("bobs-password") && !stderr.contains("bobs-password"));
}

/// Unless another context still reads that password: the one that made the key, for one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_keeps_a_password_another_context_still_uses() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "twin",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "admin",
    ]);
    let out = create_key(&e, "twin", &["--force"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let admin = e
        .state
        .join("nutsh")
        .join("secrets")
        .join(format!("admin@{host}_{port}"));
    assert_eq!(std::fs::read_to_string(admin).unwrap(), "secret");
    assert!(
        stdout.contains(&format!(
            "the password stored for admin@{host} is kept: context admin still uses it"
        )),
        "{stdout}"
    );
}

/// A key the Prism Central refuses is reported as a key, and it went out once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_key_is_called_a_key() {
    let pc = MockPc::builder()
        .api_key("0123456789abcdef0123456789abcdef")
        .start()
        .await;
    let e = Env::new();
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "--check", "--context", "svc"])
            .env("NUTSH_API_KEY", "ffffffffffffffffffffffffffffffff")
            .output()
            .expect("run nutsh")
    });
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("API key for svc rejected") && stderr.contains("`nutsh ctx login svc`"),
        "{stderr}"
    );
    assert!(!stderr.contains("password"), "{stderr}");
    let presented = pc
        .requests()
        .iter()
        .filter(|r| r.header("x-ntnx-api-key").is_some())
        .count();
    assert_eq!(presented, 1, "a refused key is presented once");
}

/// A key context with nothing stored says what is missing and names the variable it reads,
/// on stderr under `--snapshot` as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_context_with_no_key_names_the_key_and_its_variable() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let err = tokio::task::block_in_place(|| {
        e.fails(
            &[
                "--plain-http",
                "--snapshot",
                "--size",
                "100x12",
                "--context",
                "svc",
            ],
            None,
        )
    });
    assert!(err.contains("no stored API key for svc"), "{err}");
    assert!(err.contains("set NUTSH_API_KEY"), "{err}");
    assert!(
        !err.contains("NUTSH_PASSWORD") && !err.contains("password"),
        "{err}"
    );
    assert!(pc.requests().is_empty());
}

/// A variable that is set and empty is one that failed to expand. It is not a credential: the
/// stored one is used, and where there is none nothing is presented.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_variable_is_not_a_credential() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let pc = MockPc::builder().api_key(KEY).start().await;
    let e = Env::new();
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let stored = key_file(&e, &pc, "svc-backup");
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(&stored, KEY).unwrap();
    for empty in ["", "  "] {
        let before = pc.requests().len();
        let out = tokio::task::block_in_place(|| {
            e.cmd(&["--plain-http", "--check", "--context", "svc"])
                .env("NUTSH_API_KEY", empty)
                .output()
                .expect("run nutsh")
        });
        assert_eq!(out.status.code(), Some(0), "{}", text(&out).1);
        assert_eq!(
            pc.requests()[before].header("x-ntnx-api-key"),
            Some(KEY),
            "the stored key answered"
        );
    }

    add_mock_context(&e, &pc, "lab", None);
    let before = pc.requests().len();
    let err = tokio::task::block_in_place(|| {
        e.fails(&["--plain-http", "--check", "--context", "lab"], Some(""))
    });
    assert!(err.contains("no stored password for context lab"), "{err}");
    assert_eq!(pc.requests().len(), before, "nothing was presented");
}

/// The other direction of the two variables: a password context is never handed the key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_context_never_takes_the_key_variable() {
    let pc = MockPc::builder()
        .api_key("0123456789abcdef0123456789abcdef")
        .start()
        .await;
    let e = Env::new();
    add_mock_context(&e, &pc, "lab", None);
    for args in [
        &["--plain-http", "--check", "--context", "lab"][..],
        &["--plain-http", "ctx", "login", "lab"][..],
    ] {
        let out = tokio::task::block_in_place(|| {
            e.cmd(args)
                .env("NUTSH_API_KEY", "0123456789abcdef0123456789abcdef")
                .output()
                .expect("run nutsh")
        });
        let (_, stderr) = text(&out);
        assert_eq!(out.status.code(), Some(3), "{stderr}");
        assert!(stderr.contains("NUTSH_PASSWORD"), "{stderr}");
    }
    assert!(pc.requests().is_empty(), "the key went nowhere");
}

/// One stored key per service account and Prism Central holds for a context added by hand
/// too: a second one would share the first one's stored key.
#[test]
fn a_second_key_context_for_one_service_account_is_refused() {
    let e = Env::new();
    let add = |name: &'static str, extra: &[&'static str]| {
        let mut args = vec![
            "ctx",
            "add",
            name,
            "--host",
            "pc.example.com",
            "--username",
            "svc",
        ];
        args.extend_from_slice(extra);
        e.run(&args, None)
    };
    assert_eq!(add("one", &["--auth", "api-key"]).status.code(), Some(0));
    let second = add("two", &["--auth", "api-key"]);
    let (_, stderr) = text(&second);
    assert_eq!(second.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("context one already holds"), "{stderr}");
    // `one` records no key, so removing it is the way out, and a revoke would refuse.
    assert!(stderr.contains("`nutsh ctx remove one`"), "{stderr}");
    assert!(!stderr.contains("ctx key revoke"), "{stderr}");
    assert!(!e.config_text().contains("[contexts.two]"));
    // A password context for an account of that name shares nothing with it.
    assert_eq!(add("three", &[]).status.code(), Some(0));
    // And the holder itself can still be re-added.
    assert_eq!(
        add("one", &["--auth", "api-key", "--insecure", "--force"])
            .status
            .code(),
        Some(0)
    );
}

/// A holder added by hand records no key, so the refusal does not send the user to a revoke
/// that would refuse in turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_holder_added_by_hand_is_removed_not_revoked() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "one",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let out = create_key(&e, "two", &[]);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("context one already holds a key"),
        "{stderr}"
    );
    assert!(stderr.contains("`nutsh ctx remove one`"), "{stderr}");
    assert!(!stderr.contains("ctx key revoke"), "{stderr}");
    assert!(posts_to(&pc, "/keys").is_empty());
}

/// A holder that records the key made for it is not removed by a plain `ctx remove`, so the
/// refusal from `ctx add` sends its owner to the revoke, which is the command that works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_context_beside_a_created_key_is_sent_to_the_revoke() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "one", &[]).status.code(), Some(0));
    let (host, port) = (pc.host(), pc.port().to_string());
    let err = e.fails(
        &[
            "ctx",
            "add",
            "two",
            "--host",
            &host,
            "--port",
            &port,
            "--username",
            "svc-backup",
            "--auth",
            "api-key",
        ],
        None,
    );
    assert!(err.contains("context one already holds the key"), "{err}");
    assert!(
        err.contains("`nutsh ctx key revoke one --from CONTEXT`"),
        "{err}"
    );
    assert!(!err.contains("ctx remove"), "{err}");
    assert!(!e.config_text().contains("[contexts.two]"));
}

/// A key the Prism Central no longer has cannot be revoked. Nothing is removed, the answer
/// says nothing was revoked, and it names the one command that still removes the context,
/// since the plain remove refuses a context that records a key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_a_key_that_is_gone_names_the_way_to_remove_the_context() {
    const GONE: &str = "11111111-2222-4333-8444-555555555555";
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let with_id = e.config_text().replace(
        "auth = \"api-key\"",
        &format!("auth = \"api-key\"\nkey_id = \"{GONE}\""),
    );
    std::fs::write(&e.config, with_id).unwrap();

    let out = revoke_key(&e, &[], "svc", "admin", None);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{stderr}");
    // The key is read before it is revoked, and that read is what found it gone.
    assert!(
        pc.requests()
            .iter()
            .any(|r| r.method == "GET" && r.path.ends_with(&format!("/keys/{GONE}"))),
        "{stderr}"
    );
    assert!(posts_to(&pc, "/$actions/revoke").is_empty(), "{stderr}");
    for word in [
        GONE,
        "svc-backup",
        &pc.host(),
        "nothing was revoked",
        "`nutsh ctx remove svc --keep-key`",
    ] {
        assert!(stderr.contains(word), "{word} missing: {stderr}");
    }
    assert!(!stdout.contains("revoked key"), "{stdout}");
    assert_eq!(recorded_key_id(&e, "svc").as_deref(), Some(GONE));

    let sent = pc.requests().len();
    let out = e.ok(&["ctx", "remove", "svc", "--keep-key"]);
    assert!(out.contains("removed context svc"), "{out}");
    assert_eq!(pc.requests().len(), sent, "removing sends nothing");
}

/// `NUTSH_API_KEY` is the first context's alone, as `NUTSH_PASSWORD` is: a second key context
/// named beside it is another Prism Central and another account, it is read from the store,
/// and the first one's key is never presented to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_environment_key_is_not_presented_to_a_second_context() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let lab = MockPc::builder().api_key(KEY).start().await;
    let dr = MockPc::builder().api_key(KEY).start().await;
    let e = Env::new();
    for (name, pc) in [("lab", &lab), ("dr", &dr)] {
        let (host, port) = (pc.host(), pc.port().to_string());
        e.ok(&[
            "ctx",
            "add",
            name,
            "--host",
            &host,
            "--port",
            &port,
            "--username",
            "svc-backup",
            "--auth",
            "api-key",
        ]);
    }
    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--check", "--plain-http", "-c", "lab,dr"])
            .env("NUTSH_API_KEY", KEY)
            .output()
            .expect("run nutsh")
    });
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("no stored API key for context dr"),
        "{stderr}"
    );
    assert!(
        lab.requests()
            .iter()
            .any(|r| r.header("x-ntnx-api-key") == Some(KEY)),
        "lab was read with the key the variable carried"
    );
    assert!(
        dr.requests().is_empty(),
        "dr was sent {} request(s) carrying lab's key",
        dr.requests().len()
    );
}

/// Logging in again with the key already stored changes nothing. Logging in with another key
/// means the recorded id no longer names the stored key: the context stops recording it, and
/// says which id that was, so a later revoke cannot take the wrong key and call it done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_with_another_key_stops_recording_the_created_one() {
    const OTHER: &str = "0123456789abcdef0123456789abcdef";
    let pc = MockPc::builder().api_key(OTHER).start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let id = recorded_key_id(&e, "svc").expect("a created context records its key");
    let made = std::fs::read_to_string(key_file(&e, &pc, "svc-backup")).unwrap();
    let login = |key: &str| {
        tokio::task::block_in_place(|| {
            e.cmd(&["--plain-http", "ctx", "login", "svc"])
                .env("NUTSH_API_KEY", key)
                .output()
                .expect("run nutsh")
        })
    };

    let same = login(&made);
    assert_eq!(same.status.code(), Some(0), "{}", text(&same).1);
    assert_eq!(recorded_key_id(&e, "svc").as_deref(), Some(id.as_str()));
    assert!(!text(&same).0.contains(&id), "{}", text(&same).0);

    let other = login(OTHER);
    let (stdout, stderr) = text(&other);
    assert_eq!(other.status.code(), Some(0), "{stderr}");
    assert_eq!(recorded_key_id(&e, "svc"), None, "{}", e.config_text());
    for word in ["no longer records", id.as_str(), &pc.host()] {
        assert!(stdout.contains(word), "{word} missing: {stdout}");
    }
    assert!(!stdout.contains(OTHER) && !stdout.contains(&made));

    let out = revoke_key(&e, &[], "svc", "admin", None);
    assert_eq!(out.status.code(), Some(3));
    assert!(text(&out).1.contains("records no key"), "{}", text(&out).1);
    assert!(posts_to(&pc, "/$actions/revoke").is_empty());
}

/// Revoking changes the Prism Central as creating does, and is refused by the same four
/// things before anything is sent: `--readonly`, a denying rule, a read-only `--from`, and a
/// `--from` on another Prism Central.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoke_is_refused_by_what_refuses_create() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let sent = pc.requests().len();
    let (host, port) = (pc.host(), pc.port().to_string());
    let refused = |out: Output, word: &str| {
        let (_, stderr) = text(&out);
        assert_eq!(out.status.code(), Some(3), "{stderr}");
        assert!(stderr.contains(word), "{word} missing: {stderr}");
        assert_eq!(pc.requests().len(), sent, "nothing was sent");
        assert!(e.config_text().contains("[contexts.svc]"));
    };

    refused(
        revoke_key(&e, &["--readonly"], "svc", "admin", None),
        "--readonly",
    );

    let plain = e.config_text();
    std::fs::write(
        &e.config,
        format!(
            "{plain}\n[[guardrails]]\ncontexts = [\"admin\"]\nkinds = [\"iam.authn.Key\"]\ndeny = true\nreason = \"keys are revoked in the console\"\n"
        ),
    )
    .unwrap();
    refused(
        revoke_key(&e, &[], "svc", "admin", None),
        "keys are revoked in the console",
    );
    std::fs::write(&e.config, plain).unwrap();

    // The same Prism Central under another name, so the host is not the one `svc` names.
    e.ok(&[
        "ctx",
        "add",
        "elsewhere",
        "--host",
        "localhost",
        "--port",
        &port,
        "--username",
        "admin",
        "--write",
    ]);
    refused(
        revoke_key(&e, &[], "svc", "elsewhere", Some("secret")),
        "is not the Prism Central",
    );

    e.ok(&[
        "ctx",
        "add",
        "admin",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "admin",
        "--readonly",
        "--force",
    ]);
    refused(revoke_key(&e, &[], "svc", "admin", None), "read-only");
}

/// The one answer that carries a key's value is read at the highest verbosity there is, and
/// the value is in neither stream. Nor is it when the key is revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_made_and_revoked_at_trace_logs_no_value() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let out = tokio::task::block_in_place(|| {
        e.cmd(&[
            "--plain-http",
            "ctx",
            "key",
            "create",
            "svc",
            "--from",
            "admin",
            "--service-account",
            "svc-backup",
        ])
        .env("NUTSH_LOG", "trace")
        .output()
        .expect("run nutsh")
    });
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("credential=presented"),
        "the log is on: {stderr}"
    );
    assert!(stderr.contains("/keys"), "the create is logged: {stderr}");
    let value = std::fs::read_to_string(key_file(&e, &pc, "svc-backup")).unwrap();
    assert_eq!(value.len(), 32);
    for (what, place) in [("stdout", &stdout), ("stderr", &stderr)] {
        assert!(!place.contains(&value), "{what} carries the key value");
    }

    // The revoke deletes the stored value, and says as little about it.
    let out = tokio::task::block_in_place(|| {
        e.cmd(&[
            "--plain-http",
            "ctx",
            "key",
            "revoke",
            "svc",
            "--from",
            "admin",
        ])
        .env("NUTSH_LOG", "trace")
        .output()
        .expect("run nutsh")
    });
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("$actions/revoke"),
        "the revoke is logged: {stderr}"
    );
    for (what, place) in [("stdout", &stdout), ("stderr", &stderr)] {
        assert!(!place.contains(&value), "{what} carries the key value");
    }
    assert!(!key_file(&e, &pc, "svc-backup").exists());
}

/// A `--from` credential the Prism Central refuses ends the command on that one request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_writer_costs_one_presentation_and_makes_no_key() {
    let pc = MockPc::builder()
        .credentials("admin", "another-password")
        .start()
        .await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let out = create_key(&e, "svc", &[]);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("stored password for admin rejected"),
        "{stderr}"
    );
    let presented = pc
        .requests()
        .iter()
        .filter(|r| r.header("authorization").is_some())
        .count();
    assert_eq!(presented, 1);
    assert!(posts_to(&pc, "/keys").is_empty());
    assert!(!e.config_text().contains("[contexts.svc]"));
}

/// The same for a revoke: a `--from` credential that stopped being accepted is presented
/// once, nothing is revoked, and the context and its stored key are left as they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_writer_costs_one_presentation_and_revokes_no_key() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let config = e.config_text();
    let sent = pc.requests().len();
    pc.refuse_credential();

    let out = revoke_key(&e, &[], "svc", "admin", None);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("stored password for admin rejected"),
        "{stderr}"
    );
    let run = &pc.requests()[sent..];
    assert_eq!(run.iter().filter(|r| r.authenticates()).count(), 1);
    assert!(
        run.iter().all(|r| r.header("x-ntnx-api-key").is_none()),
        "the key being revoked is never what is presented"
    );
    assert!(posts_to(&pc, "/$actions/revoke").is_empty());
    assert_eq!(e.config_text(), config);
    assert!(key_file(&e, &pc, "svc-backup").exists());
}

/// A key stored before keys had a directory of their own is still read, and the next store
/// moves it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_stored_under_its_old_file_name_is_still_read() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let pc = MockPc::builder().api_key(KEY).start().await;
    let e = Env::new();
    let (host, port) = (pc.host(), pc.port().to_string());
    e.ok(&[
        "ctx",
        "add",
        "svc",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    let secrets = e.state.join("nutsh").join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    let old = secrets.join(format!("apikey_svc-backup@{host}_{port}"));
    std::fs::write(&old, KEY).unwrap();

    let out = tokio::task::block_in_place(|| {
        e.run(&["--plain-http", "--check", "--context", "svc"], None)
    });
    assert_eq!(out.status.code(), Some(0), "{}", text(&out).1);
    assert_eq!(pc.requests()[0].header("x-ntnx-api-key"), Some(KEY));
    assert!(old.exists(), "reading moves nothing");
    let list = e.ok(&["ctx", "list"]);
    assert!(
        list.lines()
            .any(|l| l.contains(" svc ") && l.ends_with("file")),
        "{list}"
    );

    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "ctx", "login", "svc"])
            .env("NUTSH_API_KEY", KEY)
            .output()
            .expect("run nutsh")
    });
    assert_eq!(out.status.code(), Some(0), "{}", text(&out).1);
    assert_eq!(
        std::fs::read_to_string(key_file(&e, &pc, "svc-backup")).unwrap(),
        KEY
    );
    assert!(
        !old.exists(),
        "one stored copy, under the name that is read first"
    );
}

// What follows holds the commands to two more things: nothing a secret store removes goes
// unsaid, and no message points at a door that does not open.

/// The file a key was filed under before keys had a directory of their own is also the file
/// of a password for a user named `apikey_ACCOUNT`. A key context with nothing stored reads
/// it, and removing that context or creating the key removes it. Each removal says so on
/// stderr, naming the file and the user, and never what the file held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_under_a_keys_earlier_name_never_goes_silently() {
    const PASSWORD: &str = "persons-password";
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let (host, port) = (pc.host(), pc.port().to_string());
    let earlier = e
        .state
        .join("nutsh")
        .join("secrets")
        .join(format!("apikey_svc-backup@{host}_{port}"));
    let said = |stderr: &str| {
        for word in [
            "note: removed ",
            earlier.to_str().unwrap(),
            "\n  if it held the password of user apikey_svc-backup instead, store that again",
        ] {
            assert!(stderr.contains(word), "{word} missing: {stderr}");
        }
        assert!(!stderr.contains(PASSWORD), "{stderr}");
    };

    // A key context added by hand, with nothing stored for it: removing it takes the file.
    e.ok(&[
        "ctx",
        "add",
        "byhand",
        "--host",
        &host,
        "--port",
        &port,
        "--username",
        "svc-backup",
        "--auth",
        "api-key",
    ]);
    std::fs::write(&earlier, PASSWORD).unwrap();
    let out = e.run(&["ctx", "remove", "byhand"], None);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("removed context byhand"), "{stdout}");
    assert!(!earlier.exists());
    said(&stderr);
    assert!(
        !stderr.contains("may remain there"),
        "a removal is not a warning about something left: {stderr}"
    );

    // Creating the key stores it under its own name, and the file goes then too.
    std::fs::write(&earlier, PASSWORD).unwrap();
    let out = create_key(&e, "svc", &[]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("created key nutsh-svc"), "{stdout}");
    assert!(!earlier.exists());
    assert!(key_file(&e, &pc, "svc-backup").exists());
    said(&stderr);

    // With the key in its own file, a file under the earlier name is not the key's: the
    // revoke leaves it, and has nothing to say about it.
    std::fs::write(&earlier, PASSWORD).unwrap();
    let out = revoke_key(&e, &[], "svc", "admin", None);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(std::fs::read_to_string(&earlier).unwrap(), PASSWORD);
    assert!(!stderr.contains("note:"), "{stderr}");
}

/// The key is stored once its own file is written. When the file under its earlier name
/// cannot be removed afterwards, the command still succeeds and writes the context: saying
/// the value "cannot be read again" about a value that is on disk would send its user to
/// revoke a key that works.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_is_created_even_when_its_earlier_file_will_not_go() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    let secrets = e.state.join("nutsh").join("secrets");
    let earlier = secrets.join(format!("apikey_svc-backup@{}_{}", pc.host(), pc.port()));
    std::fs::write(&earlier, "an-earlier-key").unwrap();
    // The keys' directory is there and can be written; nothing can be unlinked beside it.
    std::fs::create_dir(secrets.join("apikey")).unwrap();
    Locked::mode(&secrets.join("apikey"), 0o700);
    let Some(locked) = Locked::new(&secrets) else {
        return;
    };
    let out = create_key(&e, "svc", &[]);
    drop(locked);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("created key nutsh-svc"), "{stdout}");
    assert!(e.config_text().contains("[contexts.svc]"));
    let value = std::fs::read_to_string(key_file(&e, &pc, "svc-backup")).unwrap();
    assert_eq!(value.len(), 32);
    assert!(earlier.exists());
    assert!(
        stderr.contains("note: the API key is stored, but the file it was read from until now could not be removed"),
        "{stderr}"
    );
    assert!(!stderr.contains("cannot be read again"), "{stderr}");
    assert!(!stderr.contains(&value) && !stderr.contains("an-earlier-key"));
}

/// Two contexts on one account read one stored password. `ctx add --force` moving one of
/// them to another account leaves the password where the other still reads it; moving the
/// last one takes it.
#[test]
fn force_keeps_a_secret_another_context_still_reads() {
    let e = Env::new();
    for name in ["a", "b"] {
        e.ok(&[
            "ctx",
            "add",
            name,
            "--host",
            "pc.example.com",
            "--username",
            "admin",
        ]);
    }
    let dir = e.state.join("nutsh").join("secrets");
    std::fs::create_dir_all(&dir).unwrap();
    let stored = dir.join("admin@pc.example.com_9440");
    std::fs::write(&stored, "shared").unwrap();
    let repoint = |name: &str, user: &str| {
        e.ok(&[
            "ctx",
            "add",
            name,
            "--host",
            "pc.example.com",
            "--username",
            user,
            "--force",
        ]);
    };

    repoint("a", "other");
    assert_eq!(
        std::fs::read_to_string(&stored).unwrap(),
        "shared",
        "context b still reads it"
    );
    assert_eq!(secret_column(&e.ok(&["ctx", "list"]), "b"), "file");

    repoint("b", "another");
    assert!(!stored.exists(), "nothing reads it any more");
}

/// A context that records its key and has nothing stored - the config file copied to a second
/// machine - cannot tell whether the key typed in is the recorded one. The id is kept, and
/// the login says what a revoke would then take, with the whole command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_with_nothing_stored_keeps_the_recorded_key_and_says_so() {
    const OTHER: &str = "0123456789abcdef0123456789abcdef";
    let pc = MockPc::builder().api_key(OTHER).start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    assert_eq!(create_key(&e, "svc", &[]).status.code(), Some(0));
    let id = recorded_key_id(&e, "svc").expect("a created context records its key");
    std::fs::remove_file(key_file(&e, &pc, "svc-backup")).unwrap();

    let out = tokio::task::block_in_place(|| {
        e.cmd(&["--plain-http", "ctx", "login", "svc"])
            .env("NUTSH_API_KEY", OTHER)
            .output()
            .expect("run nutsh")
    });
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(recorded_key_id(&e, "svc").as_deref(), Some(id.as_str()));
    for word in [
        "still records key",
        id.as_str(),
        "`nutsh ctx key revoke svc --from CONTEXT`",
        "the recorded key and not this one",
    ] {
        assert!(stdout.contains(word), "{word} missing: {stdout}");
    }
    assert!(!stdout.contains(OTHER), "{stdout}");
}

/// A create the Prism Central did not answer with a yes or a no may have been carried out.
/// The error says so, names the key and the account to look under, and the command sends
/// the request once: a second one would be a second key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_create_that_was_not_answered_says_a_key_may_exist() {
    let pc = MockPc::builder().start().await;
    let e = Env::new();
    add_writer(&e, &pc, "admin");
    // One whole life of a key first, for the path its service account's keys are made at.
    assert_eq!(create_key(&e, "first", &[]).status.code(), Some(0));
    assert_eq!(
        revoke_key(&e, &[], "first", "admin", None).status.code(),
        Some(0)
    );
    let keys = posts_to(&pc, "/keys").remove(0);
    pc.fail_from_now(keys.trim_start_matches("/api"), 500);

    let out = create_key(&e, "svc", &[]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{stderr}");
    assert!(stderr.contains("HTTP 500"), "{stderr}");
    for word in [
        "nothing says whether",
        &pc.host(),
        "svc-backup's keys",
        "one named nutsh-svc",
        "before running this command again",
    ] {
        assert!(stderr.contains(word), "{word} missing: {stderr}");
    }
    assert_eq!(posts_to(&pc, "/keys").len(), 2, "one create per run");
    assert!(!e.config_text().contains("[contexts.svc]"));
    assert!(!key_file(&e, &pc, "svc-backup").exists());

    // A refusal is an answer, and made nothing: no such line.
    pc.fail_from_now(keys.trim_start_matches("/api"), 403);
    let out = create_key(&e, "svc", &[]);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(!stderr.contains("nothing says whether"), "{stderr}");
}

/// A `key_id` typed into a password context names no key this program made: `ctx key revoke`
/// refuses such a context, so `ctx remove` does not send its owner there. It goes as any
/// password context goes.
#[test]
fn a_key_id_on_a_password_context_does_not_stop_its_removal() {
    let e = Env::new();
    e.ok(&[
        "ctx",
        "add",
        "odd",
        "--host",
        "pc.example.com",
        "--username",
        "bob",
    ]);
    let typed = format!(
        "{}key_id = \"11111111-2222-4333-8444-555555555555\"\n",
        e.config_text()
    );
    std::fs::write(&e.config, typed).unwrap();
    assert!(recorded_key_id(&e, "odd").is_some(), "{}", e.config_text());
    let out = e.run(&["ctx", "remove", "odd"], None);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(stdout, "removed context odd\n");
    assert!(!e.config_text().contains("[contexts.odd]"));

    // Nor does replacing it ask for `--keep-key`.
    e.ok(&[
        "ctx",
        "add",
        "odd",
        "--host",
        "pc.example.com",
        "--username",
        "bob",
    ]);
    let typed = format!(
        "{}key_id = \"11111111-2222-4333-8444-555555555555\"\n",
        e.config_text()
    );
    std::fs::write(&e.config, typed).unwrap();
    e.ok(&[
        "ctx",
        "add",
        "odd",
        "--host",
        "pc.example.com",
        "--username",
        "carol",
        "--force",
    ]);
    assert_eq!(recorded_key_id(&e, "odd"), None, "{}", e.config_text());
}

/// `--host` of `ctx add` is described as what it is. The reason it declares no environment
/// variable is a note for whoever changes the code, and not help text.
#[test]
fn the_help_of_ctx_add_describes_its_host() {
    let e = Env::new();
    let help = e.ok(&["ctx", "add", "--help"]);
    let host = help
        .lines()
        .find(|l| l.trim_start().starts_with("--host"))
        .unwrap_or_else(|| panic!("no --host: {help}"));
    assert!(
        host.contains("The Prism Central's host name or address"),
        "{help}"
    );
    for word in ["Deliberately", "clap", "NUTSH_HOST"] {
        assert!(!help.contains(word), "{word} in the help: {help}");
    }
}

/// `NUTSH_API_KEY` is read for the first context only, so the advice for a second context
/// with nothing stored does not say to set it: it is set, and that is not what helps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_context_is_not_told_to_set_the_variable_it_never_reads() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let lab = MockPc::builder().api_key(KEY).start().await;
    let e = Env::new();
    for name in ["lab", "dr"] {
        let (host, port) = (lab.host(), lab.port().to_string());
        e.ok(&[
            "ctx",
            "add",
            name,
            "--host",
            &host,
            "--port",
            &port,
            "--username",
            if name == "lab" {
                "svc-backup"
            } else {
                "svc-dr"
            },
            "--auth",
            "api-key",
        ]);
    }
    let check = |contexts: &str| {
        let out = tokio::task::block_in_place(|| {
            e.cmd(&["--check", "--plain-http", "-c", contexts])
                .env("NUTSH_API_KEY", KEY)
                .output()
                .expect("run nutsh")
        });
        assert_eq!(out.status.code(), Some(3), "{}", text(&out).1);
        text(&out).1
    };
    let stderr = check("lab,dr");
    assert!(
        stderr.contains("no stored API key for context dr"),
        "{stderr}"
    );
    assert!(stderr.contains("`nutsh ctx login dr`"), "{stderr}");
    assert!(!stderr.contains("or set NUTSH_API_KEY"), "{stderr}");
    assert!(
        stderr.contains("NUTSH_API_KEY is read for the first context only"),
        "{stderr}"
    );
}
