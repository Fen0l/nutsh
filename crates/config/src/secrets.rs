//! Where passwords and API keys live: an ordered set of backends behind one trait.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::ConfigError;

pub trait SecretStore: Send + Sync {
    fn name(&self) -> &'static str;
    fn get(&self, key: &str) -> Result<Option<String>, ConfigError>;
    fn set(&self, key: &str, value: &str) -> Result<(), ConfigError>;
    fn delete(&self, key: &str) -> Result<(), ConfigError>;

    /// Is a password stored under `key`? Callers that only need to *say* where a password
    /// lives - `ctx list` - must use this rather than `get`, because reading a secret can
    /// cost a per-entry unlock prompt. The default reads; a backend that can answer from
    /// metadata alone overrides it.
    fn exists(&self, key: &str) -> Result<bool, ConfigError> {
        self.get(key).map(|v| v.is_some())
    }

    /// What a `set` or a `delete` did beyond what it was asked, in sentences for the person
    /// at the keyboard, and handed over once: reading them empties them. They come back
    /// rather than being printed because only the caller knows where a line can go - the
    /// Contexts screen stores through here too, and it owns the terminal. Most backends have
    /// nothing to add.
    fn notices(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Test double; also handy for callers that hold a password only for one run.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn name(&self) -> &'static str {
        "memory"
    }
    fn get(&self, key: &str) -> Result<Option<String>, ConfigError> {
        Ok(self.0.lock().expect("memory store").get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), ConfigError> {
        self.0
            .lock()
            .expect("memory store")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), ConfigError> {
        self.0.lock().expect("memory store").remove(key);
        Ok(())
    }
}

/// Secrets as files, dir 0700 and file 0600. A password is `<dir>/<key with ':' and '/'
/// replaced by '_'>`. An API key is `<dir>/apikey/<the rest of its key, replaced the same
/// way>`: a directory of its own, because a file name beside the passwords can also be
/// spelled by a user name, and the two would then be one file. Windows has no modes: there
/// the file is as private as the directory it is in, and the name gives up more characters,
/// see [`file_name_for`].
pub struct FileStore {
    dir: std::path::PathBuf,
    /// See [`SecretStore::notices`].
    notices: Mutex<Vec<String>>,
}

/// What [`crate::secret_key_for`] puts in front of an API key's account.
const KEY_PREFIX: &str = "apikey:";
/// The directory API keys are filed in. No password file can have this name: every password
/// key carries an `@`.
const KEY_DIR: &str = "apikey";

fn file_name(key: &str) -> String {
    file_name_for(key, cfg!(windows))
}

impl FileStore {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> FileStore {
        FileStore {
            dir: dir.into(),
            notices: Mutex::default(),
        }
    }

    pub fn path_for(&self, key: &str) -> std::path::PathBuf {
        match key.strip_prefix(KEY_PREFIX) {
            Some(account) => self.dir.join(KEY_DIR).join(file_name(account)),
            None => self.dir.join(file_name(key)),
        }
    }

    /// Where an API key was filed before keys had a directory of their own: beside the
    /// passwords, under a name a user called `apikey_<account>` also spells. It is still read
    /// while the key has no file of its own, so that a key stored then is not lost. `None`
    /// for a password, which has only ever had one name.
    ///
    /// That is also the limit of it, and it has no end date: nothing in the file says which
    /// of the two it holds, so whenever the key has no file of its own - before it is first
    /// stored here, and again after it is deleted - a password stored for a user of that name
    /// is taken for the key. It is read as the key, and storing or deleting the key removes
    /// it. Each removal is said through [`SecretStore::notices`], since it may be the only
    /// sign a password went. The other way round has the same limit while that file is
    /// there: it is the one name a password for a user of that name is read from, so a
    /// context for that user with no password stored is handed the key.
    fn earlier_path_for(&self, key: &str) -> Option<std::path::PathBuf> {
        key.starts_with(KEY_PREFIX)
            .then(|| self.dir.join(file_name(key)))
    }

    fn note(&self, notice: String) {
        self.notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(notice);
    }

