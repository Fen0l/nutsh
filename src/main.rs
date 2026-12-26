//! nutsh command-line entry point.

mod cache;
mod check;
mod completions;
mod contexts;
mod ctx;
mod ctx_key;
mod demo;
mod session;
mod tui;

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "nutsh",
    version,
    about = "A Nutanix TUI that tells you why it's broken"
)]
struct Cli {
    /// Kind or page to open (default: the Dashboard); any catalog id, alias, page name, or
    /// display-name prefix
    #[arg(conflicts_with_all = ["check", "info"], add = clap_complete::ArgValueCandidates::new(completions::kinds))]
    kind: Option<String>,
    #[command(flatten)]
    conn: ConnArgs,
    /// Connect, probe every API namespace, print a status table, and exit
    #[arg(long)]
    check: bool,
    /// Print build and catalog information and exit
    #[arg(long)]
    info: bool,
    /// Render one frame to stdout and exit (waits for the first poll)
    #[arg(long, conflicts_with_all = ["check", "info"])]
    snapshot: bool,
    // No `default_value`: the default is applied where it is used, so that "the user asked
    // for a size" and "nobody asked" stay distinguishable - which is what lets `--size` be
    // refused alongside a subcommand it would mean nothing to.
    /// Frame size for --snapshot, COLSxROWS (default 120x40)
    #[arg(long, value_name = "COLSxROWS", value_parser = parse_size, conflicts_with_all = ["check", "info"])]
    size: Option<(u16, u16)>,
    /// What --snapshot prints: the frame, or the table in view as csv or json
    #[arg(long, value_name = "text|csv|json", default_value = "text", requires = "snapshot", conflicts_with_all = ["check", "info"])]
    format: SnapshotFormat,
    // Deliberately not `global`: `ctx add --readonly` means "store this context read-only",
    // and a global flag of the same name would be that flag, silently writing the property
    // into the config file whenever a session was only meant to be read-only for one run.
    //
    // These two are the TUI-only flags that `tui_argument` does *not* refuse beside a
    // subcommand: both are accepted and ignored there, deliberately. `--readonly` has to be -
    // `readonly_before_a_subcommand_is_not_ctx_adds_readonly` pins that `nutsh --readonly ctx
    // add ...` succeeds and writes no `readonly = true` - and singling out `--no-cache` would
    // make one of a matched pair an error for no reason a user could infer. Unlike `[KIND]`,
    // `--snapshot` and `--size`, neither has a second reading: nothing is dropped by running
    // the subcommand, because neither says anything about what the subcommand does.
    /// Refuse every mutation in this session
    #[arg(long)]
    readonly: bool,
    /// Do not read or write the cache for this run
    #[arg(long)]
    no_cache: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum SnapshotFormat {
    Text,
    Csv,
    Json,
}

/// What `--format` means to the run: `text` is the frame, the other two are the table in view.
/// One conversion for the two command lines that take the flag.
impl From<SnapshotFormat> for Option<nutsh_core::export::Format> {
    fn from(format: SnapshotFormat) -> Self {
        match format {
            SnapshotFormat::Text => None,
            SnapshotFormat::Csv => Some(nutsh_core::export::Format::Csv),
            SnapshotFormat::Json => Some(nutsh_core::export::Format::Json),
        }
    }
}

/// The frame `--size` may ask for. The lower bound keeps a zero-sized frame from parsing; the
/// upper one keeps a typo from asking for a buffer big enough to abort the process on
/// allocation, which is what an unbounded `u16` here would do.
const SIZE_RANGE: std::ops::RangeInclusive<u16> = 1..=1000;

/// The frame `--snapshot` renders when nobody asked for a size: a wide terminal, tall enough
/// for a screenful of rows.
const DEFAULT_SIZE: (u16, u16) = (120, 40);

/// `--size 120x40`. Both halves must be numbers in [`SIZE_RANGE`], so that a typo is refused
/// by clap with the shape and the range it wanted.
fn parse_size(s: &str) -> Result<(u16, u16), String> {
    let (w, h) = s
        .split_once('x')
        .ok_or_else(|| "expected COLSxROWS, e.g. 120x40".to_string())?;
    Ok((half(w, "columns")?, half(h, "rows")?))
}

fn half(text: &str, what: &str) -> Result<u16, String> {
    let bad = || {
        format!(
            "{what} must be a number from {} to {}",
            SIZE_RANGE.start(),
            SIZE_RANGE.end()
        )
    };
    let n: u16 = text.parse().map_err(|_| bad())?;
    if SIZE_RANGE.contains(&n) {
        Ok(n)
    } else {
        Err(bad())
    }
}

/// How to reach a Prism Central. `--host` bypasses contexts; otherwise a context is used.
#[derive(Args, Debug, Clone)]
pub(crate) struct ConnArgs {
    /// Named context from the config file (default: NUTSH_CONTEXT, then current_context)
    #[arg(short = 'c', long, env = "NUTSH_CONTEXT", global = true, add = clap_complete::ArgValueCandidates::new(completions::contexts))]
    pub(crate) context: Option<String>,
    /// Prism Central hostname or IP (bypasses contexts)
    #[arg(short = 'H', long, env = "NUTSH_HOST", global = true)]
    pub(crate) host: Option<String>,
    /// Prism Central port
    #[arg(short = 'P', long, env = "NUTSH_PORT", global = true)]
    pub(crate) port: Option<u16>,
    /// Username
    #[arg(short = 'u', long, env = "NUTSH_USERNAME", global = true)]
    pub(crate) username: Option<String>,
    /// Skip TLS certificate verification; the header then says so
    #[arg(long, global = true)]
    pub(crate) insecure: bool,
    /// PEM bundle with additional trusted CA certificates
    #[arg(long, value_name = "FILE", global = true)]
    pub(crate) ca_bundle: Option<PathBuf>,
    /// Use plain HTTP (local test servers only; refused for non-loopback hosts)
    #[arg(long, hide = true, global = true)]
    pub(crate) plain_http: bool,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Manage named Prism Central contexts
    Ctx {
        #[command(subcommand)]
        action: ctx::CtxCommand,
    },
    /// Inspect or remove the on-disk cache
    Cache {
        #[command(subcommand)]
        action: cache::CacheCommand,
    },
    /// Print the shell completion script: `source <(nutsh completions zsh)`
    Completions {
        /// bash, zsh, fish, elvish or powershell
        shell: String,
    },
    /// Try nutsh with no Prism Central: two invented ones, every screen populated
    ///
    /// The demo brings its own two Prism Centrals, on loopback ports, and opens the ordinary
    /// screens on them. The estate is invented and fuller than a real v4 API: kinds a real
    /// Prism Central lists only through the console (recovery plans among them) have rows here.
    /// Connection flags and NUTSH_* variables are ignored. Nothing is written
    /// under your config or state directories: the demo's own context file lives in a
    /// private temporary directory that is removed on exit, and its password is held in
    /// memory. `:log` and `:export` are the two acts that write elsewhere, as they do in any
    /// session.
    Demo {
        /// Kind or page to open (default: the Dashboard); any catalog id, alias, page name, or
        /// display-name prefix
        #[arg(add = clap_complete::ArgValueCandidates::new(completions::kinds))]
        kind: Option<String>,
        /// Render one frame to stdout and exit (waits for the first poll)
        #[arg(long)]
        snapshot: bool,
        /// Frame size for --snapshot, COLSxROWS (default 120x40)
        #[arg(long, value_name = "COLSxROWS", value_parser = parse_size)]
        size: Option<(u16, u16)>,
        /// What --snapshot prints: the frame, or the table in view as csv or json
        #[arg(
            long,
            value_name = "text|csv|json",
            default_value = "text",
            requires = "snapshot"
        )]
        format: SnapshotFormat,
        /// Refuse every mutation in this session
        #[arg(long)]
        readonly: bool,
        /// Read the other Prism Central beside the session before the first frame: one
        /// table, a CONTEXT column
        #[arg(long)]
        join: bool,
        /// Which built-in Prism Central is the session (default: demo)
        #[arg(long, value_name = "NAME", value_parser = ["demo", "demo-dr", "demo-edge"])]
        site: Option<String>,
    },
}

