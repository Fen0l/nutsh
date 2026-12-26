<div align="center">

<img src="docs/assets/logo.svg" width="72" height="72" alt="">

# nutsh

**Nutanix Prism Central, in your terminal.**

[![CI](https://github.com/Fen0l/nutsh/actions/workflows/ci.yml/badge.svg)](https://github.com/Fen0l/nutsh/actions/workflows/ci.yml)
[![Audit](https://github.com/Fen0l/nutsh/actions/workflows/audit.yml/badge.svg)](https://github.com/Fen0l/nutsh/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/Fen0l/nutsh?include_prereleases&sort=semver)](https://github.com/Fen0l/nutsh/releases)
[![Downloads](https://img.shields.io/github/downloads/Fen0l/nutsh/total)](https://github.com/Fen0l/nutsh/releases)
[![License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Website](https://nutsh.dev) ·
[Usage guide](https://nutsh.dev/usage) ·
[Keys](docs/keys.md) ·
[Compared with ncli, acli, nuclei](https://nutsh.dev/compare) ·
[Changelog](CHANGELOG.md)

</div>

Nutsh is a keyboard-driven terminal UI for Prism Central, in the shape of [k9s](https://k9scli.io).
It runs on your laptop and talks to the v4 REST API over HTTPS: no SSH, no agent, nothing
installed on the cluster. You get every resource kind behind one prompt, names instead of
UUIDs, and a guardrail in front of anything that changes state.

It is for the people who live in Prism Central: administrators and SREs who want the VM table,
the failed tasks and the alerts without a browser tab, consultants who move between several
Prism Centrals a day, and Community Edition home labs.

<p align="center">
  <img src="docs/assets/demo.gif" width="100%" alt="A recorded Nutsh session: the Dashboard, the VM table from the palette, a filter narrowing the rows, a VM's action menu, a switch to a second Prism Central, and back to the Dashboard.">
</p>

## Status

**0.3.0.** 0.1.0 was the first release meant for other people; 0.2.0 added `nutsh demo` and
attested builds; 0.3.0 makes a new context read-only and keeps the password in the Secret
Service on Linux. One author, a few months of daily use against one Prism Central (pc.7.6) and a
mock built from the published pc.2024.3 API specs. Nobody else has run it for a week yet.
Expect rough edges; report what you find.

Before you point it at anything real, know what it holds and does:

- It stores a Prism Central password, or a service account's API key, in the OS keyring: the
  macOS Keychain, the Windows Credential Manager, or on Linux the Secret Service when one is
  running. Otherwise, in a container or under WSL for instance, in a `0600` file under
  `$XDG_STATE_HOME/nutsh/secrets/`. On Windows there is no file behind the Credential
  Manager. `ctx login` says which it used. Never in the config file, `argv`, a log or the
  cache.
- A rejected credential is presented **once**, then everything stops. There is no retry path
  that can reach an authenticating request. This program has locked out a lab account in its
  past; the rules that stop that from happening again are pinned by tests, and
  [CONTRIBUTING.md](CONTRIBUTING.md) names them.
- `--readonly` refuses every mutation before the wire. Use it for a first look.
- Requests are paced from the rate limit the Prism Central advertises, never faster.
- The on-disk cache is an inventory of your infrastructure, `0600`, per context;
  `nutsh cache clear` removes it.

macOS and Linux today. On Windows nutsh builds from source and there is no published binary
yet; WSL works.

## Install

| | |
|---|---|
| **Homebrew**, macOS and Linux | `brew install Fen0l/tap/nutsh` |
| **Shell installer**, any distribution | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Fen0l/nutsh/releases/latest/download/nutsh-installer.sh \| sh` |
| **Binaries** | [Releases](https://github.com/Fen0l/nutsh/releases): macOS and Linux, x86_64 and arm64, each archive with its SHA-256. Linux comes as `gnu` and as `musl`, a static binary for any distribution. |
| **From source** | `git clone https://github.com/Fen0l/nutsh && cd nutsh && make release`, with a Rust toolchain. The binary lands at `target/release/nutsh`. |

Every release from 0.2.0 on is built by CI from its tag and carries a GitHub artifact
attestation: `gh attestation verify <archive> --repo Fen0l/nutsh` checks one.

Not on crates.io yet.

## First five minutes

```sh
nutsh demo                                                   # no Prism Central yet? two invented ones, every screen populated (fuller than a real v4 API)
nutsh ctx add home --host pc.example.com --username admin    # one Prism Central, one context, read-only
nutsh ctx login home                                         # asks for the password once, checks it, stores it
nutsh                                                        # the Dashboard; nothing can change yet
```

A new context refuses every action until you say otherwise: `nutsh ctx add home --force --write`
with the same flags, or untick read-only in the Contexts screen's form.

A context can use a service account's API key instead of a password. With a context that may
write, `nutsh ctx key create ops --from home --service-account svc-nutsh` creates a key on that
service account, stores it where a password would be stored, and adds the read-only context
`ops` that authenticates with it; `nutsh ctx key revoke ops --from home` takes it back. The
service account must already exist and hold its roles. A key made elsewhere goes in with
`nutsh ctx add ops --host pc.example.com --username svc-nutsh --auth api-key` and `nutsh ctx
login ops`. These commands never print the key, and it is never in the config file, `argv`, a
log or the cache. In the TUI, creating a key opens the Prism Central's answer, and that pane
shows the value once. nutsh refuses to remove a context that records a key: revoke the key
with `ctx key revoke`, or pass `--keep-key`.

Then, inside:

- `:` opens the palette. Type `vm`, `alerts`, `tasks`, or any of 233 kinds by name or alias.
- `/` filters the rows in front of you. `:search web` looks everywhere, then asks the Prism Central.
- `⏎` drills into a row's children; `y` opens its detail; `esc` goes back.
- `a` lists what can be done to the row, greyed where you may not, with the reason beside it.
- `:ctx` switches to another Prism Central. `?` shows the main keys. `q` quits.

If the certificate is rejected, that is normal: Prism Central's default certificate is
self-signed *and* marked as a CA, which no modern TLS library accepts as a server certificate.
Install a signed one, or add the context with `--insecure` (the header then says so).

Tab completion for the shell: `source <(nutsh completions zsh)`; `bash` and `fish` likewise.

## What it does

- **Every kind, one prompt.** 233 kinds across all 20 v4 namespaces. 80 have hand-picked
  columns; the rest get a layout derived from the schema. Wherever the API returns a UUID you
  see the name.
- **Pages.** Attention puts unresolved alerts, failed tasks, powered-off VMs and the hosts side
  by side. Disaster Recovery gathers remote Prism Centrals, policies, plans and recent jobs.
- **Guarded actions.** 479 of them. Read-only refuses before the wire, delete makes you type
  the name, bulk stops at five rows, your own `[[guardrails]]` deny or confirm by context, kind
  and action. Every attempt lands in `:journal`, refused ones included.
- **Honest emptiness.** When something is missing it says why - which API namespace this
  Prism Central does not serve, or which version a resource needs - instead of an empty box.
- **Several Prism Centrals.** A context per environment, switched in one command - or read
  side by side: `:ctx lab dr` lists both in every table, each in its own colour under a
  CONTEXT column, `/dr` keeps one of them, a row acts against its own Prism Central, something
  new is created in the session's own and the form says where, and a credential one of them
  refuses ends that one alone. `-c lab,dr` does the same from the shell.
- **Useful outside the TUI.** `nutsh --check` prints what your Prism Central serves.
  `nutsh vm --snapshot` prints one frame; `--format csv|json` prints the table for scripts.
- **Gentle on the Prism Central.** Cached per context, ETag revalidation, paced per endpoint
  from the advertised tier. `:activity` shows every request the session made.

The full key map and every palette command are in [docs/keys.md](docs/keys.md); the config
file, cache, logging and pacing in [docs/reference.md](docs/reference.md).

## Proof

- 1,100+ tests, run on Linux and macOS on every pull request, plus a weekly `cargo audit` and
  CodeQL. `make ci` is the gate and runs the commands CI runs on the code.
- The lockout rules, the pacing rules and the "never carries neither a credential nor a
  session" rule each have a named test that fails if they are undone.
- Verified against: **pc.7.6** (the author's lab, continuously) and a mock built from the
  **pc.2024.3** specs (every test). Other versions are negotiated at connect time - `--check`
  prints what yours answered - but have not been run by anyone yet. If you run it against
  another version, [say so](https://github.com/Fen0l/nutsh/issues/new?template=compat.yml).
- v4 coverage, generated from the catalog and checked for drift in CI:

<!-- coverage:start -->
**Breadth** - how much of the v4 API the catalog models.

| measure | count | share |
|---|---:|---:|
| operations the pinned specs declare | 1030 | |
| modelled by the catalog | 883 | 86% |
| namespaces | 20 | 100% |
| kinds | 233 | |
| openable from the palette | 136 | 58% |
| reached by drilling into a parent | 83 | 36% |
| need a parameter nutsh cannot supply | 14 | 6% |
| actions | 479 | |

**Depth** - the curated path, and the explorer beneath it.

| measure | count | share of kinds |
|---|---:|---:|
| kinds the curated menu opens, every one with hand-picked columns | 74 | 32% |
| kinds with hand-picked columns, in all | 80 | 34% |
| kinds with a written detail layout | 13 | 6% |
| kinds left to the namespace explorer, columns derived from the schema | 153 | 66% |

[docs/coverage.md](docs/coverage.md) breaks this down per namespace.
<!-- coverage:end -->

**One thing to know about the v4 API.** Prism Central's own console still reads several entity
types through the older v3 `groups` endpoint, and those have no populated v4 collection behind
them. So a pane can say `no recovery plans` while the console lists several. **An empty v4
collection means the v4 API has none; it does not prove the Prism Central has none.**
[docs/nutanix-v4-api.md](docs/nutanix-v4-api.md) has the cases and why v3 is not implemented.

## Alternatives

`ncli` and `acli` run on a CVM over SSH and see one cluster. `nuclei` runs on the Prism Central
VM over SSH. The console is a browser tab. Terraform and Ansible declare state; they do not
show it. Nutsh is the interactive one that runs on your laptop, over HTTPS, with nothing
installed anywhere. [nutsh.dev/compare](https://nutsh.dev/compare) goes tool by tool, and says
when Nutsh is the wrong choice.

## Documentation

- [Usage guide](https://nutsh.dev/usage): first connection, the screens, guardrails, the cache
- [docs/keys.md](docs/keys.md): every key, every palette command, every direct action key
- [docs/reference.md](docs/reference.md): the config file, cache, logging, request pacing
- [docs/coverage.md](docs/coverage.md): v4 coverage per namespace, generated
- [docs/nutanix-v4-api.md](docs/nutanix-v4-api.md): what the v4 API does that its own docs do not say
- [SECURITY.md](SECURITY.md): what is stored where, and how to report a defect privately
- [CHANGELOG.md](CHANGELOG.md): what changed, release by release

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) has the build, the
tests, and the invariants that stop somebody undoing a fix without knowing what it prevented.
Read it before touching the HTTP client: this program talks to systems with lockout policies.

Built with a lot of AI assistance, and said so plainly: the author wrote the mockups and the
rules about what it must never do, and Claude wrote most of the rest. Every change is reviewed
by a human before it goes near a lab, and the safeguards against an accidental deletion were
designed by that human. The tests and the guardrails are in the repository, and they are what
to judge it on.

## License

MIT. The text is in [LICENSE](LICENSE).

Nutanix, Prism Central and AHV are trademarks of Nutanix, Inc. This project is independent, and
not affiliated with or endorsed by Nutanix.
