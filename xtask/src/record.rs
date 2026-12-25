//! Record redacted fixtures from a live Prism Central into `crates/mockpc/fixtures-lab`.
//!
//! Recording never targets the curated `crates/mockpc/fixtures` tree: those files are
//! test inputs, and a recording would silently rewrite what the suite asserts against.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail};
use nutsh_catalog::secret::{OPAQUE_KEY, is_key_material, is_secret_name};
use nutsh_catalog::{KINDS, Kind, lookup};
use nutsh_prism::{Client, ListOptions, Profile};
use regex::Regex;
use serde_json::Value;

pub struct RecordArgs {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub insecure: bool,
    pub ca_bundle: Option<PathBuf>,
    pub kinds: Vec<String>,
    pub pages: u32,
    pub out: PathBuf,
    /// The curated `crates/mockpc/fixtures` tree, which `out` must never resolve to.
    pub curated_dir: PathBuf,
}

/// Takes `NUTSH_PASSWORD` out of this process's environment, so that child processes do not
/// inherit it, and returns it. `None` means the caller should prompt instead; a value that
/// is not UTF-8 is an error rather than a silent fall-through to the prompt.
///
/// Must be called from the top of `main`, before the runtime or any other thread exists.
pub fn env_password() -> Result<Option<String>> {
    let Some(raw) = std::env::var_os("NUTSH_PASSWORD") else {
        return Ok(None);
    };
    // SAFETY: called from `main` before the tokio runtime or any other thread is
    // created, so no other thread can be reading the environment concurrently.
    unsafe { std::env::remove_var("NUTSH_PASSWORD") };
    let p = raw
        .into_string()
        .map_err(|_| anyhow!("NUTSH_PASSWORD is not valid UTF-8"))?;
    Ok(Some(p))
}

/// Namespaces held back from a default recording: identity, RBAC, licensing, multi-tenancy.
const EXCLUDED_NAMESPACES: &[&str] = &["iam", "security", "licensing", "tenancy"];
/// Substrings of a kind id that mark it as identity- or secret-bearing.
const EXCLUDED_KIND_MARKERS: &[&str] = &[
    "Credential",
    "Password",
    "Certificate",
    "KeyManagement",
    "LicenseKey",
    "User",
];

fn excluded_by_default(kind: &Kind) -> bool {
    EXCLUDED_NAMESPACES.contains(&kind.namespace)
        || EXCLUDED_KIND_MARKERS.iter().any(|m| kind.id.contains(m))
}

