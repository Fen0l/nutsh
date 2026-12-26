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
  `--readonly` refuses them. Neither command asks for a confirmation, whatever a guardrail's
  `confirm` says. Revoke takes the one key the context was created with. One context holds
  the key of one service account on one Prism Central; the key is created without an expiry
  of its own.
- Keys are managed from the TUI as well: `⏎` on a user's row, then Keys, opens its keys, with
  status, type, expiry and last use. `a` then `Create API key` asks for a name and opens the
  answer, the one place the key's value is ever shown; revoking or deleting a key asks for its
  name.
- A context that records a key made by `ctx key create` is not removed unless you say so,
  because the key would stay valid on the Prism Central. `ctx remove` and `d` in the Contexts
  screen refuse it, and so does `ctx add --force` when it moves the context to another
  account, host, port or auth. Revoke the key with `ctx key revoke`, or pass `--keep-key` to
  go ahead; `--keep-key` prints the key's id and host and revokes nothing.
- When a step fails after the Prism Central has created a key, the error names the key, the
  service account, the host and the key's id, and says what to do. Running `ctx key create`
  again at that point makes a second key and leaves the first one valid. When the create
  request fails without a clear answer (a timeout, a broken connection, an unreadable answer
  or a 5xx), the error says the key may exist and where to look. When a key was revoked but
  its context could not be removed, the error says the key is revoked.
- `ctx key create --force` replaces a password context only. It never replaces a key context
  or the `--from` context. The replaced context's stored password is removed, unless another
  context uses it, and the output says which.
- `ctx add --auth api-key` refuses a second context for a service account that already has
  one on that Prism Central, as `ctx key create` does.
- `ctx login` with a different key than the stored one stops recording the id of the key
  `ctx key create` made, and prints it. With nothing stored to compare with, the id is kept
  and the login says so.
- A config file that holds a context with `auth = "api-key"` cannot be read by 0.3.0 or
  earlier, which refuse the whole file. A file with password contexts only is unchanged and
  still reads there.
- Messages about a context that uses an API key say API key and `NUTSH_API_KEY`: a refused
  key, a missing key, the login box, and the warning when a stored key cannot be deleted.
- An action that creates something runs on an empty table, and no longer needs a row under
  the cursor that it had nothing to do with. With rows marked it is sent once, not once per
  marked row, and the marks stay.

### ✨ New

- The catalog follows `clustermgmt` v4.4 and `security` v4.2. Security Profiles, new in
  `security` v4.2, is a kind: `:security-profiles`. On a Prism Central that serves only the
  older versions nutsh steps down to them as before, and the new kind says it needs `security`
  v4.2.
- Security Profiles shows the cluster, its profile and how many nodes the last change failed
  on, and the detail pane lists those nodes with the error. Changing a cluster's profile asks
  first: the question names the cluster and the line under it says the profile it would set.
  The form offers Standard, Elevated and Strict only. `NOT_SET` and `NOT_SUPPORTED` are what a
  cluster reports, not something to send.
- A confirmation over an edit form says what the edit changes. Each changed field is one line
  beside the value it replaces. A change inside a JSON field is shown by its path. A form sent
  as it opened says so. Passwords and secrets are shown as `(not shown)`. This applies to
  every update that asks, and to any update a guardrail rule puts a confirm on.
- A confirm on an action the API counts by the minute says so, and for several rows says how
  long they will take. Today the only such action that asks on its own is the Security
  Profiles update, at one a minute.

- Windows: nutsh builds for Windows (`x86_64-pc-windows-msvc`). No Windows binary is
  published yet. The config file lives in `%APPDATA%\nutsh\config.toml`; secrets, cache and
  logs live under `%LOCALAPPDATA%\nutsh`. `NUTSH_CONFIG`, `XDG_CONFIG_HOME` and
  `XDG_STATE_HOME` still take precedence.
- Windows: passwords and API keys are stored in the Windows Credential Manager, on this
  computer only. There is no file fallback behind it. `NUTSH_KEYRING=0` uses the file store,
  which Windows does not protect with a file mode.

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
- With several Prism Centrals joined, an action that creates something goes to the session's
  own Prism Central. In a table opened from a joined context's row it goes to that context.
  0.3.0 sent it to the Prism Central of the row under the cursor. The form title, the confirm and
  the status line now name the Prism Central that receives it.
- With several Prism Centrals joined, a confirm over marked rows from more than one of them
  puts each row after its Prism Central (`on dr: web-01`). Past five rows a last line counts
  the rest per Prism Central. The `a` menu's title names the Prism Central of its row first,
  and the status lines for an action and for its finished task name it too.
- With several Prism Centrals joined, the bulk limit counts every marked row whichever Prism
  Central it is on, and each row is held to the limit of its own context.
- `a` on a pane that shows an action's answer no longer opens the menu over the table row
  behind it.
