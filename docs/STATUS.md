# Status

What is really built and tested, as of 19 December 2026. The [specification](SPECIFICATION.md) says what MailSave will do; this page says what it does today. If the two disagree, this page is the honest one.

**In one line:** in the desktop app and from the command line, MailSave can save an account, test its connection step by step, and list and count its folders, read-only, including on servers with old TLS, untrusted certificates or no encryption. It cannot back up, restore or migrate anything yet.

## Milestones

| Milestone | State | Notes |
|---|---|---|
| M0 Foundation and spikes | Mostly done | Open items below |
| M1 Accounts and inventory | Engine, command line and desktop done on Linux | See "M1 in detail" below. The "CLI and UI" gate has evidence on Linux only; Windows and macOS are open |
| M2 Backup | Started early | The archive format is built and tested. Nothing fetches mail into it yet |
| M3 Restore and migration via archive | Not started | |
| M4 Resilience and reruns | Not started | |
| M5 Direct mode, full UI, OAuth | Not started | |
| M6 Release candidate | Not started | |

## What exists

| Part | State | Evidence (Linux x64 only) |
|---|---|---|
| `mailsave-core`: typed IDs, errors, clock, security profiles, account model | Built | Unit tests |
| `mailsave-core::persistence`, `credentials`, `accounts`: application database, credential stores, account service | Built | Unit and integration tests on a real SQLite file. The operating system's credential store ran against a headless GNOME Keyring on Linux only |
| `mailsave-core::tls`: Strict and Pinned on rustls, Legacy TLS on vendored OpenSSL 3.5, required STARTTLS | Built | In-process servers for TLS 1.0 to 1.3, old ciphers and every certificate problem. Linux. The first CI run failed some of these on macOS because of its 825-day rule; the tests and the certificate inspection were changed for it. This page records no macOS result since |
| `mailsave-core::imap`: read-only IMAP adapter | Built | Scripted fake server, a 33-case quirks corpus, and a local Dovecot 2.3.21 |
| `mailsave-core::connection`: the phase pipeline and the use cases (connection test, folder list, inventory, certificate inspection, Legacy TLS diagnostic) | Built | 37 tests with a fake network, the scripted server and the in-process TLS servers |
| `mailsave-core::archive`: the `mailarc` v1 format, durable writes, journal, rebuild, verify, export, writer lock | Built | 179 tests, including crash-boundary and hostile-archive tests |
| `mailsave-update`: release lookup, checksum and signature check, self-replace | Built | 23 tests. Never run against a real release |
| `mailsave` CLI: `accounts add, list, test, edit, remove, pin, diagnose`, `folders [--inventory]`, `update`, `--json`, exit codes | Built | The real program run against in-process servers and a local Dovecot; see [command-line.md](command-line.md) |
| `xtask`: changelog, version, release, licences, `latest.json` | Built | 42 tests. A release cut was rehearsed in a throwaway copy |
| Desktop shell: Tauri window, navigation, settings, themes, update policy | Built | Ran as a real window under Xvfb |
| Desktop accounts: Accounts screen, the account and folder commands, one data folder with the command line | Built | 44 Rust unit tests and 3 command tests against in-process servers (with a canary password); 109 UI tests on fixtures written from real engine output; the real window driven under Xvfb against a local Dovecot (below) |
| CI, release and rollback workflows, install scripts | CI runs on every push; release and rollback written | Release and rollback have **never run**. The new `mail-server` CI job (Dovecot and keyring tests) was written on 19 December 2026 and has not run on GitHub yet |
| IMAP client library choice | Decided | [ADR 0001](adr/0001-imap-client-library.md), from experiments against Dovecot 2.3.21 |
| TLS backends and security profiles | Decided | [ADR 0002](adr/0002-tls-backends-and-security-profiles.md), from about 50 connection cases on Linux |

Whole workspace on Linux, 19 December 2026: `cargo fmt`, `cargo clippy -D warnings` and all tests pass (700 passed, 12 ignored because they need a real server or keyring). Line coverage of the gated crates is 97.9%; UI line coverage is 98.4%.

## M1 in detail

What a person can do today, in the desktop app's Accounts screen and from the command line ([command-line.md](command-line.md)):

- Save, list, edit and remove accounts. Passwords go to the operating system's credential store, or are asked for each time.
- Test a connection phase by phase (DNS, TCP, TLS, greeting, capabilities, sign-in, folder listing) and be told the phase that failed, why, and what to do.
- Choose Legacy TLS or Plaintext for one account, after an explicit acknowledgement; pin a certificate after seeing it; be stopped when a pinned certificate changes.
- List folders and count the mail in each, read-only. The desktop shows progress per folder and can stop the count.

Rules that are tested, not only written down:

- One connection attempt per test, with the account's profile. Nothing weaker is tried (SEC-1). The Legacy TLS diagnostic runs only when asked and sends no credentials.
- Every session is read-only, and each use case checks the command audit afterwards (AC-4, IM-11).
- A canary password appears in no output, no error, no report and no file of the data folder.
- The IMAP library's protocol logging cannot reach a log: `tracing`'s TRACE level is compiled out, and a test fails if that changes.

Open in M1:

- [x] **Desktop app.** The Accounts screen adds, edits, tests and removes accounts, pins certificates, runs the Legacy TLS diagnostic and lists and counts folders, all through the engine. What ran in the real window, on Linux, against a local Dovecot 2.3.21 with synthetic mail: adding a Plaintext account through the form (with the acknowledgement step, and with the credential store unavailable because the test machine has no Secret Service, so the session-only way out), the connection test passing, a restart that lost the session-only password and asked for it, and Count messages over seven folders. Screenshots: `docs/images/m1-*.png`. Certificate pinning, the Legacy TLS suggestion and the diagnostic were exercised by the command tests and the UI tests, not in the real window.
- [x] **One data folder.** The desktop resolves its folder with `resolve_data_dir` (same `MAILSAVE_DATA_DIR`) and keeps its settings in the engine's `SettingsStore`. An older `settings.json` is imported once and kept as `settings.json.imported`. Seen working: the command line listed the account the window had added in the same folder.
- [x] **The use cases are tied to one thread.** Decided: each desktop command runs its engine work on a dedicated thread that opens its own database handle and, for connections, a current-thread runtime; the result comes back over a one-shot channel. See `src-tauri/src/engine.rs`.
- [ ] **The application lock.** The account and folder commands do not take it, because CLI-3 and DB-4 are about running jobs and there are none yet. The first job command must.
- [ ] **Microsoft 365.** An account can be saved; its connection test stops at sign-in and says that Microsoft sign-in arrives later (M5).
- [ ] **A13 is partly covered.** Invalid certificate and locked keyring have evidence. Quota, oversize, permission, expired OAuth and disk full belong to later milestones.
- [ ] **Windows and macOS.** Nothing of M1 has run there except what the first CI run covered (the TLS and account tests). The command-line tests and everything of the desktop half are new and unproven there: the real window, the operating system's credential store from the desktop, WebView2 and WKWebView rendering, and the engine thread per command.
- [ ] **The desktop with a real credential store.** The window was driven on a machine without a Secret Service, so only the "store unavailable, keep it for this session" path ran there. Saving into a real keyring from the desktop has not been seen.
- [ ] **The folder list is flat.** Folders are shown in the server's order, indented by depth, not grouped under their parents. A server that lists a child before its parent shows it out of place.
- [ ] **Ctrl-C during an inventory** is tested at the function that listens for it, not by interrupting the real program.
- [ ] **Memory of an inventory** is bounded by the largest folder, not by the batch: the adapter's `scan_folder` returns one folder's metadata at once. Fine for M1; A20 (100,000 messages) needs a streaming count.

## Open items for M0

- [x] Create the GitHub repository and push. CI runs on every push. Release and rollback are still unproven.
- [ ] Generate the updater signing key and put the public half in `src-tauri/tauri.conf.json` and `crates/mailsave-update/src/signature.rs` (steps in [developing.md](developing.md)). Until then nothing can be released and `mailsave update` refuses to install.
- [ ] First pre-release, then a second one that the first finds and installs (acceptance test A32).
- [ ] Run the test suite on Windows and macOS. macOS passed on the first CI run (19 Dec 2026). Windows found a real bug in the journal writer, now fixed; a full green Windows run is still to come. Everything added for M1 since then is untested on both.
- [ ] Prove the vendored OpenSSL build on Windows (static C runtime) and macOS (universal). The CI job is in `spikes/legacy-tls/ci/`.
- [ ] Spike 3, rewrite behaviour against Microsoft 365: needs a test mailbox and an Entra app registration.
- [x] Spike 4, keyring backends: [ADR 0003](adr/0003-credential-storage.md). Linux measured; Windows and macOS still to be run in CI.
- [ ] Add `cargo deny` beside `cargo audit` (spec SE-9).
- [x] Generate the TypeScript types from Rust instead of writing them by hand (spec section 12). `ts-rs` writes `ui/src/api/generated.ts`; a test fails when it is stale. The settings, update and About types moved too.
- [x] Pick one `rustls` crypto provider for the workspace: `ring`, chosen explicitly. rustls has since deprecated it; see the decisions below.

## Decisions waiting for the owner

