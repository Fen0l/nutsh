//! `nutsh ctx key ...`: a service account's API key, created and revoked by an account that
//! may, and kept where a password is kept.

use std::io::Write;
use std::path::Path;

use anyhow::{Context as _, bail};
use clap::Subcommand;
use nutsh_config::{Auth, ConfigError, Context, Secrets, secret_key_for, valid_name};
use nutsh_core::can_i::CanI;
use nutsh_core::contexts::secret_word;
use nutsh_core::guardrails::{Guardrails, Verdict};
use nutsh_prism::{ActionResult, Client, Entity, ListOptions, PrismError};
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
    /// already exist and already hold the roles it needs. The key's value is never printed.
    /// No confirmation is asked: the command line names the action and the account in full.
    /// If a step fails after the Prism Central made the key, the error names the key, the
    /// host and the key's id, because the key is valid from that moment.
    Create {
        /// The context to add
        name: String,
        /// The context whose account creates the key
        #[arg(long, value_name = "CONTEXT")]
        from: String,
        /// The service account the key is for, by username
        #[arg(long, value_name = "USERNAME")]
        service_account: String,
        /// Replace an existing password context NAME; its stored password goes with it
        /// unless another context uses it. Never the `--from` context, never a key context
        #[arg(long)]
        force: bool,
    },
    /// Revoke the key a context uses, and remove the context and the stored key
    ///
    /// Revokes the one key `ctx key create` made for the context, by the id the context
    /// records as `key_id`. A key context added by hand records no key, and is refused: its
    /// key is revoked where it was made. No confirmation is asked.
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
pub(crate) fn key_name(name: &str) -> String {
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
            // The key context is written over NAME. Over `--from` it would replace the one
            // account that can revoke the key with the read-only context that cannot.
            anyhow::ensure!(
                name != from,
                "context {name} is the --from context, and the key's context would replace it; give the new context another name"
            );
            let cfg = nutsh_config::load(path)?;
            if cfg.contexts.contains_key(&name) && !force {
                bail!(ConfigError::Exists(name));
            }
            // A context that already holds a key is not replaced: its key would stay valid on
            // the Prism Central with nothing left that could name it.
            if let Some(held) = cfg.contexts.get(&name).filter(|c| c.auth == Auth::ApiKey) {
                bail!(
                    "context {name} already holds a key; {}",
                    way_out(&name, held, &from)
                );
            }
            let (target, secret) =
                writer(&from, conn, path, from_env, &secrets, readonly, "create")?;
            // One stored key per service account and Prism Central, because that is what the
            // secret store is keyed on: a second context would overwrite the first one's key,
            // and removing either would delete the other's.
            let profile = &target.profile;
            if let Some((holder, held)) = cfg.contexts.iter().find(|(_, c)| {
                c.auth == Auth::ApiKey
                    && c.username == service_account
                    && c.host == profile.host
                    && c.port == profile.port
            }) {
                bail!(
                    "context {holder} already holds a key for {service_account} on {}; use it, or {}",
                    profile.host,
                    way_out(holder, held, &from)
                );
            }
            let (key_id, value) = crate::runtime()?.block_on(create(
                &target,
                &secret,
                &service_account,
                &key_name(&name),
            ))?;
            // From here the key exists on the Prism Central whatever happens next, and its id
            // is in this process and nowhere else. Every failure below says so: which key,
            // whose, where, by id, and what can still be done about it.
            let made = format!(
                "key {} (id {key_id}) was created for {service_account} on {} and is valid there",
                key_name(&name),
                profile.host
            );
            let store_key =
                secret_key_for(Auth::ApiKey, &service_account, &profile.host, profile.port);
            // Stored before the context is written: a context with no key behind it is the
            // state this command exists to avoid.
            let backend = secrets.set(&store_key, &value).map_err(|e| {
                anyhow::anyhow!(
                    "{made}, but its value could not be stored: {e}\n  \
                     the value cannot be read again: revoke the key on the Prism Central by its id, then run this command again"
                )
            })?;
            crate::ctx::note(secrets.notices());
            // The command that writes by hand what this one could not: read-only as this one
            // would have made it, and over the context of that name when there is one.
            let over = if cfg.contexts.contains_key(&name) {
                " --force"
            } else {
                ""
            };
            let written = record(path, &name, &from, &service_account, profile.port, &key_id)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "{made}, but context {name} was not written: {e}\n  \
                         its value is stored in the {backend}; once the cause is fixed, add the context with \
                         `nutsh ctx add {name} --host {} --port {} --username {service_account} --auth api-key --readonly{over}` \
                         and the TLS flags context {from} was added with, and put `key_id = \"{key_id}\"` in its section of the config file, so that `nutsh ctx key revoke` can name the key\n  \
                         or revoke the key on the Prism Central by its id\n  \
                         running this command again instead creates a second key named {} and leaves this one valid",
                        profile.host,
                        profile.port,
                        key_name(&name)
                    )
                })?;
            writeln!(
                out,
                "created key {} for {service_account}; context {name} uses it (read-only), stored in the {backend}",
                key_name(&name)
            )?;
            // The context NAME replaced had a secret of its own, filed under its own account.
            // Nothing looks it up any more unless another context is on that account.
            if let Some(old) = written.replaced.filter(|old| old.secret_key() != store_key) {
                let whose = format!(
                    "the {} stored for {}@{}",
                    secret_word(old.auth),
                    old.username,
                    old.host
                );
                match written.still_used_by {
                    Some(other) => writeln!(out, "{whose} is kept: context {other} still uses it")?,
                    None => match secrets.delete(&old.secret_key()) {
                        Ok(warnings) if warnings.is_empty() => {
                            writeln!(out, "{whose} was removed with the context it belonged to")?
                        }
                        Ok(warnings) => {
                            for w in warnings {
                                eprintln!("warning: {w}; {whose} may remain there");
                            }
                        }
                        Err(e) => eprintln!(
                            "warning: no secret store could be reached ({e}); {whose} may remain there"
                        ),
                    },
                }
            }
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
            crate::runtime()?.block_on(revoke(&target, &secret, &ctx.username, &key_id, &name))?;
            let contexts = CliContexts::new(
                path.to_path_buf(),
                secrets,
                None,
                None,
                Overrides::default(),
            );
            // The key is revoked from here on, so the context is removed whatever it records,
            // and a failure to remove it says the revoke happened: the context left behind
            // names a dead key, and its next use would be a refused credential.
            let removed = contexts.remove_keeping_key(&name).map_err(|e| {
                anyhow::anyhow!(
                    "key {} (id {key_id}) was revoked on {}, but context {name} could not be removed: {e}\n  \
                     it now names a revoked key: remove it with `nutsh ctx remove {name} --keep-key`",
                    key_name(&name),
                    ctx.host
                )
            })?;
            writeln!(
                out,
                "revoked key {} and removed context {name}",
                key_name(&name)
            )?;
            for w in removed.warnings {
                eprintln!("warning: {w}; a stored key may remain there");
            }
            crate::ctx::note(removed.notes);
        }
    }
    Ok(0)
}