/// An existing path resolved through symlinks and `..`; anything else as written, so two
/// spellings of the same directory compare equal without requiring either to exist.
fn resolved(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

pub async fn record(args: RecordArgs) -> Result<()> {
    if resolved(&args.out) == resolved(&args.curated_dir) {
        bail!(
            "refusing to record into the curated fixture directory {}; use --out",
            args.out.display()
        );
    }
    // Read before anything is asked of the Prism Central: a file beside the recording that
    // cannot be read should cost no authentication.
    let beside = Beside::of(&args.out)?;
    let profile = Profile {
        host: args.host,
        port: args.port,
        username: args.username,
        verify_tls: !args.insecure,
        ca_bundle: args.ca_bundle,
        plain_http: false,
        scheme: nutsh_prism::Scheme::Basic,
    };
    let client = Client::connect(&profile, &args.password)?;
    // Fixtures are keyed by the catalog path; the request goes to whatever version the PC
    // serves, so an older PC can still be recorded.
    client.negotiate().await?;
    let kinds: Vec<&'static Kind> = if args.kinds.is_empty() {
        let listable: Vec<&'static Kind> = KINDS
            .iter()
            .filter(|k| k.is_top_level() && !k.preview && !k.list_params.required)
            .collect();
        let kept: Vec<&'static Kind> = listable
            .iter()
            .copied()
            .filter(|k| !excluded_by_default(k))
            .collect();
        eprintln!(
            "excluded {} identity/secret kinds; pass --kinds to record them explicitly",
            listable.len() - kept.len()
        );
        kept
    } else {
        args.kinds
            .iter()
            .map(|t| {
                let kind = lookup(t)
                    .into_iter()
                    .next()
                    .with_context(|| format!("unknown kind {t}"))?;
                if t.as_str() != kind.id {
                    eprintln!("resolved {t} -> {}", kind.id);
                }
                Ok(kind)
            })
            .collect::<Result<_>>()?
    };
    let opts = ListOptions::default();
    // Everything is fetched before anything is written: a value one kind hashes under a key
    // that names it is spelled out by another kind under a key that does not, and only the
    // whole recording holds both halves.
    let mut pages: Vec<(&'static Kind, usize)> = Vec::new();
    let mut docs: Vec<Value> = Vec::new();
    for kind in kinds {
        let mut items = Vec::new();
        for page in 0..args.pages {
            match client.list_page(kind, page, &opts).await {
                Ok(p) => {
                    let n = p.entities.len();
                    items.extend(p.entities.into_iter().map(|e| e.raw));
                    // A short page is the last one, and a kind without `$page` has only one.
                    if n < opts.limit as usize || !kind.list_params.page {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("skip {:<40} {e}", kind.id);
                    break;
                }
            }
        }
        if items.is_empty() {
            continue;
        }
        pages.push((kind, items.len()));
        docs.push(Value::Array(items));
    }
    let paths: Vec<PathBuf> = pages
        .iter()
        .map(|(kind, _)| {
            args.out
                .join(kind.list_path.trim_start_matches('/'))
                .with_extension("json")
        })
        .collect();
    // What the tree already holds and this run does not replace is part of the same
    // recording: its licence placeholders are taken, and what it holds hashed is evidence.
    docs.extend(
        beside
            .own
            .into_iter()
            .filter(|(file, _)| !paths.contains(file))
            .map(|(_, doc)| doc),
    );
    let mut corpus = vec![Recording {
        docs,
        host: profile.host.clone(),
    }];
    corpus.extend(beside.others.into_iter().map(|docs| Recording {
        docs,
        host: String::new(),
    }));
    let masked = mask_corpus(corpus).swap_remove(0);
    let mut refused = 0usize;
    // The pages this run fetched come first, so the zip stops where they do.
    for (((kind, count), path), (items, crossed)) in pages
        .into_iter()
        .zip(paths)
        .zip(masked.docs.into_iter().zip(masked.crossed))
    {
        for note in &crossed {
            eprintln!("crossed {}: {note}", path.display());
        }
        let text = serde_json::to_string_pretty(&items)?;
        let found = leaks(&items, &profile.host);
        if !found.is_empty() {
            let head: Vec<&str> = found.iter().take(3).map(String::as_str).collect();
            eprintln!("refusing to write {}: {}", path.display(), head.join(", "));
            refused += 1;
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        std::fs::write(&path, &text)?;
        eprintln!("{:<40} {:>4} -> {}", kind.id, count, path.display());
    }
    if refused > 0 {
        bail!("leak scan refused {refused} fixture(s); those files were not written");
    }
    Ok(())
}

/// What a recording is named by: `fixtures-lab` and every sibling recorded from another
/// Prism Central. The curated and the demo trees are written by hand, hold invented values in
/// the very shapes the masker takes out, and are never masked.
const RECORDING_PREFIX: &str = "fixtures-lab";

fn is_recording(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(RECORDING_PREFIX))
}

/// The recording `p` is, or sits inside.
fn recording_root(p: &Path) -> Option<PathBuf> {
    resolved(p)
        .ancestors()
        .find(|a| is_recording(a))
        .map(Path::to_path_buf)
}

/// `root` and every recording that stands beside it, in name order.
fn recordings_beside(root: &Path) -> Result<Vec<PathBuf>> {
    let mut roots = vec![root.to_path_buf()];
    if let Some(parent) = root.parent().filter(|p| p.is_dir()) {
        for entry in std::fs::read_dir(parent).with_context(|| parent.display().to_string())? {
            let path = entry?.path();
            if path.is_dir() && is_recording(&path) {
                roots.push(path);
            }
        }
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// Every fixture of one recording as (file, text, document), in path order.
fn read_recording(root: &Path) -> Result<Vec<(PathBuf, String, Value)>> {
    let mut files = Vec::new();
    if root.is_dir() {
        json_files(root, &mut files)?;
    }
    files.sort();
    files
        .into_iter()
        .map(|file| {
            let text =
                std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
            let value = serde_json::from_str(&text).with_context(|| file.display().to_string())?;
            Ok((file, text, value))
        })
        .collect()
}

/// What stands on disk around a recording about to be written: the files its own tree holds
/// already, and the other recordings beside it.
struct Beside {
    own: Vec<(PathBuf, Value)>,
    others: Vec<Vec<Value>>,
}

impl Beside {
    fn of(out: &Path) -> Result<Beside> {
        let own = read_recording(out)?
            .into_iter()
            .map(|(file, _, doc)| (file, doc))
            .collect();
        let mut others = Vec::new();
        // Only a tree named as a recording has recordings for neighbours: `--out /tmp/x`
        // stands beside whatever else is in `/tmp`.
        if let Some(root) = recording_root(out) {
            for other in recordings_beside(&root)? {
                if other != root {
                    others.push(
                        read_recording(&other)?
                            .into_iter()
                            .map(|(_, _, doc)| doc)
                            .collect(),
                    );
                }
            }
        }
        Ok(Beside { own, others })
    }
}

/// One file a scrub would rewrite, or would refuse to.
pub struct Rewrite {
    pub file: PathBuf,
    /// Lines that differ between the file and what the masker makes of it.
    pub lines: usize,
    /// What the pass across documents put out, as path and hashed form: read these by eye,
    /// because that pass is the one that can take a product's word for somebody's name.
    pub crossed: Vec<String>,
    /// What the leak scan still finds in the masked document; not empty means not written.
    pub leaks: Vec<String>,
    out: String,
}

/// What a scrub of `paths` would do, without doing it: the recordings read, and the files
/// among them that are not what the masker would write today.
///
/// A recording is masked whole. A path names the recording it belongs to, every file of
/// that recording is a candidate, and every recording beside it is read for what it holds
/// hashed - the same corpus the guard over the committed recordings judges, so that what the
/// guard refuses a scrub clears, whichever tree was named.
pub fn pending(paths: &[PathBuf], curated_dir: &Path) -> Result<(usize, Vec<Rewrite>)> {
    let curated = resolved(curated_dir);
    let mut targets = Vec::new();
    for p in paths {
        if resolved(p).starts_with(&curated) {
            bail!(
                "refusing to scrub the curated fixture directory {}: it is test input, not a recording",
                p.display()
            );
        }
        let Some(root) = recording_root(p) else {
            bail!(
                "refusing to scrub {}: only a recording, a tree named `{RECORDING_PREFIX}*`, is \
                 masked; anything else is written by hand",
                p.display()
            );
        };
        targets.push(root);
    }
    targets.sort();
    targets.dedup();
    let mut roots = Vec::new();
    for root in &targets {
        roots.extend(recordings_beside(root)?);
    }
    roots.sort();
    roots.dedup();

    let mut files = Vec::new();
    let mut corpus = Vec::new();
    for root in &roots {
        let (mut names, mut docs) = (Vec::new(), Vec::new());
        for (file, text, doc) in read_recording(root)? {
            names.push((file, text));
            docs.push(doc);
        }
        files.push(names);
        corpus.push(Recording {
            docs,
            host: String::new(),
        });
    }
    let (mut read, mut rewrites) = (0usize, Vec::new());
    for ((root, names), masked) in roots.iter().zip(files).zip(mask_corpus(corpus)) {
        if !targets.contains(root) {
            continue;
        }
        read += names.len();
        for (((file, text), doc), crossed) in names.into_iter().zip(masked.docs).zip(masked.crossed)
        {
            let out = serde_json::to_string_pretty(&doc)?;
            if out == text {
                continue;
            }
            let lines = text
                .lines()
                .zip(out.lines())
                .filter(|(a, b)| a != b)
                .count()
                .max(1);
            rewrites.push(Rewrite {
                file,
                lines,
                crossed,
                leaks: leaks(&doc, ""),
                out,
            });
        }
    }
    Ok((read, rewrites))
}

/// Re-apply the masking to fixtures that were recorded earlier, in place.
///
/// A masking rule is tightened after the fact - a real serial found in a committed file -
/// and by then the recording may be unreachable, so re-recording is not on the table. The scrub
/// runs the recorder's own passes over the committed JSON exactly as a recording would
/// ([`pending`] says over which files). Masking is idempotent, so what changes is what the new
/// rule newly catches. Never a tree that is not a recording: the curated and the demo files
/// are hand-written test inputs, and masking them would rewrite what the suite asserts against.
pub fn scrub(paths: &[PathBuf], curated_dir: &Path, check: bool) -> Result<()> {
    let (read, rewrites) = pending(paths, curated_dir)?;
    let (mut changed, mut refused) = (0usize, 0usize);
    for rewrite in &rewrites {
        let file = rewrite.file.display();
        if !rewrite.leaks.is_empty() {
            let head: Vec<&str> = rewrite.leaks.iter().take(3).map(String::as_str).collect();
            eprintln!("refusing to write {file}: {}", head.join(", "));
            refused += 1;
            continue;
        }
        changed += 1;
        eprintln!(
            "{} {:>5} line(s) {file}",
            if check { "would change" } else { "rewrote    " },
            rewrite.lines,
        );
        for note in &rewrite.crossed {
            eprintln!("    crossed {note}");
        }
        if !check {
            std::fs::write(&rewrite.file, &rewrite.out)
                .with_context(|| rewrite.file.display().to_string())?;
        }
    }
    eprintln!(
        "{changed} of {read} file(s) {}",
        if check { "would change" } else { "changed" }
    );
    if refused > 0 {
        bail!("leak scan refused {refused} fixture(s); those files were left as they were");
    }
    Ok(())
}

/// Every `.json` under `p`, or `p` itself when it is one.
fn json_files(p: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if p.is_file() {
        out.push(p.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(p).with_context(|| p.display().to_string())? {
        let path = entry?.path();
        if path.is_dir() {
            json_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
            out.push(path);
        }
    }
    Ok(())
}

/// What a secret is replaced by, and a fixed point of the masker: whatever key it later
/// turns up under, the placeholder is left alone rather than hashed, so a fixture says
/// plainly that the recorder took the value out.
///
/// The vocabulary beside it - [`OPAQUE_KEY`], the markers, the one suffix, the exceptions and
/// [`is_key_material`] - is [`nutsh_catalog::secret`], shared with the generator and with
/// `nutsh_core::cache` so that what the leak scan takes out of a fixture is what
/// `gen-catalog` refuses to make a column of and what the cache deletes before writing a row.
const REDACTED: &str = "[redacted]";

/// A list under a secret-marked key: keep the shape, redact the leaves. Bare strings in
/// such a list are the secret itself; objects are walked so their own keys are judged on
/// their merits, which is what turns `authorizedPublicKeyList` into a real list of entries
/// whose `key` alone is redacted rather than one opaque `"[redacted]"` string.
fn redact_secret_list(items: Vec<Value>, host: &str, subs: &mut Subs) -> Value {
    Value::Array(
        items
            .into_iter()
            .map(|item| match item {
                Value::String(_) => Value::String(REDACTED.into()),
                Value::Array(inner) => redact_secret_list(inner, host, subs),
                other => redact_value(other, "", host, subs),
            })
            .collect(),
    )
}

/// Lowercase key names whose string value is hashed, beyond the `*name` suffix and the
/// [`HASHED_KEY_MARKERS`].
///
/// `paramvalue` is the alert parameter bag: `parameters[].paramValue.stringValue` is an
/// untyped carrier whose key promises nothing, and a recording proves what it in fact
/// holds - gateway and load-balancer names, node and block serials, a `PC_<addr>:<cluster>`
/// string. Nothing about the key can tell one from a harmless `/home`, so the whole bag is
/// hashed and the rendered `title` is repaired from it by [`substitute`].
///
/// `vmcategories` is `VmRecoveryPoint.vmCategories`: a list of `key/value` strings whose two
/// halves are both named by whoever made the category, so a recorded one can carry an
/// organisation's name and the name of a Kubernetes cluster - `Owner/Production`,
/// `KubernetesClusterName/mgmt-prod` - into a file bound for the repository. The whole entry
/// is hashed because the key half names the owner as readily as the value half does; every other
/// category field in the corpus is a `categoryExtId`, which is a uuid and stays.
///
/// `versiondescription` is `TemplateVersionSpec.versionDescription`: free text typed by
/// whoever saved the template version, as `description` beside it is.
///
/// `switchdeviceid` is `HostNic.switchDeviceId`: the LLDP system name of the switch a NIC is
/// cabled to, which is whatever its operator called it and so a host name under another key.
/// `switchVendorInfo` beside it is the vendor's firmware banner and stays, as `entityModel` does.
const HASHED_KEYS: &[&str] = &[
    "description",
    "versiondescription",
    "endpoint",
    "fqdn",
    "hostname",
    "username",
    "emailid",
    "createdby",
    "lastupdatedby",
    "ownedby",
    "owner",
    "serviceaccount",
    "firstname",
    "lastname",
    "paramvalue",
    "vmcategories",
    "switchdeviceid",
];

/// Lowercase substrings that mark a key as identity-bearing wherever they sit in the name,
/// the way [`nutsh_catalog::secret::SECRET_KEY_MARKERS`] does for credentials.
///
/// `serial` is matched by *contains* because the v4 field is `serialId`: an ends-with rule
/// caught `nodeSerial` and `blockSerial` and let every drive serial through, both in
/// `Host.disk[].serialId` and in `Vm.disks[].backingInfo.serialId`. A secret or an
/// identifier is named for what it is, and the name is as often a prefix as a suffix.
const HASHED_KEY_MARKERS: &[&str] = &["serial"];

fn is_hashed_key(lower: &str) -> bool {
    lower.ends_with("name")
        || HASHED_KEY_MARKERS.iter().any(|m| lower.contains(m))
        || HASHED_KEYS.contains(&lower)
}

/// Lowercase key suffixes that carry a hostname the address masker cannot see:
/// `smtpServer`, `endpointUrl`, `searchDomain`, `iscsiTargetAddress`.
///
/// Singular and plural are both spelled out because the API uses both - `searchDomains`,
/// `nameServers`, `learnedIpAddresses` - and a suffix rule that knows only the singular
/// misses the plural exactly as `*serial` misses `serialId`. A recorded `searchDomains` holds
/// real DNS domains.
const HOST_KEY_SUFFIXES: &[&str] = &[
    "url",
    "urls",
    "uri",
    "uris",
    "domain",
    "domains",
    "server",
    "servers",
    "address",
    "addresses",
];

/// A key that carries a hostname. What it carries is judged separately by [`hash_or_mask`]:
/// an address is masked into the documentation ranges rather than hashed, which keeps
/// `ipAddress` and `macAddress` shaped like the real thing.
fn is_host_key(lower: &str) -> bool {
    HOST_KEY_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// Deterministic: identity-bearing strings hashed, addresses masked, licence identifiers
/// numbered, secret-looking keys replaced, `$reserved` dropped. extIds are kept so references
/// stay resolvable, and `$`-prefixed keys carry schema identity so their values are left
/// exactly as they are.
///
/// Idempotent: masking an already-masked document returns it unchanged, so [`scrub`] can
/// re-run a tightened rule over a recorded corpus and rewrite only what it newly catches.
pub fn redact(v: Value) -> Value {
    redact_from(v, "")
}

/// [`redact`] that also knows the recorded host, so its name is masked wherever it turns up
/// inside prose (`PC_pc.lab.example is unreachable`), which `leaks()` would otherwise refuse.
///
/// One document at a time: the walk masks by key, and the second pass puts every value the
/// walk hashed out of the rest of the document, where no key names it. What another document
/// of the same recording hashed is [`mask_across`]'s to find.
pub fn redact_from(v: Value, host: &str) -> Value {
    // A licence identifier is never left to a later pass. Numbered here it is numbered within
    // this one document; [`mask_corpus`] numbers a whole recording first, and then there is
    // none left to find.
    let v = Licences::after([&v]).number(v, "");
    let mut subs = Subs::new();
    let v = redact_value(v, "", host, &mut subs);
    substitute_all(v, subs)
}

/// `key` is the nearest key above `v`: a list inherits its parent's, as in [`walk`].
fn redact_value(v: Value, key: &str, host: &str, subs: &mut Subs) -> Value {
    match v {
        Value::Object(map) => {
            // A name/value pair is a key and its value spelled as two values: the pair that
            // names the device carries its serial, whatever the serial looks like.
            let device = map
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(names_the_device);
            Value::Object(
                map.into_iter()
                    .filter(|(k, _)| k != "$reserved")
                    .map(|(k, v)| {
                        if device && k == "value" && v.is_string() {
                            let v = hash_under(&k, v, host, subs);
                            (k, v)
                        } else {
                            redact_pair(k, v, host, subs)
                        }
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_value(item, key, host, subs))
                .collect(),
        ),
        Value::String(s) => Value::String(mask_text(key, &s, host, subs)),
        other => other,
    }
}

/// The name the lifecycle inventory gives a device's own identifier, as a key of the JSON
/// document inside `deviceId` and as the `name` half of a pair in `entityDetails`.
const DEVICE_ID_NAME: &str = "unique_device_id";
/// The key every device identifier is hashed under, wherever it was found, so that one
/// serial reads the same in the payload and outside it.
const DEVICE_ID_KEY: &str = "deviceId";

/// [`DEVICE_ID_NAME`], plain or as a recording already holds it: the `*name` rule hashes the
/// `name` half of every pair, and the substitution pass carries that hash onto the key of the
/// payload beside it, so a scrub meets the word only by its hash.
fn names_the_device(s: &str) -> bool {
    s == DEVICE_ID_NAME
        || matches!(hashed_forms(s)[..], [(0, end, _, hex)]
            if end == s.len() && hex == format!("{:08x}", hash64(DEVICE_ID_NAME) as u32))
}

/// What the lifecycle inventory's `Entity.deviceId` carries, and the device's name inside
/// it: a drive serial for a boot drive, a MAC for a NIC, a cluster's name for a cluster, a
/// JSON object for a data drive. It is identity in every case and has no one shape, so
/// whatever is not an object with keys to judge it by is hashed whole.
fn redact_device(v: Value, host: &str, subs: &mut Subs) -> Value {
    match v {
        Value::String(s) if is_keyed_payload(&s) => {
            Value::String(redact_payload(&s, host, subs).unwrap_or(s))
        }
        Value::String(s) => hash_or_mask(DEVICE_ID_KEY, s, host, subs),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_device(item, host, subs))
                .collect(),
        ),
        other => redact_value(other, DEVICE_ID_KEY, host, subs),
    }
}

/// A string no key rule claimed: a payload is opened, addresses are masked, and under a key
/// that promises nothing a serial is hashed by its shape where it stands.
fn mask_text(key: &str, s: &str, host: &str, subs: &mut Subs) -> String {
    let s = match redact_payload(s, host, subs) {
        Some(masked) => masked,
        None => mask_string(s, host),
    };
    if is_generic_key(&key.to_ascii_lowercase()) {
        hash_serials(key, &s, subs)
    } else {
        s
    }
}

/// A JSON object carried as a string: a payload whose values each stand under a key.
fn is_keyed_payload(s: &str) -> bool {
    s.trim_start().starts_with('{') && serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object())
}

/// A JSON document carried as a string: `Entity.deviceId` is
/// `{"total_disk_count": 6, "unique_device_id": "EXAMPLEDRIVE001"}`, quoted. Its keys are
/// judged like any others, so a secret or a name inside one does not ride out on the string
/// around it. `None` when there is no document, or nothing in it to take out.
///
/// The text is kept as the Prism Central wrote it wherever putting the masked values in place
/// says the same thing as masking the parsed document, because a payload nothing was taken
/// out of must come back byte for byte; it is written out afresh only when that fails, which
/// is when a key was dropped or a value could not be found as written.
fn redact_payload(s: &str, host: &str, subs: &mut Subs) -> Option<String> {
    if !s.trim_start().starts_with(['{', '[']) {
        return None;
    }
    let parsed: Value = serde_json::from_str(s).ok()?;
    let mut inner = Subs::new();
    let masked = redact_value(parsed.clone(), "", host, &mut inner);
    if masked == parsed {
        return None;
    }
    let mut pairs = inner.clone();
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
    pairs.dedup();
    let text = mask_string(&replace_plain(s, &pairs), host);
    subs.extend(inner);
    if serde_json::from_str::<Value>(&text).ok().as_ref() == Some(&masked) {
        Some(text)
    } else {
        serde_json::to_string(&masked).ok()
    }
}

/// A licence identifier as the licensing portal issues it, `LIC-` and a run of digits, with
/// whatever suffix an add-on appends. Its shape is its own, so it is taken out under any key,
/// in any letter case and whatever it is welded to.
///
/// It is numbered, never hashed. The portal issues eight digits, which is fewer identifiers
/// than a hash of thirty-two bits has values: every identifier would have a hash of its own,
/// and counting through the identifiers until one matches takes seconds. For this one class
/// the hash is the value.
static LICENCE_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)LIC-[0-9]{6,}[0-9A-Za-z]*").expect("valid regex"));
/// What a licence identifier is replaced by: `LIC-X` and its number within the recording. A
/// real one has a digit where the `X` stands, so the placeholder is never taken for one, by a
/// reader or by [`LICENCE_IN_TEXT`], and a second pass leaves it alone.
static NUMBERED_LICENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"LIC-X([0-9]{7})").expect("valid regex"));

fn is_numbered_licence(s: &str) -> bool {
    NUMBERED_LICENCE
        .find(s)
        .is_some_and(|m| m.start() == 0 && m.end() == s.len())
}

/// A key that holds a licence identifier and nothing wider, so a hashed form under it is the
/// hash of one: `salesforceLicenseId`.
fn is_licence_key(lower: &str) -> bool {
    lower.ends_with("licenseid")
}

/// The licence identifiers of one recording, numbered in the order they are met. The same
/// identifier gets the same number wherever it stands, so rows that share a licence still
/// share it and rows that do not still differ, which is all a fixture needs of it.
struct Licences {
    next: u32,
    /// By the identifier's hash, which is also all that is left of one hashed by an earlier
    /// version of this masker.
    given: BTreeMap<u32, u32>,
}

impl Licences {
    /// Numbering that starts after the highest placeholder `docs` already hold.
    fn after<'a>(docs: impl IntoIterator<Item = &'a Value>) -> Licences {
        let mut highest = 0u32;
        for doc in docs {
            each_string(doc, "", "", &mut |_, _, s| {
                for c in NUMBERED_LICENCE.captures_iter(s) {
                    highest = highest.max(c[1].parse().unwrap_or(0));
                }
            });
        }
        Licences {
            next: highest + 1,
            given: BTreeMap::new(),
        }
    }

    fn placeholder(&mut self, hash: u32) -> String {
        let n = *self.given.entry(hash).or_insert_with(|| {
            self.next += 1;
            self.next - 1
        });
        format!("LIC-X{n:07}")
    }

    /// Every string outside the `$`-prefixed keys, `*version` included: a version is left as
    /// it stands by every other rule, and a licence identifier is not a version.
    fn number(&mut self, v: Value, key: &str) -> Value {
        match v {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(k, v)| {
                        if k.starts_with('$') {
                            (k, v)
                        } else {
                            let v = self.number(v, &k);
                            (k, v)
                        }
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| self.number(item, key))
                    .collect(),
            ),
            Value::String(s) => {
                // The form's own key in front, not any word: `LIC-` and eight digits is
                // itself a word, a dash and eight hex digits.
                if is_licence_key(&key.to_ascii_lowercase()) && is_hashed_as(key, &s) {
                    let hex = &s[s.len() - 8..];
                    let hash = u32::from_str_radix(hex, 16).expect("eight hex digits");
                    return Value::String(self.placeholder(hash));
                }
                if !LICENCE_IN_TEXT.is_match(&s) {
                    return Value::String(s);
                }
                let numbered = LICENCE_IN_TEXT.replace_all(&s, |c: &regex::Captures<'_>| {
                    self.placeholder(hash64(&c[0]) as u32)
                });
                Value::String(numbered.into_owned())
            }
            other => other,
        }
    }
}