    /// What is said about a file under the earlier name that went with the key. It names the
    /// one other thing the file could have been, which is all that can be known about it.
    /// Two lines, the second short: the Contexts screen cuts a line at the terminal's width,
    /// and what to do about a password that went must not be what the cut takes.
    fn removed_with_the_key(key: &str, earlier: &std::path::Path) -> String {
        let user = key
            .rsplit_once('@')
            .map_or_else(|| file_name(key), |(account, _)| file_name(account));
        format!(
            "removed {}, the file this API key was read from\n\
             if it held the password of user {user} instead, store that again",
            earlier.display()
        )
    }

    fn read(path: std::path::PathBuf) -> Result<Option<String>, ConfigError> {
        match std::fs::read_to_string(&path) {
            Ok(s) => Ok(Some(s.trim_end_matches(['\n', '\r']).to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ConfigError::Read { path, source: e }),
        }
    }

    fn remove(path: std::path::PathBuf) -> Result<(), ConfigError> {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ConfigError::Write { path, source: e }),
        }
    }
}

/// The file a key is stored under. A `\` in a key is a directory separator on Windows - and a
/// user name written `DOMAIN\user` has one - so there it goes the way `:` and `/` go
/// everywhere, with every other character no Windows file name may hold. A name Windows would
/// still refuse - an account called `aux.ops` is the device `aux` to it - gets an underscore
/// on each side, which makes the stem something else and ends the name in neither a dot nor a
/// space.
fn file_name_for(key: &str, windows: bool) -> String {
    let name = key.replace([':', '/'], "_");
    if !windows {
        return name;
    }
    let name: String = name
        .chars()
        .map(|c| match c {
            '\\' | '<' | '>' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if crate::paths::windows_refuses(&name) {
        format!("_{name}_")
    } else {
        name
    }
}

/// Whether the file store stands behind the keyring as its fallback. What protects a
/// password file is its mode, 0600, and Windows has no such thing: a keyring that refused a
/// write there must say so, not have the password land in a file nothing restricts. With
/// `NUTSH_KEYRING=0` the file store is the only store on every platform, because that is
/// what was asked for.
const FILE_BEHIND_KEYRING: bool = cfg!(not(windows));

/// What the platform keyring is to this run. "Not there" is two answers, and only one of them
/// is somebody asking for the file store.
#[cfg_attr(
    not(any(
        target_os = "macos",
        windows,
        all(target_os = "linux", feature = "linux-keyring")
    )),
    allow(dead_code)
)]
enum Keyring {
    /// Switched off with `NUTSH_KEYRING=0`, or not compiled in on this target.
    Off,
    /// Wanted, and the platform store could not be created; the reason is the store's own.
    Unavailable(String),
    Present(Box<dyn SecretStore>),
}

/// Stands where a keyring that could not be created would have stood, on a platform that does
/// not let the file store take its place: every request is answered with why, so the reason
/// reaches whoever asked instead of an empty list of stores reading as "no password stored".
struct NoKeyring(String);

impl NoKeyring {
    fn refusal(&self) -> ConfigError {
        ConfigError::SecretUnavailable(self.0.clone())
    }
}

impl SecretStore for NoKeyring {
    fn name(&self) -> &'static str {
        "keyring"
    }
    fn get(&self, _key: &str) -> Result<Option<String>, ConfigError> {
        Err(self.refusal())
    }
    fn set(&self, _key: &str, _value: &str) -> Result<(), ConfigError> {
        Err(self.refusal())
    }
    fn delete(&self, _key: &str) -> Result<(), ConfigError> {
        Err(self.refusal())
    }
}

/// The default order: the keyring when there is one, then the file store - unless this
/// platform does not let the file stand behind a keyring. There the file store is used only
/// when the keyring was switched off, never because it failed.
fn stores_from(
    keyring: Keyring,
    file_behind_keyring: bool,
    file: FileStore,
) -> Vec<Box<dyn SecretStore>> {
    let file = Box::new(file) as Box<dyn SecretStore>;
    match keyring {
        Keyring::Off => vec![file],
        Keyring::Present(keyring) if file_behind_keyring => vec![keyring, file],
        Keyring::Present(keyring) => vec![keyring],
        Keyring::Unavailable(_) if file_behind_keyring => vec![file],
        Keyring::Unavailable(why) => vec![Box::new(NoKeyring(why))],
    }
}