- The Contexts screen's last column is headed SECRET. It was PASSWORD.
- With `-c a,b`, a second context with nothing stored is told to run `ctx login`. It is no
  longer told to set a variable that is read for the first context only.
- `NUTSH_PASSWORD` or `NUTSH_API_KEY` set to an empty value counts as not set, and the stored
  secret is used.
- Removing or replacing a context no longer deletes a stored password or key that another
  context on the same account still uses.
- `nutsh ctx add --help` describes `--host`. It printed a code comment there.
- The confirm box no longer loses the end of its question. It grows to the width the question
  needs, and in a narrow terminal it shortens the name and keeps `[y/N]`. Where the row's name
  must be typed, the name is kept whole.
- In a form, the first Right on a choice field that is empty lands on the first option. It
  used to skip to the second.

### 🔒 Security

- `--check -c a,b` no longer presents `NUTSH_PASSWORD` to every context it names. The
  variable is the first context's password; the others are read from the secret store.
- A stored API key has its own file under `secrets/apikey/`, apart from the passwords. A key
  filed there is never sent as a password, and no password is sent in its place. A key filed
  beside the passwords by a build made before this release is still read while the key has no
  file of its own, and that file is removed when the key is stored again or its context is
  removed. nutsh says when it removes it: a `note:` on stderr, or a line in the Contexts
  screen. Until then that file has the name of a password stored for a user literally named
  `apikey_ACCOUNT` on the same host and port, and either can be read as the other.
  `docs/reference.md` has the details.
- With several Prism Centrals joined, a row that has left the session's own table is no
  longer acted on in another Prism Central that holds the same id. When a request is due and
  nutsh no longer holds the row's document, the request is not sent. The status line and
  `:journal` say the row was skipped.
- A bulk that goes out short says so, with or without a joined Prism Central: the other rows
  are still sent, the status line counts what started and what was not sent, and it keeps
  naming the first row that was not.
- An action started from the detail pane or from the `⏎` picker runs on the row that pane or
  picker is over, in that row's Prism Central. It used to run on the marked rows, or on
  whatever row a refresh had put under the cursor. The marks are not used by it and not
  cleared by it. If the row is gone the action is refused and says so.
- The `a` menu on a table with nothing marked keeps the row it was opened on. An action
  chosen there runs on that row, even when a refresh has put another row under the cursor. A
  menu opened on an empty table acts on no row that arrives later.
- On a page, a pane acts only on the rows it draws. A joined Prism Central's rows for the
  same kind can no longer be reached from it.
- On a Prism Central that hands out no session cookie, where every request carries the
  credential, at most two requests carry it at once, so a credential that stops being accepted
  mid-session is refused at most twice before everything stops.
- An action is judged by the rows it will run on and not by the row under the cursor: one
  marked row the action cannot run on refuses the whole action. With several Prism Centrals
  joined, marked rows of a read-only or guardrail-denied context refuse the whole action
  too, a `[[guardrails]]` rule scoped to a joined context sets the confirm on
  that context's rows, and an action in a table opened from a joined context's row is
  confirmed, sent and journalled against that Prism Central. An action on a row of a context
  that is no longer joined is refused rather than sent to the session.
- A `[[guardrails]]` rule can raise the confirm an action asks for but no longer lower it:
  `confirm = "yes"` or `"none"` on `delete` still asks for the name.
- A request is never paced faster than the slowest rate declared for it by any GA API version
  the Prism Central can be pinned at. The catalog carries that rate for each operation, and a
  kind's list and its read by id share the slower of their two rates. The cost is on current
  Prism Centrals, where some requests are now paced below what the newest version allows:
  the lists of Alerts, Audits and Events at 2 a second (was 5), of Network Controllers at 1
  (was 5) and of System User Passwords at 3 (was 7), and creating, updating and deleting a Key
  Management Server at 2 (was 5). Route Tables is listed at 2 (was 5), the rate every GA version
  declares for its read by id.
- The recorded fixtures no longer spell out a cluster name, two switch names, drive serials
  and licence identifiers that the recorder had left in event text, in JSON carried as a
  string and under keys it did not know. Earlier releases and the git history still contain
  them. They also contain one of the licence identifiers in a comment of
  `crates/catalog/curated.toml`.
- Dependencies updated for eight advisories: `serde_json` (three), `rustls-webpki` and
  `webpki-root-certs` (distrusted intermediates), `url`, `cookie` and `ctutils`.

### 📦 Release

- CI checks the coverage tables in `README.md` and `docs/coverage.md` for drift, as `make ci`
  already did, and `make ci` uses `--locked` like CI. A test holds the two together.
- A push to `main` is no longer cancelled by the next one, so every commit on `main` gets a CI
  result of its own.
- `CONTRIBUTING.md` has the full steps for cutting a release.
- CI has a `check (windows-latest)` job that runs clippy and the tests on Windows. It is not a
  required check.
- A demo fixture directory named after a task id spells the colon as `%3A`, so the repository
  can be checked out on Windows.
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