/// A candidate only: [`is_serial_like`] and the characters around it decide.
static SERIAL_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9A-Z]{10,}").expect("valid regex"));
/// A compact ISO 8601 instant, `20260810T120000Z`.
static COMPACT_INSTANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{8}T[0-9]{4,}Z?$").expect("valid regex"));
/// A count of bytes with its unit, `1099511627776B`, `2048MIB`.
static BYTE_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+(?:[KMGTPE]I?)?B$").expect("valid regex"));

/// What a hardware serial looks like when no key says it is one: ten or more capitals and
/// digits, with both present, that is neither an instant nor a size. A drive model number
/// has the same shape, which is why the rule is only applied under an [`is_generic_key`] and
/// never under `entityModel`; so has the name of a cipher suite, which under such a key is
/// hashed with the serials because nothing tells the two apart.
fn is_serial_like(token: &str) -> bool {
    token.bytes().any(|b| b.is_ascii_digit())
        && token.bytes().any(|b| b.is_ascii_uppercase())
        && !COMPACT_INSTANT.is_match(token)
        && !BYTE_COUNT.is_match(token)
}

/// A key that promises nothing about what it holds: the `value` half of a name/value pair.
fn is_generic_key(lower: &str) -> bool {
    lower.ends_with("value")
}

/// The serial-shaped runs of `s` that stand on their own. One welded to a letter, a digit,
/// `-` or `_` is a fragment of something longer - a uuid block, a part number, the hex of a
/// value already hashed - and is left alone.
fn serial_tokens(s: &str) -> Vec<regex::Match<'_>> {
    let welded =
        |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    SERIAL_IN_TEXT
        .find_iter(s)
        .filter(|m| {
            !welded(s[..m.start()].chars().next_back())
                && !welded(s[m.end()..].chars().next())
                && is_serial_like(m.as_str())
        })
        .collect()
}