/// How a context that holds a key gets out of the way of a new one. Only a key made here can
/// be revoked here: one added by hand records no id, and sending its owner to a revoke that
/// refuses would be no advice at all, and so would sending the owner of a made key to a
/// remove that refuses. `from` is the context that would do the revoking, or a placeholder
/// where no command named one.
pub(crate) fn way_out(holder: &str, held: &Context, from: &str) -> String {
    match held.recorded_key() {
        Some(_) => format!("revoke it first with `nutsh ctx key revoke {holder} --from {from}`"),
        None => format!(
            "remove it first with `nutsh ctx remove {holder}`; its key was not made here and stays valid until it is revoked where it was made"
        ),
    }
}

/// What writing the key's context came to.
struct Written {
    /// The context of that name it replaced, under `--force`.
    replaced: Option<Context>,
    /// Another context that still reads the replaced one's stored secret.
    still_used_by: Option<String>,
}

/// Write context `name` for the key just made: `--from`'s Prism Central, the service
/// account, the key's id, read-only.
fn record(
    path: &Path,
    name: &str,
    from: &str,
    service_account: &str,
    port: u16,
    key_id: &str,
) -> anyhow::Result<Written> {
    // Read again rather than reused: the connection took as long as it took.
    let mut cfg = nutsh_config::load(path)?;
    let source = cfg.get(from)?.clone();
    let replaced = cfg.contexts.insert(
        name.to_string(),
        Context {
            username: service_account.to_string(),
            auth: Auth::ApiKey,
            key_id: Some(key_id.to_string()),
            // Where the key was made and is stored under, which `-P` can move off the
            // source context's own port.
            port,
            // A new context cannot write until somebody says it may.
            readonly: true,
            skin: None,
            ..source
        },
    );
    nutsh_config::save(path, &cfg)?;
    let still_used_by = replaced
        .as_ref()
        .and_then(|old| crate::contexts::still_used_by(&cfg, &old.secret_key()))
        .map(str::to_string);
    Ok(Written {
        replaced,
        still_used_by,
    })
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
    let annotate =
        |e| crate::session::annotate(e, target.context.as_deref(), target.profile.scheme);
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
    let host = &target.profile.host;
    let answer = client
        .act(kind("iam.authn.Key")?, &[user], "", "create", Some(body))
        .await
        .map_err(|e| {
            let open = may_have_created(&e);
            let e = crate::session::annotate(e, target.context.as_deref(), target.profile.scheme);
            if open {
                anyhow::anyhow!(
                    "{e:#}\n  \
                     nothing says whether {host} made the key before this: look at {username}'s keys there for one named {key_name}, and revoke it, before running this command again"
                )
            } else {
                e
            }
        })?;
    created(&answer, host, username, key_name)
}

