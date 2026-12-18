# Status

What is really built and tested, as of 18 December 2026. The [specification](SPECIFICATION.md) says what MailSave will do; this page says what it does today. If the two disagree, this page is the honest one.

**In one line:** the foundations are in place and well tested on Linux. MailSave cannot yet connect to a mail server, so it cannot back up, restore or migrate anything.

## Milestones

| Milestone | State | Notes |
|---|---|---|
| M0 Foundation and spikes | Mostly done | Open items below |
| M1 Accounts and inventory | Not started | Domain model for accounts and security profiles exists, with no storage or networking |
| M2 Backup | Started early | The archive format is built and tested. Nothing fetches mail into it yet |
| M3 Restore and migration via archive | Not started | |
| M4 Resilience and reruns | Not started | |
| M5 Direct mode, full UI, OAuth | Not started | |
| M6 Release candidate | Not started | |

## What exists

| Part | State | Evidence (Linux x64 only) |
|---|---|---|
| `mailsave-core`: typed IDs, errors, clock, security profiles, account model | Built | 100% line coverage on these modules |
| `mailsave-core::archive`: the `mailarc` v1 format, durable writes, journal, rebuild, verify, export, writer lock | Built | 179 tests, including crash-boundary and hostile-archive tests |
| `mailsave-update`: release lookup, checksum and signature check, self-replace | Built | 23 tests. Never run against a real release |
| `mailsave` CLI: `--version`, `update`, `--json`, exit codes | Built | 13 tests |
| `xtask`: changelog, version, release, licences, `latest.json` | Built | 42 tests. A release cut was rehearsed in a throwaway copy |
| Desktop shell: Tauri window, navigation, settings, themes, update policy | Built | 37 Rust tests, 46 UI tests. Ran as a real window under Xvfb |
| CI, release and rollback workflows, install scripts | Written | Linted with actionlint and shellcheck. **Never run**: there is no GitHub repository yet |
| IMAP client library choice | Decided | [ADR 0001](adr/0001-imap-client-library.md), from experiments against Dovecot 2.3.21 |
| TLS backends and security profiles | Decided | [ADR 0002](adr/0002-tls-backends-and-security-profiles.md), from about 50 connection cases on Linux |

Whole workspace on Linux: `cargo fmt`, `cargo clippy -D warnings` and all tests pass. Line coverage of the gated crates is 98%.

## Open items for M0

- [ ] Create the GitHub repository and push. Until then CI, release and rollback are unproven.
- [ ] Generate the updater signing key and put the public half in `src-tauri/tauri.conf.json` and `crates/mailsave-update/src/signature.rs` (steps in [developing.md](developing.md)). Until then nothing can be released and `mailsave update` refuses to install.
- [ ] First pre-release, then a second one that the first finds and installs (acceptance test A32).
- [ ] Run the test suite on Windows and macOS. The archive's file locking, atomic publish, link checks and clean close are written for both but have only been type-checked there.
- [ ] Prove the vendored OpenSSL build on Windows (static C runtime) and macOS (universal). The CI job is in `spikes/legacy-tls/ci/`.
- [ ] Spike 3, rewrite behaviour against Microsoft 365: needs a test mailbox and an Entra app registration.
- [ ] Spike 4, keyring backends: not started.
- [ ] Add `cargo deny` beside `cargo audit` (spec SE-9).
- [ ] Generate the TypeScript types from Rust instead of writing them by hand (spec section 12).
- [ ] Pick one `rustls` crypto provider for the workspace (the two spikes used different ones).

## Decisions waiting for the owner

- **Diagnostic handshake.** When a strict connection fails, may the connection test try one handshake with the legacy backend, sending no credentials, to say for certain which profile would work?
- **macOS install script.** It clears the quarantine flag after its checksum check, as Task Rail's does. The spec says not to coach users around OS protections (PF-5). Keep or remove?
- **Name checks.** UKIPO, EUIPO and domain checks for "MailSave" have not been done (N-3).

## Acceptance tests

None of A01 to A34 has been run end to end. Parts of A16 (hostile archives) and A23 (corrupt and missing objects) are covered at the archive level by the core's own tests.

## Platforms

| Platform | Built | Run |
|---|---|---|
| Linux x64 | Yes (debug, unbundled) | Yes |
| Windows x64 | No | No |
| macOS | No | No |