fn hash_serials(key: &str, s: &str, subs: &mut Subs) -> String {
    let found = serial_tokens(s);
    if found.is_empty() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for m in found {
        out.push_str(&s[at..m.start()]);
        out.push_str(&hash_into(key, m.as_str(), subs));
        at = m.end();
    }
    out.push_str(&s[at..]);
    out
}

/// One key and what it carries. `$`-prefixed keys carry schema identity, so their values are
/// left exactly as they are.
fn redact_pair(k: String, v: Value, host: &str, subs: &mut Subs) -> (String, Value) {
    if k.starts_with('$') {
        return (k, v);
    }
    let lower = k.to_ascii_lowercase();
    let v = if k == OPAQUE_KEY {
        Value::String(REDACTED.into())
    } else if is_secret_name(&lower) {
        match v {
            Value::Array(items) => redact_secret_list(items, host, subs),
            _ => Value::String(REDACTED.into()),
        }
    } else if k == "key" && matches!(&v, Value::String(s) if is_key_material(s)) {
        Value::String(REDACTED.into())
    } else if lower.ends_with("version") && v.is_string() {
        // A four-part version like `6.5.3.5` is not an address: leave it be.
        v
    } else if lower == "deviceid" || names_the_device(&k) {
        redact_device(v, host, subs)
    } else if is_hashed_key(&lower) || is_host_key(&lower) {
        hash_under(&k, v, host, subs)
    } else {
        redact_value(v, &k, host, subs)
    };
    (k, v)
}

