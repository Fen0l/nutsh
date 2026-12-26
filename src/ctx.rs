//! `nutsh ctx ...`: manage named Prism Central contexts.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::bail;
use clap::Subcommand;
use nutsh_config::{Config, ConfigError, Context, DEFAULT_PORT, Secrets, valid_name};
use nutsh_core::contexts::{key_stays_valid, secret_word};
use nutsh_prism::{Client, ListOptions, PrismError};

use crate::ConnArgs;
use crate::contexts::{CliContexts, LeftKey, Overrides, RecordedKey};

#[derive(Subcommand, Debug)]
pub(crate) enum CtxCommand {
    /// Add a context (refuses to overwrite without --force)
    Add {
        name: String,
        /// The Prism Central's host name or address
        // Deliberately declares no `env`: clap does not propagate a global into a subcommand
        // that redefines the same id, so a stray `NUTSH_HOST` cannot silently redirect the
        // context being written to a host the user never typed.
        #[arg(long)]
        host: String,
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        #[arg(long)]
        username: String,
        /// Pin every view to this cluster (matched by name at connect time)
        #[arg(long)]
        cluster: Option<String>,
        /// Skip TLS certificate verification for this context
        #[arg(long)]
        insecure: bool,
        #[arg(long, value_name = "FILE")]
        ca_bundle: Option<PathBuf>,
        /// Refuse every mutation in this context (the default for a new one)
        #[arg(long, conflicts_with = "write")]
        readonly: bool,
        /// Allow mutations in this context; a new context is read-only without it
        #[arg(long)]
        write: bool,
        /// What the stored secret is: the account's password, or a service account's API
        /// key (then --username names the service account). A replaced context keeps its own.
        #[arg(long, value_enum)]
        auth: Option<AuthArg>,
        /// Replace an existing context, keeping its read-only setting unless a flag says otherwise
        #[arg(long)]
        force: bool,
        /// With --force, replace a context made by `ctx key create` although its API key
        /// stays valid on the Prism Central; the key's id is printed, and nothing is revoked
        #[arg(long, requires = "force")]
        keep_key: bool,
    },
    /// Prompt for the password or API key, verify it against the PC, and store it
    ///
    /// A context added with `--auth api-key` is asked for its key, every other one for its
    /// password. `NUTSH_PASSWORD` or `NUTSH_API_KEY`, whichever the context reads, answers
    /// instead of the prompt. `-u` and `-P` override the context's account exactly as they do
    /// when connecting, and the secret is stored under the account that was actually verified.
    Login {
        /// Context to log in to (default: -c, then NUTSH_CONTEXT, then current_context)
        name: Option<String>,
    },
    /// Select the current context
    Use { name: String },
    /// List contexts
    List,
    /// Print one context as TOML
    Show {
        /// Context to print (default: -c, then NUTSH_CONTEXT, then current_context)
        name: Option<String>,
    },
    /// Delete a context and its stored password or API key
    ///
    /// A context made by `ctx key create` is refused: its key would stay valid on the Prism
    /// Central with nothing left that names it. Revoke it with `ctx key revoke`, which removes
    /// the context as well, or pass `--keep-key`.
    Remove {
        name: String,
        /// Remove a context made by `ctx key create` although its API key stays valid on the
        /// Prism Central; the key's id is printed, and nothing is revoked
        #[arg(long)]
        keep_key: bool,
    },
    /// Create or revoke a service account's API key
    Key {
        #[command(subcommand)]
        action: crate::ctx_key::KeyCommand,
    },
}

#[derive(clap::ValueEnum, Debug, Clone, Copy)]
pub(crate) enum AuthArg {
    Password,
    ApiKey,
}

/// The `current_context` this file holds, when it names no context in it. The config crate
/// tolerates that on purpose, so that the contexts that *are* there stay listable and
/// repairable; naming it is this command's half of the bargain.
fn dangling(cfg: &nutsh_config::Config) -> Option<&str> {
    let name = cfg.current_context.as_deref()?;
    (!cfg.contexts.contains_key(name)).then_some(name)
}

