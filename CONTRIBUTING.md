# Contributing to nutsh

Patches are welcome. This file is the short version of everything a maintainer needs to know
before changing something here: how to build it, what the gate is, which files are generated,
and which of the shapes in this code are load-bearing rather than incidental.

## Build

Rust, pinned by `rust-toolchain.toml`. If `cargo` is not on the path, it usually lives in
`~/.cargo/bin`:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build
```

`make release` builds, strips, and prints a receipt: the absolute path and byte count of
`target/release/nutsh`, so "it built" is something you can check rather than take on trust.

**The Linux keyring is on by default and needs nothing to build.** It talks to the Secret
Service over D-Bus in pure Rust. Where there is no session bus or no daemon on it, under WSL2
or in a container, the password goes to the file store instead, and the tests set
`NUTSH_KEYRING=0` so they never touch a real keyring; the same variable turns it off at run time.

## The gate

```sh
make ci
```

Four steps, the same commands with the same flags as `.github/workflows/ci.yml`:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets --locked -- -D warnings`
3. `cargo test --workspace --locked`
4. the drift check, in two halves: `cargo xtask gen-catalog` must leave
   `crates/catalog/src/generated.rs` unchanged, then `cargo xtask gen-coverage` must leave
   `README.md` and `docs/coverage.md` unchanged

CI splits them over two jobs. `lint` runs the format and drift checks once, on Linux, and also
checks that the release workflow matches `dist-workspace.toml`, which `make ci` does not.
`check` runs clippy and the tests on Linux and on macOS.

`xtask/tests/ci_parity.rs` reads the Makefile and the workflow and holds them together, so add
a step to both or to neither. It follows `ci` through its prerequisites and theirs, and takes
every command they run. Each one must be run by a step of the workflow, word for word. A step
with an `if` or `continue-on-error`, or in a job that has one, does not count, and neither
does a step that runs anything else beside the gate's commands. The test compares text. It
cannot see an environment variable or a shell setting that changes what a command does.

A change is not finished until all four pass. There is no warning budget: clippy is
`-D warnings`, so a warning is a failure.

`--locked` means a `Cargo.lock` that is out of step with a `Cargo.toml` fails the gate instead
of being rewritten under you. Update it on purpose and commit it:

- `cargo update --workspace` after you add a dependency or change the version. It locks what
  is missing and does not move a crate that is already locked.
- `cargo update -p <crate>` to move one crate that is already in the lock. It does not know a
  dependency you have just added and stops with `did not match any packages`.

## Files you must not edit by hand

**`crates/catalog/src/generated.rs` is generated.** `cargo xtask gen-catalog` writes it from the
OpenAPI documents in `specs/`, and CI fails if the committed file differs from what the
generator produces. Editing it by hand works exactly until the next regeneration silently
reverts you. Everything a person is meant to decide lives beside it and is hand-written:

- `crates/catalog/curated.toml` for display names, aliases, columns, detail sections, actions
  and poll intervals
- `crates/catalog/nav.toml` for the menu
- `crates/catalog/pages.toml` for the feature pages

**The coverage tables are generated too.** The block between the `coverage` markers in
`README.md` and the whole of `docs/coverage.md` come from `cargo xtask gen-coverage`, which
reads the catalog. Run it after `cargo xtask gen-catalog` whenever the catalog changed, and
commit the result; CI fails on a stale table as it does on a stale catalog.

`specs/` itself is vendored. `specs/sync.py` downloads it from the vendor (standard library plus
`httpx`: `python3 specs/sync.py -v`, or `uv run --with httpx specs/sync.py -v`). Follow any sync
with `cargo xtask gen-catalog` and `cargo xtask gen-coverage`.

## Snapshots