/// What an identity-bearing key carries: the string itself, every string of a list of them
/// (`searchDomains`, `nameServers`), or the payload of a wrapper object.
fn hash_under(key: &str, v: Value, host: &str, subs: &mut Subs) -> Value {
    match v {
        Value::String(s) => hash_or_mask(key, s, host, subs),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| hash_under(key, item, host, subs))
                .collect(),
        ),
        other => redact_wrapped(other, host, subs),
    }
}

/// An address under an identity-bearing key is masked into the documentation ranges rather
/// than hashed, which keeps `ipAddress` and `macAddress` shaped like the real thing.
fn hash_or_mask(key: &str, s: String, host: &str, subs: &mut Subs) -> Value {
    if s.parse::<IpAddr>().is_ok() || is_mac(&s) {
        Value::String(mask_string(&s, host))
    } else if is_numbered_licence(&s) {
        // Masked already, and by number: a hash of the placeholder would only make every
        // other mention of that licence look like a value still waiting to be taken out.
        Value::String(s)
    } else {
        Value::String(hash_into(key, &s, subs))
    }
}

/// A hashed key often wraps its string: `"fqdn": { "value": "pc.lab" }`, and the alert bag
/// spells the same shape `"paramValue": { "stringValue": … }`. Hash the inner one, except
/// when it is a uuid: extIds travel through the bag too, and the recording keeps every extId
/// so references stay resolvable. Every other key of the wrapper is judged on its own merits,
/// so a `name` inside one is hashed like any other name.
fn redact_wrapped(v: Value, host: &str, subs: &mut Subs) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, _)| k != "$reserved")
                .map(|(k, v)| match v {
                    Value::String(s)
                        if !k.starts_with('$') && is_wrapped_payload(&k) && !is_uuid(&s) =>
                    {
                        let payload = hash_or_mask(&k, s, host, subs);
                        (k, payload)
                    }
                    other => redact_pair(k, other, host, subs),
                })
                .collect(),
        ),
        other => redact_value(other, "", host, subs),
    }
}

/// The scalar payload of a wrapper object: `value`, `stringValue`, `ipValue`.
fn is_wrapped_payload(k: &str) -> bool {
    k.to_ascii_lowercase().ends_with("value")
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// FNV-1a 64. Fixed by definition, unlike `DefaultHasher`, so fixture names never churn
/// when the toolchain changes its hashing.
///
/// `nutsh_core::cache::fnv1a64` is the same function and stays a separate copy on purpose:
/// this one feeds names inside committed fixtures, so changing it rewrites the corpus, while
/// changing that one costs a cold start. Do not merge them.
fn hash64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// `<key>-<8 hex>`. Idempotent: a value already in that form for this key was hashed by an
/// earlier run and is returned unchanged, which is what makes [`scrub`] a small diff instead
/// of a rehash of the whole corpus.
fn hashed(key: &str, s: &str) -> String {
    if s == REDACTED || is_hashed_as(key, s) {
        return s.to_string();
    }
    format!("{key}-{:08x}", hash64(s) as u32)
}

fn is_hashed_as(key: &str, s: &str) -> bool {
    s.strip_prefix(key)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|hex| {
            hex.len() == 8 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// What the walk hashed, in the order it hashed it: the plain value and what replaced it.
type Subs = Vec<(String, String)>;

fn hash_into(key: &str, s: &str, subs: &mut Subs) -> String {
    let out = hashed(key, s);
    if out != s {
        subs.push((s.to_string(), out.clone()));
    }
    out
}

/// A value shorter than this is not substituted: `/home`, `7.6` and `fewer` sit inside
/// timestamps, paths and unrelated prose, where replacing them would corrupt the shape of
/// the fixture without hiding anything that a longer, identity-bearing value does not
/// already hide.
const SUBSTITUTABLE_MIN: usize = 6;

/// Second pass over one document: every value the walk hashed is put out of the strings the
/// walk left alone, because those carry it under a key that names nothing.
///
/// It is the only rule that reaches free text. A drive serial is repeated inside its
/// `mountPath`; an alert renders its `title` from its own parameters, so the gateway name
/// hashed in the bag is still spelled out in the title. Both are the same value in the same
/// document, which is what makes the repair honest rather than a guess at what a name looks
/// like.
fn substitute_all(v: Value, subs: Subs) -> Value {
    let mut pairs: Vec<(String, String)> = subs
        .into_iter()
        .filter(|(from, _)| from.chars().count() >= SUBSTITUTABLE_MIN)
        .collect();
    // Longest first, so a value that contains another is replaced whole, and by name after
    // that, so the result never depends on the order the walk happened to hash in.
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
    pairs.dedup();
    if pairs.is_empty() {
        return v;
    }
    substitute(v, &pairs)
}

fn substitute(v: Value, pairs: &[(String, String)]) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    // `$`-prefixed keys carry schema identity, as in `redact_value`.
                    if k.starts_with('$') {
                        (k, v)
                    } else {
                        let v = substitute(v, pairs);
                        (k, v)
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| substitute(item, pairs))
                .collect(),
        ),
        Value::String(s) => Value::String(replace_plain(&s, pairs)),
        other => other,
    }
}

