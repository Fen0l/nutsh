# Changelog

nutsh is a terminal client for Nutanix Prism Central over the v4 API: every resource kind
behind one prompt, names instead of UUIDs, and a guardrail in front of anything that changes
state. This file says what each release added, fixed or changed, newest first.

Sections: ✨ new · 🐛 fixed · 🔒 security · ⚡ performance · 🎨 look · 📚 docs · 📦 release ·
⚠️ known limitations.

## Unreleased

### ✨ API keys

- A context can authenticate as a service account with an API key instead of a password:
  `ctx add NAME --host H --username SERVICE-ACCOUNT --auth api-key`, then `ctx login NAME`
  asks for the key, checks it and stores it where a password is stored. `NUTSH_API_KEY` is
  the non-interactive way in. The key travels in `X-ntnx-api-key`, and a key the Prism
  Central refuses is presented once, like a password.
- `nutsh ctx key create NAME --from CONTEXT --service-account USERNAME` creates a key on an
  existing service account with the account behind CONTEXT, stores it, and adds the read-only
  context NAME that uses it. The key's value is never printed. `nutsh ctx key revoke NAME
  --from CONTEXT` revokes it and removes the context and the stored key. Both change the
  Prism Central, so CONTEXT must be one that may write and that no guardrail denies, and
  `--readonly` refuses them. Revoke takes the one key the context was created with. One
  context holds the key of one service account on one Prism Central; the key is created
  without an expiry of its own.
- Keys are managed from the TUI as well: `⏎` on a user's row opens its Keys, with status,
  type, expiry and last use. `a` then `Create API key` asks for a name and opens the answer,
  the one place the key's value is ever shown; revoking or deleting a key asks for its name.
- An action that creates something runs on an empty table, and no longer needs a row under
  the cursor that it had nothing to do with.

### ✨ New

- The catalog follows `clustermgmt` v4.4 and `security` v4.2. Security Profiles, new in
  `security` v4.2, is a kind: `:security-profiles`. A Prism Central that serves only the older
  versions is stepped down to as before, and says the new kind needs `security` v4.2.

### 🔒 Security

- `--check -c a,b` no longer presents `NUTSH_PASSWORD` to every context it names. The
  variable is the first context's password; the others are read from the secret store.
- A stored API key is kept apart from a stored password for the same account name, so
  neither can be sent in the other's place.
- With several Prism Centrals joined, a row that has left the session's own table is no
  longer acted on in another Prism Central that holds the same id.
- On a Prism Central that hands out no session cookie, where every request carries the
  credential, at most two requests carry it at once, so a credential that stops being accepted
  mid-session is refused at most twice before everything stops.
- With several Prism Centrals joined, an action is judged by the rows it will run on and not
  by the row under the cursor: marked rows of a read-only or guardrail-denied context refuse
  the whole action, a `[[guardrails]]` rule scoped to a joined context sets the confirm on
  that context's rows, and an action in a table opened from a joined context's row is
  confirmed, sent and journalled against that Prism Central. An action on a row of a context
  that is no longer joined is refused rather than sent to the session.
- A `[[guardrails]]` rule can raise the confirm an action asks for but no longer lower it:
  `confirm = "yes"` or `"none"` on `delete` still asks for the name.
- The recorded fixtures no longer spell out a cluster name, two switch names, drive serials
  and licence identifiers that the recorder had left in event text, in JSON carried as a
  string and under keys it did not know. Earlier releases and the git history still contain
  them. They also contain one of the licence identifiers in a comment of
  `crates/catalog/curated.toml`.
- Dependencies updated for five advisories: `rustls-webpki` and `webpki-root-certs`
  (distrusted intermediates), `url`, `cookie` and `ctutils`.

### 🐛 Fixed

- An action with a form started from a page pane, a user's `change-state` from the Admin
  Center for instance, or on a row of a joined context, no longer stops at "the row this
  action was started on is gone". The action now keeps the table it was started on, and the
  form, the confirm and the run all read the row from there.
- A refusal on a page pane is in `:journal` like one on a table, and a refused row of a joined
  context is journalled under that context rather than the primary's.
- `ctx add --force` keeps the replaced context's skin, as it keeps its read-only setting.
- An update form opened with one row marked starts from that row's values instead of the
  cursor's, and `esc` on a form opened from the detail pane returns to the pane.

### 📦 Release

- `cargo xtask record` and `cargo xtask scrub` mask a recording as a whole: a value that one
  document holds hashed is taken out of every other document, across recordings. Licence
  identifiers are replaced by numbered placeholders. `scrub` accepts recordings only, and two
  tests fail if a recording spells out a value the recorder would have masked.

## 0.3.0 - 2026-10-16

### 🐛 Fixed

- `nutsh demo` no longer needs a certificate store: on a machine without one, a minimal
  container for instance, it exited before drawing a frame. Plain-HTTP contexts skip it.
- A list is narrowed with `$select` only when every property the table reads is one the
  endpoint allows in `$select`, not merely one its schema declares. Clusters are listed whole:
  a Prism Central that answered the narrowed list without `nodes` and `network` left NODES and
  EXTERNAL IP blank. Subnets, VPCs, NIC profiles, images, image rate-limit policies and volume
  groups no longer spend a refused request before every first fill; 40 kinds in all are now
  listed whole, mostly small collections.

### 🔒 Read-only until you say otherwise

- A new context is read-only: `ctx add` writes `readonly = true` unless given `--write`, and
  the Contexts screen's form starts with read-only ticked. `--readonly` is still accepted.
  `ctx add --force` keeps the replaced context's setting unless a flag says otherwise.
  Contexts already in the config file are untouched.

### 🔒 The Secret Service on Linux

- Linux builds now keep the password in the Secret Service when one is running, through a
  pure-Rust D-Bus client, and fall back to the `0600` file when there is no session bus or no
  daemon on it. Released Linux binaries had no keyring support at all. `ctx login` says which
  it used; `NUTSH_KEYRING=0` still turns the keyring off.

### 📦 Release

- Dependencies refreshed within their declared ranges: tokio 1.53.3, uuid 1.28.0, rustls
  0.23.46, hyper 1.12.0, insta 1.49.0 among them.

## 0.2.0 - 2026-09-22

### ✨ nutsh demo

- `nutsh demo` opens the ordinary screens on a built-in Prism Central: an invented estate,
  every page populated, no config file and no credential needed, and nothing of yours written.
  `nutsh demo vm`, `--snapshot`, `--readonly` work as they do on a real one; the Contexts
  screen offers `demo` and `demo-edge`, the same site under a cluster pin with guardrails of
  its own. The empty Contexts screen now suggests it; two built-in Prism Centrals, `--join`
  for both in one table, `--site demo-dr` for the second one and its operator account. The
  estate is fuller than a real v4 API: kinds the console reads through v3 `groups` (recovery
  plans among them) have rows in the demo and none on a real Prism Central; the reference
  lists them.

### 📦 Attested builds

- Every release asset now carries a GitHub artifact attestation, produced by the release
  workflow from the tag. `gh attestation verify <archive> --repo Fen0l/nutsh` checks one.
  0.1.0's assets predate this and have none.
- Dependencies: clap_complete 4.6.11, CodeQL action v4.

## 0.1.0 - 2026-09-19

**The first release meant for other people.** A few weeks of daily use on my own Prism Central,
three betas, and everything below. Built for my own day-to-day, with a lot of help from an LLM,
and I would be happy to hear from you. It ran fine on pc.7.5 and runs better on 7.6; if you have
an older version, tell me how it went.

### ✨ Several Prism Centrals in one table

- `:ctx lab dr` reads two Prism Centrals side by side; `-c lab,dr` does it from the shell
- Works for the TUI, `--snapshot` and `--check`, which prints one table per context
- CONTEXT column after the name, one colour per Prism Central, header reads `lab +dr`
- `space` on the Contexts screen joins or drops a context; a JOINED column shows which
- `/dr` keeps one Prism Central's rows
- A row acts against its own Prism Central; the confirm and the journal say which
- `y` on a peer's row reads and polls that peer; the pane is titled `on dr`
- Each context keeps its own session, pacing and rate ceiling
- A credential one of them refuses stops that one alone
- A peer's references resolve to names through the shared cache

### 🐛 Fixed

- A 401 from one endpoint on a live session no longer spends a password: the session is
  checked first, and the table says `not permitted for this account`
- `:export` writes `0600` and refuses to write through a symlink
- A picker cancelled from a row leaves no subscription behind

### 📚 Docs

- README rewritten for a first release: status, what it stores, install, first five minutes
- `docs/keys.md` completed: settings, palette, detail and contexts keys

### 📦 Release

- Release archives stripped of symbols
- Installer URL on `releases/latest`

### ⚠️ Known limitations

- Pages, `:search` and the header counters stay the session's own when peers are joined
- Tested on pc.7.5, pc.7.6 and a mock built from the pc.2024.3 specs
- No Windows build; WSL works. Not on crates.io

## 0.0.2-beta3 - 2026-09-15

**Seeing what the session does, and getting to the answer faster.**

### ✨ New

- `:activity`: the last 500 requests with method, path, status, round trip and credential;
  a second tab lists every table the session holds
- `w` on a detail pane watches the row and lights a value that changed
- `:export [csv|json] [path]` writes the table in view as drawn
- `--snapshot --format csv|json` prints the same to stdout, for scripts
- Attention page: unresolved alerts, failed tasks, powered-off VMs and hosts side by side
- A failed task's detail shows the alerts around it and the journal entry
- `nutsh completions zsh|bash|fish|elvish|powershell`; kinds, contexts and cache targets
  complete without opening the secret store
- The version line in the header opens `:settings` on a click
- `⏎` on a refresh row shows the whole ladder

### 📚 Docs

- README with demo, feature list and quick start
- `docs/keys.md`: every key, palette command and direct action key

## 0.0.2-beta2 - 2026-09-15

**Search asks the Prism Central, refresh per namespace and kind, two more namespaces.**

### ✨ New

- `:search <term>` answers from what is loaded, then asks every kind filterable by name;
  exact match on a full identifier; addresses searched across the kinds that keep one
- `:settings` refresh section: a schedule per namespace and per kind, kept in the config file
- Refresh ladder up to `12h`; `:refresh 6h` accepted; `refresh everything now`
- `cache_max_age`: how old a cached inventory may be at start, seven days by default
- Objects section: object stores, buckets, certificates
- Files section: file servers, shares, snapshots, replication policies and jobs
- Logging, off by default: `NUTSH_LOG`, `log` in the config file, or `:log`; one line per
  request at `debug`; the TUI logs to `$XDG_STATE_HOME/nutsh/logs/`, 4 MB with one rollover

### 🔒 Security

- No credential ever reaches the log: no headers, password, cookies or request body, checked
  by a test at the highest verbosity

### 🎨 Look

- Derived column headings drop schema noise: `HOST EXT ID` reads `HOST`

### 📚 Docs

- Generated v4 coverage table in the README, per-namespace detail in `docs/coverage.md`

## 0.0.2-beta1 - 2026-09-13

**The first build worth handing to somebody else.**

### 🔒 Security and pacing

- Requests paced from the rate limit the Prism Central advertises, never from a constant
- A rejected credential is presented once, then everything stops
- Passwords never reach the cache, the config file, argv, a child process or the journal
- `--readonly`, or `readonly = true` in the config file, refuses every mutation
- `[[guardrails]]` rules deny, force a confirmation or cap a bulk run, by context, kind and action
- A click never fires a mutation or answers a confirmation

### ✨ Navigation

- Sidebar of curated groups, `1` to `9` to jump; everything else grouped by namespace
- A kind this Prism Central does not serve is dimmed, with the reason on `enter`
- `:hide`, `:show`, `:all` and `[nav] hide` decide what is listed
- Palette `:` with every kind, page and command; ghost completion, argument completion, history
- `⏎` drills into a row's children, `esc` goes back, `O` opens a pane as a full table
- Dashboard, and a page of panes per group; a missing namespace says so on its pane
- `/` filters the rows in view; `:search` across every loaded kind

### ✨ Actions

- `a` action menu: curated verbs that say what they do, raw API names below a rule
- `space` marks rows for a bulk action
- Dangerous actions confirm; delete asks for the name
- Permissions from IAM: an action the account cannot run is greyed with the roles it needs;
  `:can-i <action> <kind>` asks without doing anything
- `:journal` of every attempt and what answered
- A started task is watched to its end, with progress in the status line

### ✨ Readability

- Names instead of UUIDs, through a name cache
- Curated columns for the curated kinds, schema-derived for the rest; `w` shows twenty
- `y` composed detail, `Y` raw YAML, `J` raw JSON
- Bytes, timestamps, percentages and addresses formatted
- Large collections newest first within a budget; `ctrl-x` stops a walk and keeps the rows

### ⚡ Cache and requests

- Rows, negotiated versions and names cached per context and painted on the first frame,
  marked `◌ cached` until live data replaces them
- `--no-cache`, `nutsh cache info`, `nutsh cache clear`
- Lists ask only for the columns they draw; one-row probes where a timestamp allows
- Pollers pause after five idle minutes
- `ctrl-t` and `:refresh` set how often the current view polls
- Status line shows requests per second and the cache share

### 🎨 Look and input

- Seventeen skins, `:skin`; truecolour, 256 or sixteen colours, detected; `[skin]` overrides
- `:header auto|compact|full`
- Mouse on by default; `ctrl-o` releases it for the session, `:mouse` for good
- `:settings` lists every setting, its value and where it came from

### 📦 Shell

- `nutsh ctx add|login|use|list|show|remove` manage contexts; the Contexts screen does the same
- `--check` prints what this Prism Central serves and at which version
- `--snapshot` prints one frame and exits