impl SecretStore for FileStore {
    fn name(&self) -> &'static str {
        "file"
    }

    fn get(&self, key: &str) -> Result<Option<String>, ConfigError> {
        match (Self::read(self.path_for(key))?, self.earlier_path_for(key)) {
            (None, Some(earlier)) => Self::read(earlier),
            (found, _) => Ok(found),
        }
    }

    /// Writes through a uniquely named 0600 temp file opened with `create_new` and renames it
    /// over the target, so a pre-existing file's mode is never inherited and a symlink planted
    /// at the target is replaced rather than followed. A directory this call creates is 0700;
    /// an existing one is left alone.
    fn set(&self, key: &str, value: &str) -> Result<(), ConfigError> {
        let path = self.path_for(key);
        // Asked before the write: with no file of its own, the earlier name is the one this
        // key was being read from.
        let superseded = self.earlier_path_for(key).filter(|_| !path.is_file());
        let dir = path.parent().unwrap_or(&self.dir).to_path_buf();
        crate::atomic::create_dir_private(&dir).map_err(|source| ConfigError::Write {
            path: dir.clone(),
            source,
        })?;
        // `path` is `dir.join(...)`, so this lands beside it in `dir`.
        let tmp = crate::atomic::temp_name(&path);
        let wrap = |source| ConfigError::Write {
            path: path.clone(),
            source,
        };
        let text = value.trim_end_matches(['\n', '\r']);
        if let Err(e) =
            crate::atomic::write_temp(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path))
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(wrap(e));
        }
        crate::atomic::sync_dir(&dir).map_err(wrap)?;
        // One copy, under the name that is read first: the value it replaces must not be
        // what a read finds the day this one is deleted. The key is stored by now, so a copy
        // that will not go is something to say and not a failed store: a caller told the
        // store failed would tell its user a value that is on disk was lost.
        if let Some(earlier) = superseded.filter(|p| p.is_file()) {
            self.note(match Self::remove(earlier.clone()) {
                Ok(()) => Self::removed_with_the_key(key, &earlier),
                Err(e) => format!(
                    "the API key is stored, but the file it was read from until now could not be removed ({e}); it holds the earlier value, and would be read again if the key's own file went"
                ),
            });
        }
        Ok(())
    }

    /// The key's own file, and the earlier name only where it is this key's: when it is the
    /// one being read, or holds the same value. A file there with another value while the key
    /// has its own is somebody's password, and stays.
    fn delete(&self, key: &str) -> Result<(), ConfigError> {
        let path = self.path_for(key);
        let Some(earlier) = self.earlier_path_for(key) else {
            return Self::remove(path);
        };
        // The only copy is the one that may have been somebody's password; a second copy of
        // the same value is the key's beyond doubt and goes without a word.
        let only = !path.is_file() && earlier.is_file();
        let ours = !path.is_file()
            || matches!(
                (Self::read(path.clone()), Self::read(earlier.clone())),
                (Ok(Some(a)), Ok(Some(b))) if a == b
            );
        let current = Self::remove(path);
        let before = if ours {
            Self::remove(earlier.clone())
        } else {
            Ok(())
        };
        if only && before.is_ok() {
            self.note(Self::removed_with_the_key(key, &earlier));
        }
        current.and(before)
    }

    fn notices(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .notices
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

/// Ordered backends. Reads return the first hit; writes go to the first backend that accepts;
/// deletes hit every backend. An unavailable backend is skipped, and only reported when no
/// backend could serve the request.
pub struct Secrets {
    stores: Vec<Box<dyn SecretStore>>,
}

/// The platform keyring, unless `NUTSH_KEYRING=0` or the platform store cannot be created.
#[cfg(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", feature = "linux-keyring")
))]
fn keyring_store() -> Keyring {
    let enabled = std::env::var("NUTSH_KEYRING")
        .map(|v| v != "0")
        .unwrap_or(true);
    if !enabled {
        return Keyring::Off;
    }
    match crate::keyring_store::KeyringStore::open() {
        Ok(keyring) => Keyring::Present(Box::new(keyring)),
        Err(why) => Keyring::Unavailable(why),
    }
}

/// No keyring backend is compiled in on this target.
#[cfg(not(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", feature = "linux-keyring")
)))]
fn keyring_store() -> Keyring {
    Keyring::Off
}

impl Secrets {
    pub fn with(stores: Vec<Box<dyn SecretStore>>) -> Secrets {
        Secrets { stores }
    }