/// `s` with every `from` of `pairs` replaced by its `to`, in one pass from the left, the
/// longest match first. What a pair already wrote is stepped over whole: a hashed form
/// begins with its key, and a value that is spelled like its own key - a host called
/// `hostname` - would otherwise be found again inside the form that replaced it.
fn replace_plain(s: &str, pairs: &[(String, String)]) -> String {
    if !pairs.iter().any(|(from, _)| s.contains(from.as_str())) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    while at < s.len() {
        let rest = &s[at..];
        let written = pairs
            .iter()
            .map(|(_, to)| to.as_str())
            .filter(|to| rest.starts_with(to))
            .max_by_key(|to| to.len());
        let plain = pairs
            .iter()
            .filter(|(from, _)| rest.starts_with(from.as_str()))
            .max_by_key(|(from, _)| from.len());
        match (written, plain) {
            (Some(to), plain) if plain.is_none_or(|(from, _)| from.len() <= to.len()) => {
                out.push_str(to);
                at += to.len();
            }
            (_, Some((from, to))) => {
                out.push_str(to);
                at += from.len();
            }
            _ => {
                let c = rest.chars().next().expect("not at the end");
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

/// Lowercase keys whose hashed values are the product's own vocabulary and convict nothing
/// when they turn up plain in another document.
///
/// The `*name` rule hashes whatever sits under a name, and some names are not anybody's:
/// `paramName` is an alert template's placeholder and the template spells it in braces,
/// `clientName` is a service of the product and every role lists it, `guestOsFullName` is an
/// operating system. `description` is prose, repeated whole only where the vendor wrote it.
const VOCABULARY_KEYS: &[&str] = &["paramname", "clientname", "guestosfullname", "description"];

/// Words of the product that sit under a key which is otherwise somebody's - a built-in
/// category called `System`, an operation called `create` in the alert bag, the two counters
/// of the lifecycle inventory's name/value list. Each was read by eye before it was added: a
/// word belongs here only if every Prism Central says it.
const VOCABULARY: &[&str] = &[
    "System",
    "create",
    "total_sas_sata_disk_count",
    "unique_device_id",
];

/// `<key>-<8 hex>` wherever it stands in a string: what [`hashed`] writes.
static HASHED_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Za-z][A-Za-z0-9]*)-([0-9a-f]{8})").expect("valid regex"));

/// What a name is taken apart into, coarsest first: the runs a sentence sets off with spaces
/// and punctuation, the segments of one of those between its dots and underscores, and the
/// words of a segment.
static TOKEN_SPLITS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [r"[\p{L}\p{N}_.-]+", r"[\p{L}\p{N}-]+", r"[\p{L}\p{N}]+"]
        .map(|r| Regex::new(r).expect("valid regex"))
});

/// How many tokens are tried together as one name, with whatever stands between them:
/// `Backup Server 01` is three, `Owner/Production` two. Each candidate is one more chance of
/// matching a recorded hash by coincidence, which is what keeps this small.
const NAME_RUN: usize = 4;

/// How many segments of one token are tried together: `pc.lab.example` inside
/// `PC_pc.lab.example` is three.
const SEGMENT_RUN: usize = 6;

/// The characters a token is as likely to be followed by as to end in: the full stop after a
/// host name that closes a sentence, the dash before an option. A token is tried as it
/// stands and again without them.
const TOKEN_EDGES: [char; 3] = ['_', '.', '-'];

/// The hashed forms in `s` that stand on their own, as (start, end, key, hex).
fn hashed_forms(s: &str) -> Vec<(usize, usize, &str, &str)> {
    HASHED_IN_TEXT
        .captures_iter(s)
        .filter_map(|c| {
            let (all, key, hex) = (c.get(0)?, c.get(1)?, c.get(2)?);
            let before = s[..all.start()].chars().next_back();
            let after = s[all.end()..].chars().next();
            let free = !before.is_some_and(|c| c.is_ascii_alphanumeric())
                && !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-');
            free.then_some((all.start(), all.end(), key.as_str(), hex.as_str()))
        })
        .collect()
}

/// Every value a set of documents holds in hashed form, by its hash: the evidence that the
/// same value, met plain somewhere else in the set, is one the recorder meant to take out.
///
/// It works from the hashed forms alone, so it serves a recording, whose plain values are
/// still in hand, and a scrub of files recorded long ago, whose plain values are gone, in
/// exactly the same way.
pub struct Known {
    /// Hash to the form free text gets.
    forms: BTreeMap<u32, String>,
    /// The keys a form is known to begin with. Somebody's `backup-20260810` is a word, a dash
    /// and eight hex digits too; what makes `clusterName-0a1b2c3d` a form is that
    /// `clusterName` is a key some document holds a hashed value under.
    labels: Vec<String>,
}

/// What a run of text is, to [`Known`].
enum Seen<'k> {
    /// A value some document holds hashed, and the form it holds it in.
    Hashed(&'k str),
    /// The product's own, or masked already: a word of [`VOCABULARY`], a uuid, a
    /// documentation address. Left whole, and not looked into.
    Own,
    Unknown,
}