pub(crate) fn run(
    action: CtxCommand,
    conn: &ConnArgs,
    from_env: crate::session::FromEnv,
    readonly: bool,
) -> anyhow::Result<i32> {
    let path = nutsh_config::config_path();
    let mut cfg = nutsh_config::load(&path)?;
    let secrets = Secrets::default_stores();
    let mut out = std::io::stdout().lock();
    match action {
        CtxCommand::Add {
            name,
            host,
            port,
            username,
            cluster,
            insecure,
            ca_bundle,
            readonly,
            write,
            auth,
            force,
            keep_key,
        } => {
            anyhow::ensure!(valid_name(&name), ConfigError::InvalidName(name.clone()));
            if cfg.contexts.contains_key(&name) && !force {
                bail!(ConfigError::Exists(name));
            }
            let first = cfg.contexts.is_empty();
            let replaced = cfg.contexts.get(&name).cloned();
            let previous = replaced.as_ref().map(Context::secret_key);
            // Without a flag, a replaced context keeps its setting and a new one cannot write.
            let readonly = match (readonly, write) {
                (true, _) => true,
                (_, true) => false,
                _ => cfg.contexts.get(&name).is_none_or(|c| c.readonly),
            };
            let auth = match auth {
                Some(AuthArg::Password) => nutsh_config::Auth::Password,
                Some(AuthArg::ApiKey) => nutsh_config::Auth::ApiKey,
                None => cfg.contexts.get(&name).map(|c| c.auth).unwrap_or_default(),
            };
            // The advice this program gives for a certificate is to re-add with `--force`,
            // which must not cost the context what no flag here can set.
            let skin = cfg.contexts.get(&name).and_then(|c| c.skin.clone());
            // The key `ctx key create` made is still this context's while it is still the
            // same service account's key on the same Prism Central.
            let key_id = cfg
                .contexts
                .get(&name)
                .filter(|c| {
                    auth == nutsh_config::Auth::ApiKey
                        && c.auth == auth
                        && c.username == username
                        && c.host == host
                        && c.port == port
                })
                .and_then(|c| c.key_id.clone());
            let ctx = Context {
                host,
                port,
                username,
                auth,
                key_id,
                verify_tls: !insecure,
                ca_bundle,
                cluster,
                readonly,
                skin,
            };
            // One stored key per service account and Prism Central, because that is what the
            // secret store is keyed on: a second context would log in over the first one's
            // key. `ctx key create` holds the same rule.
            if ctx.auth == nutsh_config::Auth::ApiKey
                && let Some((holder, held)) = cfg
                    .contexts
                    .iter()
                    .find(|(other, c)| **other != name && c.secret_key() == ctx.secret_key())
            {
                bail!(
                    "context {holder} already holds the key for {} on {}; use it, or {}",
                    ctx.username,
                    ctx.host,
                    crate::ctx_key::way_out(holder, held, "CONTEXT")
                );
            }
            // The key a replaced context records stays valid on its Prism Central. Once the
            // context is another account or another address, nothing here names that key any
            // more, so it is not dropped without being told to.
            let left = replaced
                .as_ref()
                .filter(|_| ctx.key_id.is_none())
                .and_then(|old| {
                    Some(LeftKey {
                        id: old.recorded_key()?.to_string(),
                        username: old.username.clone(),
                        host: old.host.clone(),
                    })
                });
            if let Some(key) = &left
                && !keep_key
            {
                bail!(
                    "{}",
                    key_stays_valid(&name, &key.host, "repeat this command with --keep-key")
                );
            }
            // `--force` onto a different account leaves the old secret stored under a key
            // nothing will ever look up again. Drop it, once the new entry is safely on disk,
            // unless another context is on that account and still reads it.
            let was = replaced.as_ref().map_or(ctx.auth, |old| old.auth);
            let orphan = previous.filter(|old| *old != ctx.secret_key());
            cfg.contexts.insert(name.clone(), ctx);
            if first {
                cfg.current_context = Some(name.clone());
            }
            nutsh_config::save(&path, &cfg)?;
            writeln!(
                out,
                "added context {name}{}",
                if first { " (current)" } else { "" }
            )?;
            if let Some(key) = &left {
                writeln!(out, "{}", left_valid(&name, key))?;
            }
            if let Some(old) = orphan
                && crate::contexts::still_used_by(&cfg, &old).is_none()
            {
                warn_orphan(secrets.delete(&old), secret_word(was));
                note(secrets.notices());
            }
        }
        CtxCommand::Login { name } => {
            return login(name, conn, &path, from_env, &secrets, &mut out);
        }
        CtxCommand::Key { action } => {
            // `--readonly` is ignored by every other `ctx` command because none of them
            // changes a Prism Central. These two do.
            return crate::ctx_key::run(
                action, conn, &from_env, &path, secrets, readonly, &mut out,
            );
        }
        CtxCommand::Use { name } => {
            cfg.get(&name)?;
            cfg.current_context = Some(name.clone());
            nutsh_config::save(&path, &cfg)?;
            writeln!(out, "current context is {name}")?;
        }
        CtxCommand::List => {
            writeln!(
                out,
                "  {:<12} {:<28} {:<12} {:<16} {:<9} {:<10} SECRET",
                "NAME", "HOST", "USERNAME", "CLUSTER", "TLS", "MODE"
            )?;
            for (name, c) in &cfg.contexts {
                let marker = if cfg.current_context.as_deref() == Some(name) {
                    '*'
                } else {
                    ' '
                };
                let host = if c.port == DEFAULT_PORT {
                    c.host.clone()
                } else {
                    format!("{}:{}", c.host, c.port)
                };
                writeln!(
                    out,
                    "{marker} {:<12} {:<28} {:<12} {:<16} {:<9} {:<10} {}",
                    name,
                    host,
                    c.username,
                    c.cluster.as_deref().unwrap_or("-"),
                    if c.verify_tls { "verify" } else { "insecure" },
                    if c.readonly {
                        "read-only"
                    } else {
                        "read-write"
                    },
                    // Existence only: reading each password here would cost one keyring
                    // unlock prompt per row on macOS.
                    secrets.locate(&c.secret_key()).unwrap_or("none"),
                )?;
            }
            // A pointer at nothing marks no row, and a list where nothing is marked otherwise
            // looks like a list where nothing was ever selected. Saying which name it holds
            // is also saying how to fix it, since `ctx use` is what rewrites it.
            if let Some(name) = dangling(&cfg) {
                writeln!(
                    out,
                    "\ncurrent_context {name} names no context; run `nutsh ctx use <name>`"
                )?;
            }
        }
        CtxCommand::Show { name } => {
            let (name, ctx) = cfg.resolve(selected(&name, conn), None)?;
            let mut one = Config::default();
            one.contexts.insert(name.to_string(), ctx.clone());
            write!(out, "{}", toml::to_string_pretty(&one)?)?;
        }
        CtxCommand::Remove { name, keep_key } => {
            // Deleting a context is one operation with two front doors - this command and the
            // Contexts screen's own delete - so it lives in one place, behind the seam they
            // share. Nothing here overrides a connection, hence the default `Overrides`.
            let contexts = CliContexts::new(path, secrets, None, None, Overrides::default());
            let removed = if keep_key {
                contexts.remove_keeping_key(&name)?
            } else {
                // The door the screen uses: it refuses a context whose created key would stay
                // valid.
                contexts.remove_unless_a_key_stays(&name)?
            };
            writeln!(out, "removed context {name}")?;
            if let Some(key) = &removed.key {
                writeln!(out, "{}", left_valid(&name, key))?;
            }
            warn_orphan(Ok(removed.warnings), secret_word(removed.auth));
            note(removed.notes);
        }
    }
    Ok(0)
}

