//! `nutsh ctx key ...`: a service account's API key, created and revoked by an account that
//! may, and kept where a password is kept.

use std::io::Write;
use std::path::Path;

use anyhow::{Context as _, bail};
use clap::Subcommand;
use nutsh_config::{Auth, ConfigError, Context, Secrets, secret_key_for, valid_name};
use nutsh_core::can_i::CanI;
use nutsh_core::contexts::Contexts;
use nutsh_core::guardrails::{Guardrails, Verdict};
use nutsh_prism::{ActionResult, Client, Entity, ListOptions};
use serde_json::{Value, json};

use crate::ConnArgs;
use crate::contexts::{CliContexts, Overrides};
use crate::session::{FromEnv, Target};

#[derive(Subcommand, Debug)]
pub(crate) enum KeyCommand {
    /// Create an API key for a service account and a context that uses it
    ///
    /// Connects once as the `--from` context, which must be allowed to write, creates a key
    /// named `nutsh-NAME` on the service account, stores it where passwords are stored, and
    /// adds the read-only context NAME that authenticates with it. The service account must
    /// already exist and already hold the roles it needs.
    Create {
        /// The context to add
        name: String,
        /// The context whose account creates the key
        #[arg(long, value_name = "CONTEXT")]
        from: String,
        /// The service account the key is for, by username
        #[arg(long, value_name = "USERNAME")]
        service_account: String,
        /// Replace an existing context NAME
        #[arg(long)]
        force: bool,
    },
    /// Revoke the key a context uses, and remove the context and the stored key
    ///
    /// Revokes the one key `ctx key create` made for the context. A key context added by
    /// hand records no key, and is refused: its key is revoked where it was made.
    Revoke {
        /// The context whose key is revoked
        name: String,
        /// The context whose account revokes the key
        #[arg(long, value_name = "CONTEXT")]
        from: String,
    },
}

/// What a key made for context `name` is called on the Prism Central. Derived rather than
/// stored, so that revoking needs nothing the config file does not already say.
fn key_name(name: &str) -> String {
    format!("nutsh-{name}")
}

pub(crate) fn run(
    action: KeyCommand,
    conn: &ConnArgs,
    from_env: &FromEnv,
    path: &Path,
    secrets: Secrets,
    readonly: bool,
    out: &mut impl Write,
) -> anyhow::Result<i32> {
    match action {
        KeyCommand::Create {
            name,
            from,
            service_account,
            force,
        } => {
            anyhow::ensure!(valid_name(&name), ConfigError::InvalidName(name.clone()));
            let cfg = nutsh_config::load(path)?;
            if cfg.contexts.contains_key(&name) && !force {
                bail!(ConfigError::Exists(name));
            }
            // A context that already holds a key is not replaced: its key would stay valid on
            // the Prism Central with nothing left that could name it.
            anyhow::ensure!(
                cfg.contexts
                    .get(&name)
                    .is_none_or(|c| c.auth != Auth::ApiKey),
                "context {name} already holds a key; revoke it first with `nutsh ctx key revoke {name} --from {from}`"
            );
            let (target, secret) =
                writer(&from, conn, path, from_env, &secrets, readonly, "create")?;
            // One stored key per service account and Prism Central, because that is what the
            // secret store is keyed on: a second context would overwrite the first one's key,
            // and removing either would delete the other's.
            let profile = &target.profile;
            if let Some((holder, _)) = cfg.contexts.iter().find(|(_, c)| {
                c.auth == Auth::ApiKey
                    && c.username == service_account
                    && c.host == profile.host
                    && c.port == profile.port
            }) {
                bail!(
                    "context {holder} already holds a key for {service_account} on {}; use it, or revoke it first",
                    profile.host
                );
            }
            let (key_id, value) = crate::runtime()?.block_on(create(
                &target,
                &secret,
                &service_account,
                &key_name(&name),
            ))?;
            // Stored before the context is written: a context with no key behind it is the
            // state this command exists to avoid, and a stored key nothing names is harmless.
            let backend = secrets
                .set(
                    &secret_key_for(Auth::ApiKey, &service_account, &profile.host, profile.port),
                    &value,
                )
                .with_context(|| {
                    format!(
                        "key {} was created on {} but could not be stored; revoke it there",
                        key_name(&name),
                        profile.host
                    )
                })?;
            // Read again rather than reused: the connection above took as long as it took.
            let mut cfg = nutsh_config::load(path)?;
            let source = cfg.get(&from)?.clone();
            cfg.contexts.insert(
                name.clone(),
                Context {
                    username: service_account.clone(),
                    auth: Auth::ApiKey,
                    key_id: Some(key_id),
                    // Where the key was made and is stored under, which `-P` can move off
                    // the source context's own port.
                    port: profile.port,
                    // A new context cannot write until somebody says it may.
                    readonly: true,
                    skin: None,
                    ..source
                },
            );
            nutsh_config::save(path, &cfg)?;
            writeln!(
                out,
                "created key {} for {service_account}; context {name} uses it (read-only), stored in the {backend}",
                key_name(&name)
            )?;
        }
        KeyCommand::Revoke { name, from } => {
            let cfg = nutsh_config::load(path)?;
            let ctx = cfg.get(&name)?.clone();
            anyhow::ensure!(
                ctx.auth == Auth::ApiKey,
                "context {name} does not authenticate with an API key"
            );
            let key_id = ctx.key_id.clone().with_context(|| {
                format!(
                    "context {name} records no key of its own, so there is none to revoke here; revoke it where it was made, then `nutsh ctx remove {name}`"
                )
            })?;
            let (target, secret) =
                writer(&from, conn, path, from_env, &secrets, readonly, "revoke")?;
            anyhow::ensure!(
                target.profile.host == ctx.host && target.profile.port == ctx.port,
                "context {from} is not the Prism Central context {name} points at"
            );
            crate::runtime()?.block_on(revoke(&target, &secret, &ctx.username, &key_id))?;
            let contexts = CliContexts::new(
                path.to_path_buf(),
                secrets,
                None,
                None,
                Overrides::default(),
            );
            let warnings = contexts.remove(&name)?;
            writeln!(
                out,
                "revoked key {} and removed context {name}",
                key_name(&name)
            )?;
            for w in warnings {
                eprintln!("warning: {w}; a stored key may remain there");
            }
        }
    }
    Ok(0)
}