impl Known {
    pub fn of<'a>(docs: impl IntoIterator<Item = &'a Value> + Clone) -> Known {
        // The form `mask_string` writes for the recorded host has no key of its own.
        let mut labels = vec!["host".to_string()];
        for doc in docs.clone() {
            each_string(doc, "", "", &mut |_, key, s| {
                if !key.is_empty() && is_hashed_as(key, s) && !labels.iter().any(|l| l == key) {
                    labels.push(key.to_string());
                }
            });
        }
        let mut seen: BTreeMap<u32, BTreeMap<String, usize>> = BTreeMap::new();
        for doc in docs {
            each_string(doc, "", "", &mut |_, _, s| {
                for (_, _, key, hex) in hashed_forms(s) {
                    if !labels.iter().any(|l| l == key)
                        || VOCABULARY_KEYS.contains(&key.to_ascii_lowercase().as_str())
                    {
                        continue;
                    }
                    let hash = u32::from_str_radix(hex, 16).expect("eight hex digits");
                    *seen
                        .entry(hash)
                        .or_default()
                        .entry(format!("{key}-{hex}"))
                        .or_default() += 1;
                }
            });
        }
        // One value is hashed under several keys - `clusterName`, `name`, `locationName` -
        // and free text gets the commonest spelling, the first by name among equals, so the
        // choice never depends on the order the documents came in.
        let forms = seen
            .into_iter()
            .filter_map(|(hash, by_form)| {
                by_form
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                    .map(|(form, _)| (hash, form))
            })
            .collect();
        Known { forms, labels }
    }

    fn seen(&self, token: &str) -> Seen<'_> {
        // As written, then in one case throughout: a host name is spelled in capitals by one
        // service and in small letters by the next. Only for a token that is more than one
        // bare word, though: `Driver` in another case is still the product's word, and a
        // name that mixes cases cannot be reached at all, because only its hash is left.
        let folds = !token.chars().all(char::is_alphabetic);
        let spellings = [
            Some(token.to_string()),
            folds.then(|| token.to_lowercase()),
            folds.then(|| token.to_uppercase()),
        ];
        let mut found = None;
        for spelling in spellings.into_iter().flatten() {
            if is_uuid(&spelling)
                || is_doc_address(&spelling)
                || VOCABULARY.contains(&spelling.as_str())
            {
                return Seen::Own;
            }
            if spelling.chars().count() >= SUBSTITUTABLE_MIN {
                found = found.or_else(|| self.forms.get(&(hash64(&spelling) as u32)));
            }
        }
        found.map_or(Seen::Unknown, |form| Seen::Hashed(form))
    }

    /// `s[start..end]` as it stands, or without the [`TOKEN_EDGES`] around it: where the
    /// name is and what it is, with `None` for the product's own.
    fn seen_at<'k>(
        &'k self,
        s: &str,
        start: usize,
        end: usize,
    ) -> Option<Option<(usize, usize, &'k str)>> {
        let token = &s[start..end];
        let inner = token.trim_matches(TOKEN_EDGES);
        let at = start + (token.len() - token.trim_start_matches(TOKEN_EDGES).len());
        for (a, b) in [(start, end), (at, at + inner.len())] {
            match self.seen(&s[a..b]) {
                Seen::Hashed(form) => return Some(Some((a, b, form))),
                Seen::Own => return Some(None),
                Seen::Unknown => {}
            }
        }
        None
    }

    /// The hashed forms in `s`: those of [`hashed_forms`] that begin with a known key.
    fn forms_in<'s>(&self, s: &'s str) -> Vec<(usize, usize, &'s str, &'s str)> {
        let mut forms = hashed_forms(s);
        forms.retain(|(_, _, key, _)| self.labels.iter().any(|l| l == key));
        forms
    }

    /// Where `s` spells a known value plain, as (start, end, hashed form), in order.
    fn spans<'k>(&'k self, s: &str) -> Vec<(usize, usize, &'k str)> {
        let forms = self.forms_in(s);
        if let [(0, end, ..)] = forms[..]
            && end == s.len()
        {
            return Vec::new();
        }
        match self.seen(s) {
            Seen::Hashed(form) => return vec![(0, s.len(), form)],
            Seen::Own => return Vec::new(),
            Seen::Unknown => {}
        }
        let mut out = Vec::new();
        let mut at = 0;
        // Between the forms already there, never inside one: its key is a word too.
        for (start, end, ..) in forms.into_iter().chain([(s.len(), s.len(), "", "")]) {
            self.spans_within(s, at, start, 0, &mut out);
            at = end;
        }
        out
    }

    /// The tokens of `s[from..to]` at one level of [`TOKEN_SPLITS`], from the left, the
    /// longest run of them first: a name is taken whole before it is taken apart, so
    /// `pc.lab.example` is tried before `pc`, and `lab-cluster` before `cluster`. What only
    /// a hyphen joins is one word, so `lab-cluster-class` is another word and not the
    /// cluster's name with a suffix.
    fn spans_within<'k>(
        &'k self,
        s: &str,
        from: usize,
        to: usize,
        level: usize,
        out: &mut Vec<(usize, usize, &'k str)>,
    ) {
        let Some(split) = TOKEN_SPLITS.get(level) else {
            return;
        };
        let tokens: Vec<(usize, usize)> = split
            .find_iter(&s[from..to])
            .map(|m| (from + m.start(), from + m.end()))
            .collect();
        let longest = [NAME_RUN, SEGMENT_RUN, 1][level];
        let mut first = 0;
        while first < tokens.len() {
            let run = (1..=longest.min(tokens.len() - first)).rev().find_map(|n| {
                let (start, end) = (tokens[first].0, tokens[first + n - 1].1);
                self.seen_at(s, start, end).map(|hit| (n, hit))
            });
            match run {
                Some((n, hit)) => {
                    out.extend(hit);
                    first += n;
                }
                None => {
                    self.spans_within(s, tokens[first].0, tokens[first].1, level + 1, out);
                    first += 1;
                }
            }
        }
    }
}

/// Every string of a document outside the `$`-prefixed keys, with its dotted path and the
/// nearest key above it.
fn each_string(v: &Value, path: &str, key: &str, f: &mut impl FnMut(&str, &str, &str)) {
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                if k.starts_with('$') {
                    continue;
                }
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                each_string(v, &child, k, f);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                each_string(v, &format!("{path}[{i}]"), key, f);
            }
        }
        Value::String(s) => f(path, key, s),
        _ => {}
    }
}

/// Third pass, over every document of one recording at once: a value one document holds
/// hashed is put out of the documents that hold it plain.
///
/// [`substitute_all`] stops at the edge of an entity, and the two halves of a value are
/// often in different kinds: a drive's serial is `serialNumber` on the disk and the
/// `deviceId` of its firmware entry, a cluster's name is `clusterName` on every disk and a
/// word in the text of an event. Idempotent, like the passes before it.
pub fn mask_across(docs: Vec<Value>) -> Vec<Value> {
    let known = Known::of(&docs);
    docs.into_iter()
        .map(|doc| substitute_known(doc, &known))
        .collect()
}

fn substitute_known(v: Value, known: &Known) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    if k.starts_with('$') {
                        (k, v)
                    } else {
                        let v = substitute_known(v, known);
                        (k, v)
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| substitute_known(item, known))
                .collect(),
        ),
        Value::String(s) => {
            let spans = known.spans(&s);
            if spans.is_empty() {
                return Value::String(s);
            }
            let mut out = String::with_capacity(s.len());
            let mut at = 0;
            for (start, end, form) in spans {
                out.push_str(&s[at..start]);
                out.push_str(form);
                at = end;
            }
            out.push_str(&s[at..]);
            Value::String(out)
        }
        other => other,
    }
}

/// Where a document spells out a value [`Known`] holds in hashed form, as path and form.
fn plain_known(value: &Value, known: &Known) -> Vec<String> {
    let mut found = Vec::new();
    each_string(value, "", "", &mut |path, _, s| {
        for (_, _, form) in known.spans(s) {
            found.push(format!("{path}: plain here, hashed elsewhere as {form}"));
        }
    });
    found
}

/// The pages of one recording, raw or masked before, and the host they were recorded from:
/// empty for a recording read back from disk, which belongs to no particular Prism Central
/// any more.
pub struct Recording {
    pub docs: Vec<Value>,
    pub host: String,
}

/// A recording masked: its pages, and for each page what the pass across documents put out
/// of it, as path and hashed form.
pub struct Masked {
    pub docs: Vec<Value>,
    pub crossed: Vec<Vec<String>>,
}

/// Every pass, over every recording that stands together in the repository. It is the one
/// thing a recording, a scrub and the guard over the committed fixtures all run, so the three
/// cannot disagree about what a masked fixture is.
///
/// Each recording on its own first: its licence identifiers are numbered, across all of its
/// pages so that one licence keeps one number, and each entity of each page goes through
/// [`redact_from`]. Then all of them together: what any page of any recording holds hashed is
/// put out of every page that holds it plain. Two Prism Centrals of one site share clusters,
/// drives and licences, so the evidence for one recording is as often in the other.
///
/// A fixed point: masking the result again returns it unchanged.
pub fn mask_corpus(recordings: Vec<Recording>) -> Vec<Masked> {
    let masked: Vec<Vec<Value>> = recordings
        .into_iter()
        .map(|recording| {
            let mut licences = Licences::after(&recording.docs);
            recording
                .docs
                .into_iter()
                .map(|page| match licences.number(page, "") {
                    Value::Array(items) => Value::Array(
                        items
                            .into_iter()
                            .map(|entity| redact_from(entity, &recording.host))
                            .collect(),
                    ),
                    other => redact_from(other, &recording.host),
                })
                .collect()
        })
        .collect();
    let known = Known::of(masked.iter().flatten());
    masked
        .into_iter()
        .map(|docs| {
            let crossed = docs.iter().map(|doc| plain_known(doc, &known)).collect();
            let docs = docs
                .into_iter()
                .map(|doc| substitute_known(doc, &known))
                .collect();
            Masked { docs, crossed }
        })
        .collect()
}

