//! OS keyring backend: the macOS login Keychain, the Windows Credential Manager, or the Linux
//! Secret Service through the default `linux-keyring` feature. Any failure other than "no
//! entry" marks the backend unavailable, and the facade moves on to whatever store stands
//! behind it: the file store, except on Windows, where nothing does.

use std::collections::HashMap;
use std::sync::OnceLock;

use keyring_core::{Entry, Error};

use crate::error::ConfigError;
use crate::secrets::SecretStore;

const SERVICE: &str = "nutsh";

/// The attribute each platform store matches the account on in `Entry::search`: the macOS
/// store parses only `service`/`user`, the Secret Service store stores it as `username`.
#[cfg(target_os = "macos")]
const USER_ATTR: &str = "user";
#[cfg(all(target_os = "linux", feature = "linux-keyring"))]
const USER_ATTR: &str = "username";

/// How long the Credential Manager keeps an entry, and where. `Local` is this computer only;
/// the store's own default, `Enterprise`, lets a credential follow a roaming profile to other
/// computers, and a secret here belongs to one machine like the directory the file store
/// writes to. It applies when a secret is written; reading and deleting find an entry by its
/// name whatever it was written with.
#[cfg(windows)]
const PERSISTENCE: &str = "Local";

pub struct KeyringStore(());

/// Installed once per process; `Err` remembers why the platform store could not be created.
static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();

impl KeyringStore {
    /// `None` when the platform store cannot be created (no daemon, no keychain access).
    pub fn new() -> Option<KeyringStore> {
        KeyringStore::open().ok()
    }

    /// [`KeyringStore::new`], with the platform store's own reason when it cannot be created.
    pub fn open() -> Result<KeyringStore, String> {
        let installed = INSTALLED.get_or_init(|| {
            #[cfg(target_os = "macos")]
            let store = apple_native_keyring_store::keychain::Store::new();
            #[cfg(all(target_os = "linux", feature = "linux-keyring"))]
            let store = zbus_secret_service_keyring_store::Store::new();
            #[cfg(windows)]
            let store = windows_native_keyring_store::Store::new();
            match store {
                Ok(s) => {
                    keyring_core::set_default_store(s);
                    Ok(())
                }
                Err(e) => Err(e.to_string()),
            }
        });
        installed.clone().map(|()| KeyringStore(()))
    }
}

/// The entry for `key` in the installed store.
fn entry(key: &str) -> Result<Entry, ConfigError> {
    #[cfg(not(windows))]
    let entry = Entry::new(SERVICE, key);
    #[cfg(windows)]
    let entry =
        Entry::new_with_modifiers(SERVICE, key, &HashMap::from([("persistence", PERSISTENCE)]));
    entry.map_err(unavailable)
}

fn unavailable(e: Error) -> ConfigError {
    ConfigError::SecretUnavailable(e.to_string())
}

impl SecretStore for KeyringStore {
    fn name(&self) -> &'static str {
        "keyring"
    }

    fn get(&self, key: &str) -> Result<Option<String>, ConfigError> {
        match entry(key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(unavailable(e)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), ConfigError> {
        entry(key)?.set_password(value).map_err(unavailable)
    }

    fn delete(&self, key: &str) -> Result<(), ConfigError> {
        match entry(key)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(unavailable(e)),
        }
    }

    /// Searches on attributes instead of reading the password, so `ctx list` cannot raise one
    /// Keychain unlock prompt per context. A store with no search support falls back to the
    /// trait's reading default rather than reporting the backend as broken.
    ///
    /// Not on Windows, which keeps the trait's default: the Credential Manager store has no
    /// lookup by attribute, only a pattern matched against every credential's name, and that
    /// search is a feature this build leaves out.
    #[cfg(not(windows))]
    fn exists(&self, key: &str) -> Result<bool, ConfigError> {
        let spec = HashMap::from([("service", SERVICE), (USER_ATTR, key)]);
        match Entry::search(&spec) {
            Ok(found) => Ok(!found.is_empty()),
            Err(Error::NoEntry) => Ok(false),
            Err(Error::NotSupportedByStore(_)) => self.get(key).map(|v| v.is_some()),
            Err(e) => Err(unavailable(e)),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The one test that writes to a real store, so it runs only when asked for:
    /// `cargo test -p nutsh-config -- --ignored`. A key nobody has, removed whatever the
    /// answers were, and the answers judged afterwards.
    #[test]
    #[ignore = "writes to the Credential Manager of whoever runs it"]
    fn the_credential_manager_round_trips_a_secret_kept_on_this_machine() {
        let store = KeyringStore::open().expect("the Credential Manager store");
        let key = format!("nutsh-test-{}@example.invalid:9440", std::process::id());
        let before = store.get(&key);
        let absent = store.exists(&key);
        let written = store.set(&key, "s3cret");
        let read = store.get(&key);
        let present = store.exists(&key);
        let attributes = entry(&key).and_then(|e| e.get_attributes().map_err(unavailable));
        let deleted = store.delete(&key);
        let after = store.get(&key);
        let again = store.delete(&key);

        assert_eq!(before.unwrap(), None);
        assert!(!absent.unwrap());
        written.unwrap();
        assert_eq!(read.unwrap().as_deref(), Some("s3cret"));
        assert!(present.unwrap());
        assert_eq!(
            attributes.unwrap().get("persistence").map(String::as_str),
            Some(PERSISTENCE)
        );
        deleted.unwrap();
        assert_eq!(after.unwrap(), None);
        again.unwrap();
    }
}