/// The `--from` context as a target that may change the Prism Central, and its secret. Both
/// commands mutate, so the guardrails are asked here what they are asked in the action menu,
/// before anything connects: a read-only context and a denying rule both refuse. The confirm
/// a rule asks for is not asked again, since the command line named the action and the
/// account in full. Roles are left to the Prism Central.
fn writer(
    from: &str,
    conn: &ConnArgs,
    path: &Path,
    from_env: &FromEnv,
    secrets: &Secrets,
    readonly: bool,
    action: &str,
) -> anyhow::Result<(Target, String)> {
    anyhow::ensure!(
        conn.host.is_none(),
        "ctx key takes --from <context>, not --host"
    );
    let mut conn = conn.clone();
    conn.context = Some(from.to_string());
    let target = crate::session::target(&conn, path)?;
    let cfg = nutsh_config::load(path)?;
    let keys = kind("iam.authn.Key")?;
    let guardrails =
        Guardrails::from_config(readonly || cfg.readonly || target.readonly, &cfg.guardrails)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let what = keys
        .action(action)
        .with_context(|| format!("catalog has no {action} on keys"))?;
    match guardrails.verdict(from, keys, what, 1, &CanI::Unknown("not resolved".into())) {
        Verdict::ReadOnly if readonly => {
            bail!("--readonly refuses this: it changes the Prism Central")
        }
        Verdict::ReadOnly => bail!(
            "context {from} is read-only, and this changes the Prism Central; name a context that may write"
        ),
        Verdict::Deny(reason) => bail!(
            "a guardrail denies {action} on keys in context {from}{}",
            reason.map(|r| format!(": {r}")).unwrap_or_default()
        ),
        _ => {}
    }
    let secret =
        crate::session::password(&target, from_env.for_scheme(target.profile.scheme), secrets)?;
    Ok((target, secret))
}

fn kind(id: &str) -> anyhow::Result<&'static nutsh_catalog::Kind> {
    nutsh_catalog::kind(id).ok_or_else(|| anyhow::anyhow!("catalog has no kind {id}"))
}

/// A client on the IAM namespace alone, and the service account's ext id. One namespace is
/// negotiated rather than twenty: nothing here reads anything else.
async fn service_account(
    target: &Target,
    secret: &str,
    username: &str,
) -> anyhow::Result<(Client, String)> {
    let annotate = |e| crate::session::annotate(e, target.context.as_deref());
    let client = Client::connect(&target.profile, secret).map_err(annotate)?;
    let status = client.negotiate_namespace("iam").await.map_err(annotate)?;
    anyhow::ensure!(
        status.ok,
        "iam on {} is unavailable ({})",
        target.profile.host,
        status.detail
    );
    // Matched here rather than by `$filter`: not every Prism Central filters users by name,
    // and a filter it ignores would hand back somebody else's account as the first row.
    let users = client
        .list_all(kind("iam.authn.User")?, &ListOptions::default())
        .await
        .map_err(annotate)?;
    let field = |u: &Entity, key: &str| u.raw.get(key).and_then(Value::as_str).map(str::to_string);
    let user = users
        .iter()
        .find(|u| field(u, "username").as_deref() == Some(username))
        .with_context(|| format!("no user {username} on {}", target.profile.host))?;
    anyhow::ensure!(
        field(user, "userType").as_deref() == Some("SERVICE_ACCOUNT"),
        "{username} is not a service account, and only a service account holds an API key"
    );
    Ok((client, user.ext_id.clone()))
}

/// Create the key and hand back its ext id and its value: the one answer that ever carries
/// the value.
async fn create(
    target: &Target,
    secret: &str,
    username: &str,
    key_name: &str,
) -> anyhow::Result<(String, String)> {
    let (client, user) = service_account(target, secret, username).await?;
    let body = json!({"name": key_name, "keyType": "API_KEY"});
    let answer = client
        .act(kind("iam.authn.Key")?, &[user], "", "create", Some(body))
        .await
        .map_err(|e| crate::session::annotate(e, target.context.as_deref()))?;
    let field = |pointer: &str| match &answer {
        ActionResult::Payload(key) => key
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    };
    field("/extId")
        .zip(field("/keyDetails/apiKey"))
        .with_context(|| {
            format!(
                "{} created key {key_name} but did not return its value; revoke it there",
                target.profile.host
            )
        })
}

/// Revoke the one key this context was made with, by its ext id.
async fn revoke(target: &Target, secret: &str, username: &str, key_id: &str) -> anyhow::Result<()> {
    let (client, user) = service_account(target, secret, username).await?;
    client
        .act(kind("iam.authn.Key")?, &[user], key_id, "revoke", None)
        .await
        .map_err(|e| crate::session::annotate(e, target.context.as_deref()))?;
    Ok(())
}