    /// Keyring (when compiled in and `NUTSH_KEYRING` is not `0`), then the file store. On
    /// Windows the file store is there only when the keyring was switched off: see
    /// [`FILE_BEHIND_KEYRING`].
    pub fn default_stores() -> Secrets {
        Secrets {
            stores: stores_from(
                keyring_store(),
                FILE_BEHIND_KEYRING,
                FileStore::new(crate::paths::secrets_dir()),
            ),
        }
    }

    /// An unavailable backend is only reported when no backend answered at all; a clean
    /// not-found from any backend counts as served.
    pub fn get(&self, key: &str) -> Result<Option<(&'static str, String)>, ConfigError> {
        let mut unavailable = None;
        let mut served = false;
        for s in &self.stores {
            match s.get(key) {
                Ok(Some(v)) => return Ok(Some((s.name(), v))),
                Ok(None) => served = true,
                Err(e) => {
                    unavailable.get_or_insert(e);
                }
            }
        }
        match unavailable {
            Some(e) if !served => Err(e),
            _ => Ok(None),
        }
    }

    /// Which backend holds this key, without reading the password out of it. An unavailable
    /// backend is skipped: not knowing is reported as "not here", never as an error, because
    /// this only ever labels a column.
    pub fn locate(&self, key: &str) -> Option<&'static str> {
        self.stores
            .iter()
            .find(|s| s.exists(key).unwrap_or(false))
            .map(|s| s.name())
    }

    pub fn set(&self, key: &str, value: &str) -> Result<&'static str, ConfigError> {
        let mut reasons = Vec::new();
        for s in &self.stores {
            match s.set(key, value) {
                Ok(()) => return Ok(s.name()),
                Err(e) => reasons.push(format!("{}: {e}", s.name())),
            }
        }
        Err(ConfigError::SecretUnavailable(reasons.join("; ")))
    }

    /// What the backends did beyond what they were asked since this was last read: see
    /// [`SecretStore::notices`]. For the caller to show after a `set` or a `delete`.
    pub fn notices(&self) -> Vec<String> {
        self.stores.iter().flat_map(|s| s.notices()).collect()
    }

    /// Deletes from every backend that works, and returns one warning per backend that did
    /// not (`"{name} unreachable: {e}"`) for the caller to print. `Err` only when no backend
    /// could be reached at all, since then nothing was deleted anywhere.
    pub fn delete(&self, key: &str) -> Result<Vec<String>, ConfigError> {
        let mut warnings = Vec::new();
        let mut first_err = None;
        let mut deleted = false;
        for s in &self.stores {
            match s.delete(key) {
                Ok(()) => deleted = true,
                Err(e) => {
                    warnings.push(format!("{} unreachable: {e}", s.name()));
                    first_err.get_or_insert(e);
                }
            }
        }
        match first_err {
            Some(e) if !deleted => Err(e),
            _ => Ok(warnings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_store_round_trips_with_0600() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join("secrets"));
        assert_eq!(store.get("admin@pc:9440").unwrap(), None);
        assert!(!store.exists("admin@pc:9440").unwrap());
        store.set("admin@pc:9440", "s3cret\n").unwrap();
        assert_eq!(
            store.get("admin@pc:9440").unwrap().as_deref(),
            Some("s3cret")
        );
        assert!(store.exists("admin@pc:9440").unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let f = dir.path().join("secrets").join("admin@pc_9440");
            assert_eq!(
                std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(dir.path().join("secrets"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        store.delete("admin@pc:9440").unwrap();
        store.delete("admin@pc:9440").unwrap();
        assert_eq!(store.get("admin@pc:9440").unwrap(), None);
    }

    /// The file store stands behind a keyring only where a file's mode protects it, and with
    /// the keyring switched off it is the store, everywhere. A keyring that was wanted and
    /// could not be created is a third case: where the file may not stand behind it, nothing
    /// takes its place, and what answers instead says why.
    #[test]
    fn the_file_store_backs_a_keyring_only_where_allowed() {
        let present = || Keyring::Present(Box::new(MemoryStore::default()));
        let unavailable = || Keyring::Unavailable("no daemon".to_string());
        let names = |keyring: Keyring, behind: bool| -> Vec<&'static str> {
            stores_from(keyring, behind, FileStore::new("unused"))
                .iter()
                .map(|s| s.name())
                .collect()
        };
        assert_eq!(names(present(), true), ["memory", "file"]);
        assert_eq!(names(present(), false), ["memory"]);
        assert_eq!(names(Keyring::Off, true), ["file"]);
        assert_eq!(names(Keyring::Off, false), ["file"]);
        assert_eq!(names(unavailable(), true), ["file"]);
        assert_eq!(names(unavailable(), false), ["keyring"]);
    }

    /// A keyring that could not be created, where no file may stand in for it: nothing is
    /// written anywhere, and every answer carries the store's own reason rather than reading
    /// as "nothing stored".
    #[test]
    fn a_keyring_that_cannot_be_created_writes_no_file_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let file = FileStore::new(dir.path().join("secrets"));
        let secrets = Secrets::with(stores_from(
            Keyring::Unavailable("no daemon".to_string()),
            false,
            file,
        ));
        let refused = secrets.set("admin@pc:9440", "s3cret").unwrap_err();
        assert!(refused.to_string().contains("no daemon"), "{refused}");
        assert!(
            !dir.path().join("secrets").exists(),
            "a refused write left something on disk"
        );
        let unread = secrets.get("admin@pc:9440").unwrap_err();
        assert!(unread.to_string().contains("no daemon"), "{unread}");
        assert_eq!(secrets.locate("admin@pc:9440"), None);
        assert!(secrets.delete("admin@pc:9440").is_err());

        // Where the file may stand behind the keyring, the same failure is the file's turn.
        let file = FileStore::new(dir.path().join("secrets"));
        let secrets = Secrets::with(stores_from(
            Keyring::Unavailable("no daemon".to_string()),
            true,
            file,
        ));
        assert_eq!(secrets.set("admin@pc:9440", "s3cret").unwrap(), "file");
    }

    /// A key names one file in the store's own directory on every platform: a `\` would be a
    /// path separator on Windows, where a domain user name carries one. What Windows would
    /// refuse as a name after that - a device, a control character - is changed there too,
    /// and nowhere else.
    #[test]
    fn a_key_is_one_file_name_on_windows_too() {
        assert_eq!(file_name_for("admin@pc:9440", false), "admin@pc_9440");
        assert_eq!(file_name_for("admin@pc:9440", true), "admin@pc_9440");
        assert_eq!(file_name_for("a/b@pc:9440", false), "a_b@pc_9440");
        assert_eq!(
            file_name_for("LAB\\admin@pc:9440", false),
            "LAB\\admin@pc_9440",
            "unchanged where a backslash is an ordinary character"
        );
        assert_eq!(
            file_name_for("LAB\\admin@pc:9440", true),
            "LAB_admin@pc_9440"
        );
        assert_eq!(
            file_name_for("apikey:..\\..\\x?*<>|\"@pc:9440", true),
            "apikey_.._.._x______@pc_9440"
        );
        for (key, unix) in [
            ("aux.ops@pc:9440", "aux.ops@pc_9440"),
            ("com1.@pc:9440", "com1.@pc_9440"),
            ("NUL", "NUL"),
            ("ops@pc.", "ops@pc."),
            ("a\tb@pc:9440", "a\tb@pc_9440"),
        ] {
            assert_eq!(file_name_for(key, false), unix, "{key:?}");
            let name = file_name_for(key, true);
            assert!(!crate::paths::windows_refuses(&name), "{key:?}: {name:?}");
        }
        assert_eq!(file_name_for("aux.ops@pc:9440", true), "_aux.ops@pc_9440_");
        assert_eq!(file_name_for("a\tb@pc:9440", true), "a_b@pc_9440");
    }

    /// An API key for account X and a password for a user named `apikey_X` are two files.
    /// Beside the passwords, the key's file name is one a user name can spell.
    #[test]
    fn a_key_and_a_password_never_share_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join("secrets"));
        let key = crate::secret_key_for(crate::Auth::ApiKey, "svc", "pc", 9440);
        let password = crate::secret_key_for(crate::Auth::Password, "apikey_svc", "pc", 9440);
        assert_ne!(store.path_for(&key), store.path_for(&password));
        store.set(&key, "the-key").unwrap();
        store.set(&password, "the-password").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("the-key"));
        assert_eq!(
            store.get(&password).unwrap().as_deref(),
            Some("the-password")
        );
        // Storing the key again and deleting it both leave the password alone.
        store.set(&key, "the-next-key").unwrap();
        store.delete(&key).unwrap();
        assert_eq!(
            store.get(&password).unwrap().as_deref(),
            Some("the-password")
        );
        // A user name cannot reach into the keys' directory either.
        let sneaky = crate::secret_key_for(crate::Auth::Password, "apikey/svc", "pc", 9440);
        assert_eq!(
            store.path_for(&sneaky).parent(),
            Some(dir.path().join("secrets").as_path())
        );
        // Nor can one that spells the very prefix a key is stored under: it is one entry in
        // no store, the keyring included.
        let prefixed = crate::secret_key_for(crate::Auth::Password, "apikey:svc", "pc", 9440);
        store.set(&key, "the-key").unwrap();
        assert_ne!(prefixed, key);
        assert_eq!(
            store.path_for(&prefixed).parent(),
            Some(dir.path().join("secrets").as_path())
        );
        assert_eq!(store.get(&prefixed).unwrap(), None);
        // And the name that escape gives is no other user's: two user names are never one
        // entry.
        let twice = crate::secret_key_for(crate::Auth::Password, "password:apikey:svc", "pc", 9440);
        assert_ne!(twice, prefixed);
    }

    /// The keys' directory is as private as the one it is in.
    #[cfg(unix)]
    #[test]
    fn a_key_file_is_0600_in_a_0700_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join("secrets"));
        store.set("apikey:svc@pc:9440", "the-key").unwrap();
        let file = dir
            .path()
            .join("secrets")
            .join("apikey")
            .join("svc@pc_9440");
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }

    /// A key filed beside the passwords, where keys were first kept, is still found and read.
    /// Storing it again leaves one copy and deleting it leaves none: a copy left under the
    /// old name would be read back after the key it holds was replaced or revoked.
    #[test]
    fn a_key_under_its_earlier_file_name_is_read_then_replaced_or_deleted() {
        const KEY: &str = "apikey:svc@pc:9440";
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        let earlier = secrets.join("apikey_svc@pc_9440");
        let plant = |value: &str| {
            std::fs::create_dir_all(&secrets).unwrap();
            std::fs::write(&earlier, value).unwrap();
        };

        plant("old-key\n");
        assert!(store.exists(KEY).unwrap());
        assert_eq!(store.get(KEY).unwrap().as_deref(), Some("old-key"));
        assert!(earlier.exists(), "reading moves nothing");
        store.set(KEY, "new-key").unwrap();
        assert!(!earlier.exists(), "replaced, not kept beside its successor");
        assert_eq!(store.get(KEY).unwrap().as_deref(), Some("new-key"));
        store.delete(KEY).unwrap();
        assert_eq!(store.get(KEY).unwrap(), None);
        assert!(!store.exists(KEY).unwrap());

        // Deleted while it is the only copy, and when it is a second copy of the same value.
        plant("old-key");
        store.delete(KEY).unwrap();
        assert!(!earlier.exists());
        store.set(KEY, "new-key").unwrap();
        plant("new-key");
        store.delete(KEY).unwrap();
        assert!(!earlier.exists());
        assert_eq!(store.get(KEY).unwrap(), None);

        // A password has one name, and a file that looks like an earlier key is not touched
        // on its behalf.
        plant("old-key");
        store.set("admin@pc:9440", "pw").unwrap();
        store.delete("admin@pc:9440").unwrap();
        assert!(earlier.exists());
    }

    /// The limit of reading the earlier name. It is the one name a key and a password can
    /// both have, and nothing in the file says which it holds: while the key has no file of
    /// its own, what is there is taken for the key. Once the key has its file, the two are
    /// apart for good, in both directions.
    #[test]
    fn a_file_under_the_earlier_name_is_the_keys_until_the_key_has_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join("secrets"));
        let key = crate::secret_key_for(crate::Auth::ApiKey, "svc", "pc", 9440);
        let password = crate::secret_key_for(crate::Auth::Password, "apikey_svc", "pc", 9440);

        store.set(&password, "the-password").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("the-password"));
        store.set(&key, "the-key").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("the-key"));
        assert_eq!(store.get(&password).unwrap(), None, "taken for the old key");

        // From here on neither is ever read, replaced or deleted as the other.
        store.set(&password, "the-password").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("the-key"));
        assert_eq!(
            store.get(&password).unwrap().as_deref(),
            Some("the-password")
        );
        store.set(&key, "the-next-key").unwrap();
        store.delete(&key).unwrap();
        assert_eq!(
            store.get(&password).unwrap().as_deref(),
            Some("the-password")
        );
        // The key is gone and the password is all that is left under the earlier name, so the
        // limit applies again: a key context with nothing stored would read it.
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("the-password"));
        // A key is never handed to a password context, whatever is stored.
        store.delete(&password).unwrap();
        store.set(&key, "the-key").unwrap();
        assert_eq!(store.get(&password).unwrap(), None);
    }

    /// A file under the earlier name that goes with the key may have been a password, and
    /// nothing else would say it went. Storing the key and deleting it each say so once,
    /// naming the file and the user whose password has that name. A second copy of the key's
    /// own value is the key's beyond doubt, and a password never has an earlier name: neither
    /// has anything to say.
    #[test]
    fn a_file_under_the_earlier_name_never_goes_without_a_word() {
        const KEY: &str = "apikey:svc@pc:9440";
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        let earlier = secrets.join("apikey_svc@pc_9440");
        let plant = |value: &str| {
            std::fs::create_dir_all(&secrets).unwrap();
            std::fs::write(&earlier, value).unwrap();
        };
        let said = |notices: Vec<String>| {
            assert_eq!(notices.len(), 1, "{notices:?}");
            let notice = &notices[0];
            assert!(notice.contains(&earlier.display().to_string()), "{notice}");
            assert_eq!(
                notice.lines().nth(1),
                Some("if it held the password of user apikey_svc instead, store that again"),
                "{notice}"
            );
            assert!(!notice.contains("somebodys-password"), "{notice}");
        };

        plant("somebodys-password");
        assert!(store.notices().is_empty(), "reading says nothing");
        store.get(KEY).unwrap();
        assert!(store.notices().is_empty(), "reading says nothing");
        store.set(KEY, "the-key").unwrap();
        assert!(!earlier.exists());
        said(store.notices());
        assert!(store.notices().is_empty(), "said once");

        // With the key's own file in place, a file under the earlier name is left alone and
        // nothing is said about it.
        plant("somebodys-password");
        store.set(KEY, "the-next-key").unwrap();
        store.delete(KEY).unwrap();
        assert!(earlier.exists());
        assert!(store.notices().is_empty());

        // The key's file is gone, so the earlier name is the key again, and deleting it says so.
        store.delete(KEY).unwrap();
        assert!(!earlier.exists());
        said(store.notices());

        // A second copy of the same value, and a delete that found nothing.
        store.set(KEY, "the-key").unwrap();
        plant("the-key");
        store.delete(KEY).unwrap();
        store.delete(KEY).unwrap();
        assert!(!earlier.exists());
        assert!(store.notices().is_empty());

        // A password has one name.
        plant("somebodys-password");
        store.set("apikey_svc@pc:9440", "another").unwrap();
        store.delete("apikey_svc@pc:9440").unwrap();
        assert!(store.notices().is_empty());

        // The facade hands the same sentences on, once.
        plant("somebodys-password");
        let facade = Secrets::with(vec![Box::new(FileStore::new(&secrets))]);
        facade.set(KEY, "the-key").unwrap();
        said(facade.notices());
        assert!(facade.notices().is_empty());
    }

    /// The key is stored once its own file is written. A file under the earlier name that
    /// cannot be removed afterwards is said, and is not a failed store: the caller would tell
    /// its user that a value which is on disk was lost.
    #[cfg(unix)]
    #[test]
    fn a_key_is_stored_even_when_its_earlier_file_will_not_go() {
        use std::os::unix::fs::PermissionsExt;
        const KEY: &str = "apikey:svc@pc:9440";
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        // The keys' directory exists and can be written; the one above it cannot, so nothing
        // in it can be unlinked.
        store.set("apikey:other@pc:9440", "x").unwrap();
        let earlier = secrets.join("apikey_svc@pc_9440");
        std::fs::write(&earlier, "the-old-key").unwrap();
        let mode = |m| std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        if std::fs::write(secrets.join(".probe"), "").is_ok() {
            // Root: the mode does not bind, and there is nothing to show.
            mode(0o700).unwrap();
            return;
        }
        let stored = store.set(KEY, "the-new-key");
        mode(0o700).unwrap();
        stored.expect("the key is stored");
        assert_eq!(
            std::fs::read_to_string(store.path_for(KEY)).unwrap(),
            "the-new-key"
        );
        assert_eq!(store.get(KEY).unwrap().as_deref(), Some("the-new-key"));
        assert!(earlier.exists());
        let notices = store.notices();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("is stored"), "{notices:?}");
        assert!(notices[0].contains("could not be removed"), "{notices:?}");
        assert!(
            !notices[0].contains("the-old-key") && !notices[0].contains("the-new-key"),
            "{notices:?}"
        );
    }

    /// A secret file that cannot be read is not reported as stored: what `ctx list` and the
    /// Contexts screen show in the SECRET column is whether a connect would find a secret,
    /// and it would not find this one.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_not_a_stored_secret() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        store.set("admin@pc:9440", "s3cret").unwrap();
        let file = store.path_for("admin@pc:9440");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            // Root reads it whatever the mode says.
            return;
        }
        assert!(store.exists("admin@pc:9440").is_err());
        let facade = Secrets::with(vec![Box::new(FileStore::new(&secrets))]);
        assert_eq!(facade.locate("admin@pc:9440"), None);
    }

    struct Broken;
    impl SecretStore for Broken {
        fn name(&self) -> &'static str {
            "broken"
        }
        fn get(&self, _: &str) -> Result<Option<String>, ConfigError> {
            Err(ConfigError::SecretUnavailable("no daemon".into()))
        }
        fn set(&self, _: &str, _: &str) -> Result<(), ConfigError> {
            Err(ConfigError::SecretUnavailable("no daemon".into()))
        }
        fn delete(&self, _: &str) -> Result<(), ConfigError> {
            Err(ConfigError::SecretUnavailable("no daemon".into()))
        }
    }

    #[test]
    fn facade_falls_back_past_an_unavailable_store() {
        let secrets = Secrets::with(vec![Box::new(Broken), Box::new(MemoryStore::default())]);
        assert_eq!(secrets.set("k", "v").unwrap(), "memory");
        assert_eq!(secrets.get("k").unwrap(), Some(("memory", "v".to_string())));
        assert_eq!(secrets.locate("k"), Some("memory"));
        let warnings = secrets.delete("k").unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("broken unreachable"),
            "{:?}",
            warnings[0]
        );
        assert_eq!(secrets.get("k").unwrap(), None);
        let only_broken = Secrets::with(vec![Box::new(Broken)]);
        assert!(matches!(
            only_broken.set("k", "v"),
            Err(ConfigError::SecretUnavailable(_))
        ));
        assert!(matches!(
            only_broken.get("k"),
            Err(ConfigError::SecretUnavailable(_))
        ));
        assert!(matches!(
            only_broken.delete("k"),
            Err(ConfigError::SecretUnavailable(_))
        ));
    }

    /// A password file someone else planted must not keep its own mode: the rename swaps in
    /// our 0600 temp file, and no temp file is left behind.
    #[cfg(unix)]
    #[test]
    fn file_store_replaces_a_planted_world_readable_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        let path = store.path_for("admin@pc:9440");
        std::fs::create_dir_all(&secrets).unwrap();
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        store.set("admin@pc:9440", "new").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(store.get("admin@pc:9440").unwrap().as_deref(), Some("new"));
        let left: Vec<_> = std::fs::read_dir(&secrets)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("admin@pc_9440")]);
    }

    /// A symlink planted at the password path must be replaced, not followed: writing through
    /// it would hand an attacker our password or let them clobber a file we can write.
    #[cfg(unix)]
    #[test]
    fn file_store_does_not_follow_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        let store = FileStore::new(&secrets);
        std::fs::create_dir_all(&secrets).unwrap();
        let target = dir.path().join("victim");
        std::fs::write(&target, "untouched").unwrap();
        let link = store.path_for("admin@pc:9440");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        store.set("admin@pc:9440", "new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_file()
        );
        assert_eq!(store.get("admin@pc:9440").unwrap().as_deref(), Some("new"));
    }
}