/// Whether a failed create leaves it open that the key was made. A refusal is an answer: the
/// Prism Central said no and made nothing. A request that timed out, a connection that broke,
/// an answer that could not be read and a 5xx are not: the request may have been carried out
/// before the failure, and a second run would then make a second key of the same name.
fn may_have_created(e: &PrismError) -> bool {
    match e {
        PrismError::Connect { .. } | PrismError::Transport(_) | PrismError::Decode(_) => true,
        PrismError::Api { status, .. } => *status >= 500,
        _ => false,
    }
}

/// The id and the value out of the answer to a create. An answer without the value is a key
/// that exists and cannot be used, and the error says which one when the answer named it.
fn created(
    answer: &ActionResult,
    host: &str,
    username: &str,
    key_name: &str,
) -> anyhow::Result<(String, String)> {
    let field = |pointer: &str| match answer {
        ActionResult::Payload(key) => key
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    };
    let id = field("/extId");
    let value = field("/keyDetails/apiKey");
    id.clone().zip(value).with_context(|| {
        format!(
            "{host} created key {key_name}{} for {username} but did not return its value; revoke it there",
            id.map(|id| format!(" (id {id})")).unwrap_or_default()
        )
    })
}

/// Revoke the one key this context was made with, by its ext id.
///
/// A key the Prism Central no longer has cannot be revoked, and the context that records it
/// is one the plain remove refuses, so that answer names the door that is left.
async fn revoke(
    target: &Target,
    secret: &str,
    username: &str,
    key_id: &str,
    name: &str,
) -> anyhow::Result<()> {
    let (client, user) = service_account(target, secret, username).await?;
    client
        .act(kind("iam.authn.Key")?, &[user], key_id, "revoke", None)
        .await
        .map_err(|e| match e {
            PrismError::NotFound(said) => anyhow::anyhow!(
                "{} has no key with id {key_id} for {username} ({said}), so nothing was revoked\n  \
                 if the key was deleted there, remove the context with `nutsh ctx remove {name} --keep-key`",
                target.profile.host
            ),
            e => crate::session::annotate(e, target.context.as_deref(), target.profile.scheme),
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal is the Prism Central's answer and made nothing. Everything that is not an
    /// answer leaves it open, and so does a 5xx: the hint about a key that may exist goes
    /// with those and with nothing else.
    #[test]
    fn only_a_failure_that_is_not_an_answer_leaves_a_key_in_doubt() {
        let api = |status| PrismError::Api {
            status,
            message: String::new(),
            retry_after: None,
        };
        for open in [
            PrismError::Connect {
                host: "pc.example.com".into(),
                message: "operation timed out".into(),
            },
            PrismError::Transport("connection reset".into()),
            PrismError::Decode("expected value".into()),
            api(500),
            api(503),
        ] {
            assert!(may_have_created(&open), "{open}");
        }
        for answered in [
            PrismError::Auth,
            PrismError::Denied("keys".into()),
            PrismError::Forbidden("keys".into()),
            PrismError::NotFound("keys".into()),
            PrismError::RateLimited {
                retry_after: std::time::Duration::ZERO,
            },
            PrismError::Tls("no roots".into()),
            api(400),
            api(409),
        ] {
            assert!(!may_have_created(&answered), "{answered}");
        }
    }

    /// An answer that carries no value is a key that was made and cannot be used: the error
    /// names it, by id when the answer had one, and says to revoke it. Nothing of the answer
    /// is taken for a value.
    #[test]
    fn a_created_key_with_no_value_is_named_for_revoking() {
        let read = |answer: &ActionResult| created(answer, "pc.example.com", "svc", "nutsh-ops");
        let (id, value) = read(&ActionResult::Payload(json!({
            "extId": "11111111-2222-4333-8444-555555555555",
            "keyDetails": {"apiKey": "0123456789abcdef0123456789abcdef"}
        })))
        .unwrap();
        assert_eq!(id, "11111111-2222-4333-8444-555555555555");
        assert_eq!(value, "0123456789abcdef0123456789abcdef");

        let without = format!(
            "{:#}",
            read(&ActionResult::Payload(json!({
                "extId": "11111111-2222-4333-8444-555555555555",
                "name": "nutsh-ops"
            })))
            .unwrap_err()
        );
        for word in [
            "pc.example.com created key nutsh-ops",
            "(id 11111111-2222-4333-8444-555555555555)",
            "for svc",
            "did not return its value",
            "revoke it there",
        ] {
            assert!(without.contains(word), "{word} missing: {without}");
        }

        let empty = format!("{:#}", read(&ActionResult::Empty).unwrap_err());
        assert!(empty.contains("created key nutsh-ops for svc"), "{empty}");
        assert!(!empty.contains("(id"), "{empty}");
    }
}