Frame snapshots are [`insta`](https://insta.rs). To re-record:

```sh
INSTA_UPDATE=always cargo test --workspace
```

**Then read the diff, line by line, before you stage it.** Accepting snapshots in bulk is how a
regression gets committed as an expectation. A rendered frame is the only place several of the
rules below are visible at all: a clipped help line, a column that lost its name, a detail pane
that half-empties on a poll. None of those fails a unit test. They fail by looking wrong in a
snapshot that somebody read.

`insta` writes `*.snap.new` beside a snapshot it could not match. Never commit one; it means a
test failed and the failure has not been looked at.

## Fixtures and the mock

`crates/mockpc` is a Prism Central built from the published specs, and every test runs against
it. Three kinds of fixture feed it:

- `crates/mockpc/fixtures/` is curated by hand, to show one shape clearly.
- `crates/mockpc/fixtures-lab*/` are recordings from real Prism Centrals, redacted on the way
  in by `cargo xtask record --host PC --username U --kinds vm,cluster`. A recording's
  directory follows the catalog version, while its content stays as it was recorded.
- `crates/mockpc/fixtures-demo/` is curated too, one directory per built-in site, and embedded
  in the binary: `crates/mockpc/src/demo.rs` lists every file, a test holds the list equal to
  the tree on disk, and `fixtures-demo/README.md` has the rules its names and addresses follow.

Tests pick whichever shows the shape under test. Use a curated fixture when the point is the
rule; use a recording when the point is what a real API actually sends, which is often not what
the spec says.

The recorder refuses to write a file that still holds a real address, e-mail, MAC or the host
name it recorded from, and `xtask/tests/fixtures_are_clean.rs` re-runs that scan over every
committed fixture. `xtask/tests/tree_is_clean.rs` does the same job for prose, over every file
`git` tracks, because the identifiers that got into this repository got in through task notes
and doc comments rather than through fixtures. If it fails, it prints the file, the line and the
token. Replace the token with a documentation-safe value: an RFC 5737 address (`192.0.2.x`,
`198.51.100.x`, `203.0.113.x`), an `example.com` or `.invalid` host name, a neutral cluster
name. Do not add an exception.

## Running it

- `nutsh --check` probes every API namespace and says which this Prism Central serves.
- `nutsh --info` prints catalog statistics and the config path.
- `nutsh [KIND] --snapshot --size COLSxROWS` renders one frame to stdout and exits. This is the
  headless way to see a frame, and it is what most of the test suite does. `KIND` may be a kind
  id, an alias, a page id or a display-name prefix; with none, a bare run opens the Dashboard.
  The default size is `120x40`.
- `nutsh ctx add|login|use|list|show|remove` manage contexts in
  `$XDG_CONFIG_HOME/nutsh/config.toml` (`NUTSH_CONFIG` overrides). Tests point `NUTSH_CONFIG`
  and `XDG_STATE_HOME` at temporary directories and set `NUTSH_KEYRING=0`.
- `nutsh cache info|clear` inspects and removes the per-context cache under
  `$XDG_STATE_HOME/nutsh/cache/`; `--no-cache` skips it for one run.
- `NUTSH_LOG=off|error|warn|info|debug|trace`, or any `tracing_subscriber` filter string, turns
  logging on for one run. `log` in the config file and `:log` in the app do the same, in that
  order of precedence, and the default is off. CLI commands log to stderr; the TUI and
  `--snapshot` log to `$XDG_STATE_HOME/nutsh/logs/nutsh.log`, capped and rolled. `debug` puts
  every request on one line with its status, elapsed time and credential path, which is how you
  find out which request got a 401.

## Testing against a real Prism Central

Read the next section first, particularly the first invariant. Then: use one login, batch what
you need into as few runs as possible, and never retry a credential that was refused. Each
one-shot CLI run is a fresh process and cannot reuse the previous run's session cookie, so every
invocation costs one authentication.

`scripts/acceptance.sh` is the read-only pass, in phases, so the cost in authentications is
chosen rather than discovered. `docs/nutanix-v4-api.md` is what the API does that its own
documents do not say.

## Invariants

Several of these are invisible to CI in the sense that the code compiles and the tests pass
right up until you remove the one test that pins it. They are here so that a change does not
quietly undo one.

**A rejected credential is terminal, everywhere.** Four independent paths can see a 401: the
scheduler, the stats poller, the name resolver and the socket sampler. Any one of them retrying
is an authentication failure per cycle, for as long as the program runs, which on an account
with a lockout policy is a lockout. Each has a test pinning that it does not retry:
`crates/prism/tests/auth.rs::a_refused_credential_is_presented_exactly_once`,
`crates/prism/tests/auth.rs::the_valve_latches_and_the_session_reports_itself_stopped`,
`crates/core/tests/scheduler.rs::a_401_midway_stops_the_subscription_and_keeps_the_rows`. A
retry loop that can reach an authenticating request is not a resilience improvement here; it is
an account lockout.

**An API key is a credential on the same terms as a password.** A context with
`auth = "api-key"` sends a service account's key in `X-ntnx-api-key` where a password context
sends Basic, and every rule here about a credential applies to it unchanged: refused once and
never again (`crates/prism/tests/auth.rs::a_refused_api_key_is_presented_exactly_once`), never
in a log (`tests/log.rs::a_run_on_an_api_key_leaks_no_key`), never in the config file or
`argv`. `NUTSH_PASSWORD` and `NUTSH_API_KEY` are separate variables so that neither secret can
go out in the other's place, and each is the first context's alone.

**At most two requests carry the credential at once.** A Prism Central that hands out no
cookie leaves every request presenting it, and a credential that stops being accepted is then
refused once per request already on the wire. The cap is one under the valve's, and it counts
the request opening a session together with the ones that have none to ride, so the two
cannot add up past it:
`crates/prism/tests/auth.rs::without_a_session_a_refusal_costs_fewer_requests_than_the_valve_allows`,
`crates/prism/tests/auth.rs::the_cap_holds_while_session_reuse_is_being_given_up`. A stored key
is filed apart from a stored password for the same account name
(`tests/ctx.rs::a_key_and_a_password_for_one_account_name_are_stored_apart`).

**A 401 on a session is proven an expiry before a password goes out.** The same session is
tried on a URL it has already been answered on; if that still answers, the 401 was that
endpoint's verdict on the account (`PrismError::Denied`), no credential is presented and
nothing latches. One Prism Central whose IAM service answered 401 on `users` spent a
presentation on every run until this rule existed.
`crates/prism/tests/auth.rs::a_401_from_one_endpoint_on_a_live_session_spends_no_password`
pins it, and `a_refusal_after_a_real_expiry_still_latches` pins that a dead session under a
refusing endpoint still ends in exactly one presentation.

**`crates/prism/tests/auth.rs::no_request_ever_carries_neither_a_credential_nor_a_session`.** A
request carrying neither authenticates with nothing. Its certain 401 reads as an expiry, which
drops a good session and spends a second password on a renewal. Do not weaken it.

**Requests are paced from what the Prism Central advertises, never from a constant.** The
`x-ratelimit-*` headers ride every 200 and are declared in no spec file, so they are only
found by reading a response. Each endpoint is paced by the tier that endpoint advertised, not by
a single number for the host:
`crates/prism/tests/ratelimit.rs::an_endpoint_is_paced_by_the_tier_that_endpoint_advertised`,
`crates/prism/tests/ratelimit.rs::we_never_exceed_the_rate_the_prism_central_advertises`. The
bucket is a sliding window on purpose: a fixed window lets five requests out in one second on a
tier of three, by rolling at the seam
(`crates/prism/src/bucket.rs::a_tier_is_never_exceeded_across_a_window_seam`).

**A credential never reaches a log, the cache, a fixture, the config file, `argv`, or a child
process's environment.** Passwords go to the keyring, or to the file store under
`$XDG_STATE_HOME/nutsh/secrets/`, and nowhere else. `tests/log.rs` pins the logging half by
taking the real header values off the wire and asserting they appear nowhere in the output at
maximum verbosity. Only this workspace's own crates can reach the log writer, which is why
`tracing-log` is not a dependency:
a crate that logs through the `log` crate would put headers in a file.

**`$select` comes from the scheduler's `opts.select` and never from `list_page_at`.** `can_i`
reaches the API through `list_page_at` with default options. Narrowing there greys every action
on every kind, silently, because the permission probe comes back without the fields it judges
on. `crates/core/tests/scheduler.rs::a_list_cycle_carries_the_kinds_select_and_nothing_else_does`.

**The detail composes from the list row.** A list cycle replaces the row map wholesale, so
anything that narrows a list must still leave the detail its own whole row, or the pane
half-empties on every poll:
`crates/core/tests/scheduler.rs::a_list_cycle_takes_the_whole_row_off_rows_and_leaves_it_on_the_detail`
and `crates/core/src/store.rs::a_list_cycle_does_not_take_the_whole_row_back_off_the_detail`.

**A mouse click can never fire a mutating action or answer a confirm dialog.** Only
`Mode::{Command, Picker, Skins}` record a hit. Anything destructive is reached from the keyboard,
deliberately.

**A reference's body path is the object, not the id inside it**, unless the path itself ends in
`.extId` or `.uuid`, which the generator also emits. `build_body` reads the last segment to tell
them apart. A bare string where the schema wants an object is a wrong body, and an update merges
it over the object the Prism Central already has.

**`prefill` returning `None` means "not an edit", and `Form::over` reads that as permission to
seed.** An edit that found no values is `Some` and possibly empty. The difference between those
two is a VM's disks: read it wrong and an update invents values over rows it was never given.

**A test may pause the clock, or do real I/O — never both.** `tokio::time::pause` auto-advances
the clock whenever the runtime has nothing to do, and a runtime waiting on a socket has nothing
to do, so a paused test against `MockPc` advances into `reqwest`'s own connect timeout and fails
with `operation timed out` on loopback. It is a race, so it passes on one machine and fails on a
slower one. Scheduler timing tests use `common::FakeSource`, which answers from memory and leaves
the scheduler's own timers as the only ones the clock can reach; anything about the wire — paging,
ETags, the auth valve, rate limiting — uses the real client and a real clock.
`crates/core/tests/paused_clock.rs` reads the tests and fails if the two are mixed.

**The `?` overlay has zero slack**: fourteen lines, the longest exactly 68 cells. It cannot
grow, because a taller box covers a title that `crates/tui/tests/navigation.rs` asserts on. A
clipped line leaves no trace on a rendered frame, so `ui::tests::the_help_text_fits_its_box` is
the only thing that can catch it. Adding a key means folding two rows onto one, and saying which.

## How a change lands

Every change starts as an issue, even the maintainer's. The issue says what should be true
afterwards; the pull request says how. A branch per issue, named after it (`feat/23-short-name`,
`fix/41-short-name`), a pull request whose first line is `Closes #23`, and a squash merge once
CI is green. `main` takes nothing that did not come through a pull request.

Issues have forms: a bug, a feature, and a compatibility report for what `--check` sees on a
Prism Central version nobody has tried yet. The forms ask for what is needed and remind you what
must not be pasted. A security defect is not an issue; `SECURITY.md` says where it goes.

Labels mean something. `bug`, `enhancement` and `documentation` say what kind of work it is.
`security` marks a credential, session, TLS or read-only guarantee and jumps the queue.
`compat-report` is a report, not a request. `needs-info` means it cannot move without more from
the reporter, `blocked` that it waits on something outside this repository. A milestone names
the release an issue is meant for, and a release is cut when its milestone is empty.

Releases are tags, and a tag publishes: the release workflow builds the binaries, creates the
GitHub Release and pushes the Homebrew formula from it. The changelog section is the release
notes, so the line you add in a pull request is the line users will read.

## Cutting a release

The owner cuts a release. It is one pull request, then one tag. `X.Y.Z` is the new version and
`A.B.C` the one before it.

**Never search and replace the old version across the tree.** The string is not only ours. In
`Cargo.lock` a third-party package can sit at the same version (at 0.3.0 that was
`wezterm-color-types`), and its checksum then no longer matches. In
`crates/mockpc/fixtures-lab/lifecycle/v4.3/resources/lcm-histories.json` the same digits occur
inside an `entityVersion` that a Prism Central sent. Each step below names the one place it
edits.

1. **`Cargo.toml`**: `version` under `[workspace.package]`. Every crate inherits it; no other
   manifest carries a version of ours.
2. **`Cargo.lock`**: `cargo update --workspace`. It rewrites the entries of the workspace's own
   crates and nothing else. `git diff Cargo.lock` must show one `version` line per workspace
   member (eight today: `nutsh`, the six `nutsh-*` crates and `xtask`) and no `checksum` line.
3. **Snapshots**: the header prints the version, so every frame that shows it changes. That
   is every file in `crates/tui/tests/snapshots/` except the two `header__folded_*` frames. Do
   not find them by searching for `vA.B.C`: in a few frames a menu covers the start of the
   version and only its tail is drawn, so a search misses files that do change.
   `INSTA_UPDATE=always cargo test --workspace --locked` re-records them. Review the result
   in two reads:

   ```sh
   git diff --stat -- crates/tui/tests/snapshots | tail -1
   git diff -U0 -- crates/tui/tests/snapshots \
     | grep -v -e '^diff ' -e '^index ' -e '^--- a/' -e '^+++ b/' -e '^@@'
   ```

   The first must show the same number three times: N files changed, N insertions, N
   deletions, one line per frame. The second drops the headers of the diff and prints every
   changed line, an empty one included. It must print N pairs of lines that differ in the
   digits of the version and in nothing else. Anything more is a regression riding along;
   take it out of the release pull request. No `*.snap.new` may be left behind.
4. **`README.md`**: the paragraph under `## Status` opens with the version in bold and says in
   a clause what each release brought. Nothing checks it.
5. **`CHANGELOG.md`**: the `## Unreleased` heading becomes `## X.Y.Z - YYYY-MM-DD`, in place.
   No empty `## Unreleased` is left above it; the next pull request with a user-visible change
   puts the heading back. Read the section once as release notes: it is published as written.
6. **`make ci`**, then the pull request like any other change, and a squash merge on green CI.
   Read the three checks on the final head before merging, macOS included: a check that is
   still queued is not a pass.
7. **The tag** is `vX.Y.Z`, on the merge commit on `main`, and the owner pushes it. The
   release workflow starts on any tag that contains a version, and `dist` refuses a tag whose
   version is not the one in `Cargo.toml`, so a tag pushed before the bump merged builds
   nothing. There is no dry run by tag: `publish-prereleases` is on in `dist-workspace.toml`,
   so `vX.Y.Z-rc.1` publishes a formula too.

`dist plan --tag=vX.Y.Z --output-format=json` on the release branch is the local check of
steps 1 and 5. Only a missed step 1 makes it fail: when the version in `Cargo.toml` is not the
tag's, it exits with the error `This workspace doesn't have anything for dist to Release!`
in place of the plan. A missed step 5 does not fail. With the heading
still `## Unreleased` the command succeeds, `announcement_title` is the bare tag `vX.Y.Z` and
there is no `announcement_changelog`: the plan carries no release notes. After step 5
the title is the heading, `X.Y.Z - YYYY-MM-DD`, and `announcement_changelog` is the section
under it. Read both.

If a build job of the tag run fails for a reason outside the code, a runner that was never
assigned for instance, re-run the failed jobs of that run; do not move or re-push the tag.

## Commits

One change per commit, with a message that says what changed and why rather than restating the
diff. `make ci` green on each. If a fix is worth making, the test that fails without it is worth
writing first, and it should fail against the commit before the fix.