- **Name checks.** UKIPO, EUIPO and domain checks for "MailSave" have not been done (N-3).
- **Is `\Recent` stored and compared?** Dovecot adds `\Recent` to every message in a read-only session; it is session state, not a property of the message, and IM-10 already says it is never sent to a destination. *Recommendation:* store it in the archive exactly as observed (the archive records what the server said), and ignore it whenever flags are compared, so that a rerun never sees a flag change that is only `\Recent` coming or going.
- **What do RL-5's 30 seconds mean?** "30 s auth and metadata" can be read as a limit on the whole command or on silence. The adapter currently treats it as the whole command for commands with one short answer, and as silence between two pieces for the two listings that grow with the mailbox (`LIST` and the UID list). *Recommendation:* make that the specification's wording. A total limit would cut off a very large listing that is arriving steadily; an idle limit on a single-answer command would let a stalled server hold a session for ever.
- **A server that does not confirm `[READ-ONLY]` on `EXAMINE`.** `EXAMINE` cannot change a mailbox whatever the server answers, so the folder is safe to read. The inventory report already carries `readOnlyConfirmed` per folder. *Recommendation:* carry on, and also record it as a quirk so that it appears in job reports. Refusing the folder would lose mail on old servers for no safety gain.
- **Which rustls crypto provider replaces `ring`?** rustls has deprecated the `ring` provider that [ADR 0002](adr/0002-tls-backends-and-security-profiles.md) chose. The upstream default, `aws-lc-rs`, needs extra build tools on Windows and changes the licence list. *Recommendation:* stay on `ring` until the Windows build of the legacy backend is proven in CI, then decide both at once.
- **OpenSSL 4.** `openssl-sys` 0.9.119 and later move the vendored build to OpenSSL 4 without saying so. The workspace pins the last releases that build OpenSSL 3.5 (ADR 0002). *Recommendation:* keep the pin; treat OpenSSL 4 as a new decision that needs the whole old-server matrix run again.
- **Exit code for a connection that needs a decision.** The command line returns 3 ("needs you") when a connection stops for something only the person can settle (a certificate to review, a security profile to choose, a password to enter) and 2 for every other failure. CLI-2 does not say which of the two a failed connection test is. *Recommendation:* keep it; it lets a script tell "try again later" from "ask a person".

Decided on 19 December 2026:

- **Diagnostic handshake.** Allowed only as an explicit "Diagnose" action. The connection test never tries weaker settings by itself.
- **macOS install script.** Keeps clearing the quarantine flag after its checksum check, as Task Rail's does.

## Acceptance tests

None of A01 to A34 has been run on all three platforms, and none that involves backup, restore or migration has been run at all. What has evidence today, all on Linux x64:

| Test | Evidence | Layer | Not covered |
|---|---|---|---|
| A01 Two accounts on one server | Passed against Dovecot 2.3.21 | IMAP adapter, and the real `mailsave` program | Desktop with two accounts on one server: not run |
| A13 Clear errors (subset) | Invalid certificate: passed. Locked or missing keyring: passed, the account falls back to asking each time and says why | Engine with fake and in-process servers; real program for certificates; headless GNOME Keyring for the store | Quota, oversize, permission, expired OAuth, disk full |
| A16 Hostile archives (part) | Passed | Archive tests | The rest of A16 |
| A17 Canary secrets (part) | A canary password is in no output, error, report or data-folder file, and in no tracing event; in no response, error or event of any desktop command | Engine, real program, desktop commands (below the window) | Logs and reports of jobs, which do not exist yet; the desktop's own log file was not searched for the canary |
| A22 Command audit (part) | Sessions sent only `CAPABILITY`, `LOGIN`, `AUTHENTICATE`, `NAMESPACE`, `LIST`, `EXAMINE`, `UID FETCH`, `LOGOUT`; checked from the client's audit and from the test server's side | Engine, real program, Dovecot | Destination rules, which have no code yet |
| A23 Corrupt and missing objects (part) | Passed | Archive tests | Restore |
| A25 TLS 1.0 only | Strict fails naming Legacy TLS after exactly one connection; after opting in the connection works and the report records the profile | Engine and real program against an in-process OpenSSL server | "Backup succeeds": there is no backup yet. A real old server product |
| A26 No encryption | Refused until Plaintext is chosen and acknowledged; then works, with the badge and the profile in the report | Real program against an in-process server and against Dovecot; desktop commands against an in-process server; the real window against Dovecot | "Backup succeeds" |
| A27 Self-signed and expired certificates | Fails, details shown, pinned, works; a different certificate stops the connection and asks again | Engine (self-signed and expired); real program (self-signed); desktop commands and UI tests (self-signed, changed) | The "swap" points the account at a second server instead of changing one server's certificate. Not driven in the real window |
| A29 CLI alone (part) | Exit codes, JSON shape, no secret in arguments or output, for the account and folder commands | Real program | Backup, verify, restore, migrate |
| A30 Quirks corpus (part) | 33 recorded cases handled as section 8.2 says | IMAP adapter | "One bad message never fails the job": there are no jobs yet |

M1's gate is "A01, A25 to A27, A13 subset, source audit". Each has evidence at the engine and command-line layers as listed, and the desktop now offers the same on Linux. The gate is not met in full until the tests have run on Windows and macOS.

## Platforms

| Platform | Built | Run |
|---|---|---|
| Linux x64 | Yes (debug, unbundled) | Yes |
| Windows x64 | No | No |
| macOS | No | No |