/// A positional NAME beats `-c` / `NUTSH_CONTEXT`, which beats `current_context`.
fn selected<'a>(name: &'a Option<String>, conn: &'a ConnArgs) -> Option<&'a str> {
    name.as_deref().or(conn.context.as_deref())
}

/// What is said when a context goes and the key it recorded does not: which key, whose, and
/// where. This is the last time its id is written anywhere. Nothing was asked of the Prism
/// Central, so the one thing not known here is whether somebody revoked the key already.
fn left_valid(name: &str, key: &LeftKey) -> String {
    format!(
        "key {} (id {}) for {} was not revoked here and stays valid on {} unless it was revoked already; nothing here records it any more",
        crate::ctx_key::key_name(name),
        key.id,
        key.username,
        key.host
    )
}

/// What the secret store did beyond what it was asked, on stderr: a line nobody asked for
/// must not be in the way of a script reading stdout.
pub(crate) fn note(notes: Vec<String>) {
    for n in notes {
        eprintln!("note: {}", n.replace('\n', "\n  "));
    }
}

/// A secret that could not be deleted is a warning, never a failure: the config change it
/// follows is already on disk and already reported, so exiting non-zero here would say the
/// whole command failed when only the cleanup did. `what` is what the secret is.
fn warn_orphan(deleted: Result<Vec<String>, ConfigError>, what: &str) {
    match deleted {
        Ok(warnings) => {
            for w in warnings {
                eprintln!("warning: {w}; a stored {what} may remain there");
            }
        }
        Err(e) => eprintln!(
            "warning: no secret store could be reached ({e}); a stored {what} may remain there"
        ),
    }
}