/// What a masked document still spells out: a value [`Known`] holds in hashed form, a
/// licence identifier plain or hashed, a serial under a generic key. Empty for anything
/// [`mask_corpus`] produced, which is what the guard over the committed recordings asserts.
///
/// A finding names the path and, where a hash gives nothing away, the hash; never the value.
/// The report of a leak is read in more places than the file that leaked. A licence
/// identifier is reported by its path alone, because its hash is as good as the identifier.
pub fn unmasked(value: &Value, known: &Known) -> Vec<String> {
    let mut found = plain_known(value, known);
    each_string(value, "", "", &mut |path, key, s| {
        let lower = key.to_ascii_lowercase();
        for _ in LICENCE_IN_TEXT.find_iter(s) {
            found.push(format!("{path}: licence identifier"));
        }
        if is_licence_key(&lower) && is_hashed_as(key, s) {
            found.push(format!(
                "{path}: licence identifier, hashed; there are fewer identifiers than hashes, \
                 so the hash names it"
            ));
        }
        if is_generic_key(&lower) {
            for m in serial_tokens(s) {
                found.push(format!(
                    "{path}: serial-like value, hash {:08x}",
                    hash64(m.as_str()) as u32
                ));
            }
        }
    });
    found
}

/// No `\b` anchors: the PC names itself `PC_10.0.0.8`, and `_` is a word character, so a
/// word boundary would let that address through both the masker and the scan.
static IPV4_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:\d{1,3}\.){3}\d{1,3}").expect("valid regex"));
static MAC_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}\b").expect("valid regex"));
static EMAIL_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\w.+-]+@[\w-]+(\.[\w-]+)+").expect("valid regex"));
/// Loose enough to over-match; every hit is confirmed by parsing it as an address.
static IPV6_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-fA-F]{0,4}(?::[0-9a-fA-F]{0,4}){2,7}").expect("valid regex")
});

fn is_mac(s: &str) -> bool {
    s.len() == 17
        && s.split(':').count() == 6
        && s.split(':')
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The ranges the masker maps into, and so the only ones a committed fixture may hold:
/// RFC 5737 documentation IPv4, RFC 3849 documentation IPv6, the IANA documentation MAC and
/// the reserved `.invalid` domain. One definition serves the masker, which leaves an address
/// already inside them alone, and [`scan`], which refuses anything outside them.
const IPV4_DOC: &[[u8; 3]] = &[[192, 0, 2], [198, 51, 100], [203, 0, 113]];
const IPV6_DOC_PREFIX: &str = "2001:db8:";
const MAC_DOC_PREFIX: &str = "00:00:5e:00:53:";
const MASKED_IPV4: &str = "203.0.113.1";
const MASKED_MAC: &str = "00:00:5e:00:53:01";
const MASKED_EMAIL: &str = "user@example.invalid";

fn is_doc_ipv4(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    IPV4_DOC.contains(&[o[0], o[1], o[2]])
}

/// Already masked once, by this masker or by an earlier recording.
fn is_doc_address(s: &str) -> bool {
    match s.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_doc_ipv4(&v4),
        Ok(IpAddr::V6(_)) => s.to_ascii_lowercase().starts_with(IPV6_DOC_PREFIX),
        Err(_) => is_mac(s) && s.to_ascii_lowercase().starts_with(MAC_DOC_PREFIX),
    }
}

fn mask_string(s: &str, host: &str) -> String {
    if is_doc_address(s) {
        return s.to_string();
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        let h = hash64(s);
        return match ip {
            IpAddr::V4(_) if h.is_multiple_of(2) => format!("203.0.113.{}", h % 254 + 1),
            IpAddr::V4(_) => format!("198.51.100.{}", h % 254 + 1),
            IpAddr::V6(_) => format!("2001:db8::{:x}", h % 65535 + 1),
        };
    }
    if is_mac(s) {
        return MASKED_MAC.into();
    }
    // Addresses also hide inside longer prose: alert messages, task error text. A masked one
    // is left as it stands, so a second pass over a recorded fixture is not a reshuffle.
    let s = IPV4_IN_TEXT.replace_all(s, |c: &regex::Captures<'_>| {
        match c[0].parse::<Ipv4Addr>() {
            Ok(ip) if is_doc_ipv4(&ip) => c[0].to_string(),
            _ => MASKED_IPV4.to_string(),
        }
    });
    let s = MAC_IN_TEXT.replace_all(&s, |c: &regex::Captures<'_>| {
        if c[0].to_ascii_lowercase().starts_with(MAC_DOC_PREFIX) {
            c[0].to_string()
        } else {
            MASKED_MAC.to_string()
        }
    });
    let s = EMAIL_IN_TEXT.replace_all(&s, MASKED_EMAIL);
    if host.is_empty() {
        s.into_owned()
    } else {
        s.replace(host, &hashed("host", host))
    }
}

/// Fail-closed scan of a fixture. Every finding is something that must not reach a
/// committed file: a real address, a real e-mail, or the recorded host's name. Structural
/// rather than textual so a `*version` field like `6.5.3.5` is not mistaken for an address.
pub fn leaks(value: &Value, host: &str) -> Vec<String> {
    let mut found = Vec::new();
    walk(value, "", "", host, &mut found);
    found
}

fn walk(value: &Value, path: &str, key: &str, host: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                walk(v, &child, k, host, found);
            }
        }
        // An array inherits its parent's key: `versionList` holds versions, not addresses.
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                walk(v, &format!("{path}[{i}]"), key, host, found);
            }
        }
        Value::String(s) => {
            // `*version` holds four-part build numbers; `$`-prefixed keys hold schema identity.
            if key.starts_with('$') || key.to_ascii_lowercase().ends_with("version") {
                return;
            }
            scan(s, path, host, found);
        }
        _ => {}
    }
}

/// A match welded to the hex around it is part of a longer identifier, not an address.
///
/// `Disk.serviceVMId` is `<cluster uuid>::<node id>` -
/// `000623f4-7174-ae2a-0000-00000001c1da::9` - whose tail `c1da::9` parses as an IPv6
/// address, and [`scan`] refused every disk fixture the recording recorded. An address is written
/// on its own or set off by punctuation; it is never continued by a hex digit or a UUID's
/// dash, so an adjacent one says the match is a fragment.
fn is_hex_fragment(s: &str, start: usize, end: usize) -> bool {
    let before = s[..start].chars().next_back();
    let after = s[end..].chars().next();
    [before, after]
        .into_iter()
        .flatten()
        .any(|c| c.is_ascii_hexdigit() || c == '-')
}

fn scan(s: &str, path: &str, host: &str, found: &mut Vec<String>) {
    for m in IPV4_IN_TEXT.find_iter(s) {
        if let Ok(ip) = m.as_str().parse::<Ipv4Addr>()
            && !is_doc_ipv4(&ip)
        {
            found.push(format!("{path}: ipv4 {ip}"));
        }
    }
    for m in IPV6_IN_TEXT.find_iter(s) {
        if m.as_str().parse::<Ipv6Addr>().is_ok()
            && !m.as_str().starts_with(IPV6_DOC_PREFIX)
            && !is_hex_fragment(s, m.start(), m.end())
        {
            found.push(format!("{path}: ipv6 {}", m.as_str()));
        }
    }
    for m in MAC_IN_TEXT.find_iter(s) {
        if !m.as_str().to_ascii_lowercase().starts_with(MAC_DOC_PREFIX) {
            found.push(format!("{path}: mac {}", m.as_str()));
        }
    }
    for m in EMAIL_IN_TEXT.find_iter(s) {
        if !m.as_str().ends_with("@example.invalid") {
            found.push(format!("{path}: email {}", m.as_str()));
        }
    }
    if !host.is_empty() && s.contains(host) {
        found.push(format!("{path}: host {host}"));
    }
}