fn main() {
    // Taking the password out of the environment is the first thing this process does, before
    // clap and before any branch, while this is still the only thread: `remove_var` is only
    // sound single-threaded, and the secret must be gone before anything could fork and
    // inherit it. Every command path - the TUI included - therefore starts from a scrubbed
    // environment. The interactive prompt is deferred until the target is known to be usable,
    // so a bad invocation reports what is wrong instead of asking for a password.
    // A completion request answers and exits here, before the password is looked at and
    // before anything else can write to stdout.
    completions::maybe_complete();
    let from_env = match env_secrets() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(3);
        }
    };
    let mut cli = Cli::parse();
    // `-c lab,dr`: the first name is the session, the rest are read beside it.
    let peers = split_peers(&mut cli.conn.context);
    // Before any branch can want to say something. Where the lines go is a property of the run
    // and not of what the user asked for: the TUI and `--snapshot` own the screen, so theirs go
    // to a file, and every other path has a terminal it is already writing to.
    let logging = nutsh_core::log::install(
        if matches!(cli.command, None | Some(Command::Demo { .. })) && !cli.check && !cli.info {
            nutsh_core::log::Sink::File
        } else {
            nutsh_core::log::Sink::Stderr
        },
    );
    if let Some(warning) = &logging.warning {
        eprintln!("warning: {warning}");
    }
    if cli.info {
        print_info(&logging);
        return;
    }
    // clap can rule the TUI's arguments out against `--check` and `--info`, but not against a
    // subcommand: `nutsh vm ctx list` parses as both, and running `ctx list` while ignoring
    // what the user typed for the TUI is the one outcome worth refusing.
    if cli.command.is_some()
        && let Some(what) = tui_argument(&cli)
    {
        use clap::CommandFactory as _;
        Cli::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                format!("the argument {what} cannot be used with a subcommand"),
            )
            .exit();
    }
    // Before anything connects: a guardrail file that does not convert is a startup error
    // naming the value, not a rule that quietly does nothing.
    if let Err(e) = validate_guardrails() {
        eprintln!("error: {e}");
        std::process::exit(3);
    }
    // One `match` rather than a chain of `if let`s: the subcommands are arms of one
    // `Option<Command>`, and a second `if let` would be re-testing a value the first had moved.
    let result = match cli.command {
        Some(Command::Ctx { action }) => ctx::run(action, &cli.conn, from_env, cli.readonly),
        Some(Command::Completions { shell }) => completions::print(&shell),
        // Neither cache subcommand connects to anything, so neither takes a password.
        Some(Command::Cache { action }) => cache::run(action),
        Some(Command::Demo {
            kind,
            snapshot,
            size,
            format,
            readonly,
            join,
            site,
        }) => demo::run(demo::DemoArgs {
            start: kind.unwrap_or_else(|| "dashboard".into()),
            snapshot,
            size: size.unwrap_or(DEFAULT_SIZE),
            format: format.into(),
            readonly,
            join,
            site,
        }),
        None if cli.check => check::run(&cli.conn, from_env, &peers),
        None => tui::run(
            tui::TuiArgs {
                // The Dashboard, not the VM table: a bare run opens the overview - what
                // Prism Central itself opens on - and a kind is what a user asks for by
                // name. `resolve_home` takes a page id and a kind id in one ranking, so
                // the default is a page without `[KIND]` having to be able to say so.
                // The Dashboard cannot be hidden (`sidebar::protected`), so this cannot
                // land on a view the menu has dropped.
                start: cli.kind.unwrap_or_else(|| "dashboard".into()),
                snapshot: cli.snapshot,
                peers,
                size: cli.size.unwrap_or(DEFAULT_SIZE),
                format: cli.format.into(),
                readonly: cli.readonly,
                no_cache: cli.no_cache,
                now: None,
            },
            &cli.conn,
            from_env,
            nutsh_config::config_path(),
            nutsh_config::Secrets::default_stores(),
        ),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(3);
        }
    }
}