/// Verify a password or an API key against the PC, then store it. Nothing is written unless
/// the PC accepted it, so a typo can never become a stored credential that later looks like a
/// changed password.
///
/// This is the second of the two ways a secret gets proven, and deliberately not the same as
/// the first. [`crate::contexts::CliContexts::login`] - the Contexts screen's login box, and
/// `:ctx` behind it - opens the whole session, because the screen is about to *use* it: version
/// negotiation across every namespace, the cluster pin settled. This command only answers "is
/// this password right", so it asks one namespace and carves out the 403 that a full connect
/// would never reach, and an account that may not list clusters can still log in.
///
/// The target comes from [`crate::session::target`], the same resolution connecting commands
/// use, so the key written here is by construction the key `--check` will read back - including
/// when `-u`/`-P` (or `NUTSH_USERNAME`/`NUTSH_PORT`) move the effective account off the
/// context's own.
fn login(
    name: Option<String>,
    conn: &ConnArgs,
    config_path: &Path,
    from_env: crate::session::FromEnv,
    secrets: &Secrets,
    out: &mut impl Write,
) -> anyhow::Result<i32> {
    anyhow::ensure!(
        conn.host.is_none(),
        "ctx login takes a context name, not --host: there is no context to store a secret against"
    );
    let mut conn = conn.clone();
    conn.context = name.or(conn.context);
    let target = crate::session::target(&conn, config_path)?;
    let profile = &target.profile;
    let name = target
        .context
        .clone()
        .expect("a context target always names its context");
    let key = target
        .secret_key
        .clone()
        .expect("a context target always has a secret key");
    let what = crate::session::secret_word(profile.scheme);
    let password = match from_env.for_scheme(profile.scheme) {
        Some(p) => p,
        None => {
            anyhow::ensure!(
                std::io::stdin().is_terminal(),
                "stdin is not a terminal; set {} to log in non-interactively",
                crate::session::env_name(profile.scheme)
            );
            crate::session::prompt_password(profile)?
        }
    };
    let kind = nutsh_catalog::kind("clustermgmt.config.Cluster")
        .ok_or_else(|| anyhow::anyhow!("catalog has no cluster kind"))?;
    /// Everything the PC said about the credential itself stays a `PrismError`, so the match
    /// below reads it unchanged. `Unserved` is the one outcome that is not about the
    /// credential at all: there is no version to send the verifying request to.
    enum Verdict {
        Proven,
        Unserved(String),
    }
    let rt = crate::runtime()?;
    let verified = rt.block_on(async {
        let client = Client::connect(profile, &password)?;
        // One namespace, not twenty: enough to learn which clustermgmt version to ask, and a
        // 401 here is the rejection this command exists to report. The list below is what
        // proves the credential, and its 403 is the case the match handles.
        let status = client.negotiate_namespace("clustermgmt").await?;
        if !status.ok {
            return Ok(Verdict::Unserved(status.detail));
        }
        let opts = ListOptions {
            limit: 1,
            ..Default::default()
        };
        client
            .list_page(kind, 0, &opts)
            .await
            .map(|_| Verdict::Proven)
    });
    match verified {
        Ok(Verdict::Proven) => {}
        // No version of clustermgmt answered, so the password was never put to the PC. Saying
        // "rejected" here would be a lie, and storing it would be a guess.
        Ok(Verdict::Unserved(detail)) => bail!(
            "cannot verify the {what}: clustermgmt on {} is unavailable ({})",
            profile.host,
            detail
        ),
        // 403 is the PC saying "I know who you are, and this account may not list clusters":
        // the credential is proven. Refusing here would lock every read-restricted account out
        // of `ctx login` entirely. `--check` reads a 403 the same way.
        Err(PrismError::Forbidden(_)) => writeln!(
            out,
            "{what} accepted (cluster list not permitted for this account)"
        )?,
        Err(PrismError::Auth) => bail!(
            "{what} for {}@{} rejected; nothing stored",
            profile.username,
            profile.host
        ),
        Err(e) => return Err(crate::session::annotate(e, Some(&name), profile.scheme)),
    }
    // Read before the store below replaces it: whether this is the key the context was
    // created with is only knowable while the old value is still there.
    let recorded = nutsh_config::load(config_path)?
        .contexts
        .get(&name)
        .and_then(|ctx| RecordedKey::of(config_path, &name, ctx, &key, secrets));
    match secrets.set(&key, &password)? {
        "file" => writeln!(
            out,
            "stored {what} for {name} in file {} (no keyring available)",
            nutsh_config::FileStore::new(nutsh_config::secrets_dir())
                .path_for(&key)
                .display()
        )?,
        backend => writeln!(out, "stored {what} for {name} in the {backend}")?,
    }
    note(secrets.notices());
    if let Some(note) = recorded.and_then(|r| r.stored(&password)) {
        writeln!(out, "{note}")?;
    }
    Ok(0)
}
