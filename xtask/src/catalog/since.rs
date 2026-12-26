//! `since`: the oldest GA version of a namespace whose spec has a kind's list path, and the
//! tightest rate tier any GA version declares for an operation. Only the `paths` of older specs
//! are read, and of their operations only `x-rate-limit`; their schemas play no part.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, anyhow};
use nutsh_catalog::{RateLimit, with_version};

use super::parse::{normalize, rate_of};
use super::spec::{self, SpecFile};

/// The version stand-in every key carries, so paths from different versions compare equal.
const ANY_VERSION: &str = "{v}";

/// A path reduced to what identifies the endpoint across versions: the version segment
/// replaced by `version`, and every parameter name dropped, so that a spec which renames
/// `/three/v4.0/config/bolts/{boltId}` to `/three/v4.2/config/bolts/{extId}` still describes
/// the same endpoint and does not push the kind's `since` forward.
fn key(path: &str, version: &str) -> String {
    normalize(&with_version(path, version))
}

/// The path keys of every version older than the chosen one, oldest first, normalised by
/// `key` so that `/vmm/v4.1/ahv/config/vms` and `/vmm/v4.3/ahv/config/vms` compare equal.
pub struct PathIndex {
    oldest_first: Vec<(String, HashSet<String>)>,
    /// The tightest tier any older version declares for an operation, keyed by lower-case
    /// method and `key`. An operation an older version has but declares no tier for is there
    /// at the default budget, which is what a catalog generated from that version paces it at.
    rates: HashMap<(String, String), RateLimit>,
    fallback: String,
}

/// The methods an operation can have; every other key of a path item is not one.
const METHODS: &[&str] = &["get", "post", "put", "patch", "delete"];

impl PathIndex {
    /// Loads `spec.versions[1..]` from `spec.path`'s directory. The chosen version itself is
    /// not loaded: a kind that came out of it is known to be there.
    pub fn load(spec: &SpecFile) -> Result<PathIndex> {
        let dir = spec
            .path
            .parent()
            .ok_or_else(|| anyhow!("{} has no parent directory", spec.path.display()))?;
        let mut oldest_first = Vec::new();
        let mut rates: HashMap<(String, String), RateLimit> = HashMap::new();
        for version in spec.versions.iter().skip(1).rev() {
            let path = dir.join(format!("{version}.yaml"));
            let doc = spec::load(&path)?;
            let paths = doc
                .get("paths")
                .and_then(|p| p.as_object())
                .with_context(|| format!("{} has no paths", path.display()))?;
            for (raw, item) in paths {
                for method in METHODS {
                    let Some(op) = item.get(*method) else {
                        continue;
                    };
                    let rate = rate_of(item, op, raw)
                        .with_context(|| format!("reading {}", path.display()))?;
                    rates
                        .entry(((*method).to_string(), key(raw, ANY_VERSION)))
                        .and_modify(|held| {
                            if rate.tighter_than(*held) {
                                *held = rate;
                            }
                        })
                        .or_insert(rate);
                }
            }
            let keys: HashSet<String> = paths.keys().map(|k| key(k, ANY_VERSION)).collect();
            oldest_first.push((version.clone(), keys));
        }
        Ok(PathIndex {
            oldest_first,
            rates,
            fallback: spec.version.clone(),
        })
    }

    /// `newest`, or the tighter tier an older GA version declares for the same operation.
    ///
    /// A request is sent at whichever version the Prism Central pinned, and the per-operation
    /// budget is seeded from the catalog before any answer has advertised one. Seeding it from
    /// the newest spec alone paces a stepped-down Prism Central faster than its own spec
    /// allows, so the catalog carries the tier that is within every version a client can pin.
    /// The cost is the other way round and is the safe one: where a newer version widened a
    /// tier, a Prism Central on that version is paced at the older, tighter one.
    pub fn tightest(&self, method: &str, path: &str, newest: RateLimit) -> RateLimit {
        let wanted = (method.to_ascii_lowercase(), key(path, ANY_VERSION));
        match self.rates.get(&wanted) {
            Some(older) if older.tighter_than(newest) => *older,
            _ => newest,
        }
    }

    /// The oldest version whose spec has `list_path`, else the chosen version.
    pub fn since(&self, list_path: &str) -> &str {
        let wanted = key(list_path, ANY_VERSION);
        self.oldest_first
            .iter()
            .find(|(_, keys)| keys.contains(&wanted))
            .map(|(v, _)| v.as_str())
            .unwrap_or(&self.fallback)
    }
}