/// `-c a,b,c` names one session and two peers: the first stays in `context`, the rest come
/// back. A lone name leaves nothing behind, and `NUTSH_CONTEXT` reads the same way.
fn split_peers(context: &mut Option<String>) -> Vec<String> {
    let Some(list) = context.take() else {
        return Vec::new();
    };
    let mut names = list
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    *context = names.next();
    let mut peers: Vec<String> = Vec::new();
    for name in names {
        if context.as_deref() != Some(name.as_str()) && !peers.contains(&name) {
            peers.push(name);
        }
    }
    peers
}

/// The first argument on this command line that only the TUI could act on, named as clap
/// would name it in a usage error. `--readonly` and `--no-cache` are TUI-only too and are
/// deliberately not here: see the comment above their declarations.
fn tui_argument(cli: &Cli) -> Option<String> {
    if let Some(kind) = &cli.kind {
        return Some(format!("'[KIND]' ({kind})"));
    }
    if cli.snapshot {
        return Some("'--snapshot'".to_string());
    }
    cli.size.map(|_| "'--size <COLSxROWS>'".to_string())
}

fn print_info(logging: &nutsh_core::log::Logging) {
    println!("nutsh {}", env!("CARGO_PKG_VERSION"));
    println!(
        "target: {}-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    let actions: usize = nutsh_catalog::KINDS.iter().map(|k| k.actions.len()).sum();
    println!(
        "catalog: {} namespaces, {} kinds, {} actions",
        nutsh_catalog::NAMESPACES.len(),
        nutsh_catalog::KINDS.len(),
        actions
    );
    let (mut direct, mut from_parent, mut greyed) = (0, 0, 0);
    for k in nutsh_catalog::KINDS {
        match nutsh_catalog::reach(k) {
            nutsh_catalog::Reach::Direct => direct += 1,
            nutsh_catalog::Reach::FromParent(_) => from_parent += 1,
            nutsh_catalog::Reach::NeedsParameter => greyed += 1,
        }
    }
    println!("reach: {direct} direct, {from_parent} from a parent, {greyed} need a parameter");
    let path = nutsh_config::config_path();
    println!("config: {}", path.display());
    // The path even when nothing is being written: somebody about to turn logging on wants to
    // know where to look before there is a file to look at.
    println!(
        "log: {} ({}), {}",
        logging.value(),
        logging.source.label(),
        nutsh_core::log::path().display()
    );
    // The file `config:` just named: one that does not parse is the fact to print, not a
    // default to read the skin from.
    match nutsh_config::load(&path) {
        Ok(file) => {
            println!(
                "skin: {} ({:?} depth)",
                file.skin.name.as_deref().unwrap_or("auto"),
                nutsh_tui::theme::detect_depth()
            );
            for warning in nutsh_tui::theme::validate_skin(
                file.skin.name.as_deref(),
                &file.skin.colors,
                "skin.name",
            ) {
                println!("warning: {warning}");
            }
        }
        Err(e) => println!("warning: config not read: {e:#}"),
    }
}

/// Read the config file's `[[guardrails]]` and convert them, for the error only. Every load
/// error is fatal here - a parse error, an unknown key, a password key, an invalid name - not
/// only a rule that does not convert: the TUI reads the file again when it builds its session
/// and falls back to defaults if it cannot, so it cannot tell a broken file from an empty one,
/// and a broken safety file must have stopped the process before then. This runs before every
/// command path, so `nutsh ctx list` and `--check` fail on a broken file too. It also makes the
/// Contexts screen's own report of an unreadable file (`tui::refusal`'s `unreadable` arm)
/// unreachable from this binary; the TUI task retires it.
fn validate_guardrails() -> anyhow::Result<()> {
    let path = nutsh_config::config_path();
    let cfg = nutsh_config::load(&path)?;
    nutsh_core::guardrails::Guardrails::from_config(cfg.readonly, &cfg.guardrails)
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    Ok(())
}

/// Takes `NUTSH_PASSWORD` and `NUTSH_API_KEY` out of this process's environment, so that child
/// processes do not inherit them, and returns them. `None` means the caller should look
/// elsewhere; a value that is not UTF-8 is an error rather than a silent fall-through.
///
/// A variable that is set and empty is one a script failed to fill, not a credential. Taking
/// it as one would hide a stored secret that works and present nothing in its place, which
/// the Prism Central counts as a failed authentication. A key is trimmed before it is sent,
/// so a blank one is empty too.
///
/// Must be called from the top of `main`, before the runtime or any other thread exists.
fn env_secrets() -> anyhow::Result<session::FromEnv> {
    Ok(session::FromEnv {
        password: take_env("NUTSH_PASSWORD")?.filter(|p| !p.is_empty()),
        api_key: take_env("NUTSH_API_KEY")?.filter(|k| !k.trim().is_empty()),
    })
}

fn take_env(name: &str) -> anyhow::Result<Option<String>> {
    let Some(raw) = std::env::var_os(name) else {
        return Ok(None);
    };
    // SAFETY: called from `main` before the tokio runtime or any other thread is
    // created, so no other thread can be reading the environment concurrently.
    unsafe { std::env::remove_var(name) };
    raw.into_string()
        .map(Some)
        .map_err(|_| anyhow::anyhow!("{name} is not valid UTF-8"))
}

pub(crate) fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Runtime::new()?)
}
