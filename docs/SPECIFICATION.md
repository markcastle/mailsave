# MailSave: product and engineering specification

**Spec version:** 1.4 (agreed baseline, with M0 findings) · **Target:** v0.1.0 MVP · **Date:** 18 December 2026

**Status:** Agreed 18 December 2026. This is the source of truth for scope. `docs/STATUS.md` tracks what is actually built and tested.

**Name:** MailSave. Binary, package and repository name: `mailsave`. This document mostly says "the app".

**Licence:** MIT OR Apache-2.0 · **Tagline:** Your email. Your data. Your control.

**Product promise:** Backup · Restore · Migrate · Host (hosting is a later release).

## Changes from v1.0

v1.3 fixes the name, turns the open questions of v1.2 into decisions, and moves the repository layout to the one Task Rail and Keevoro use so their pipeline ports unchanged.

| # | Change | Why |
|---|---|---|
| C1 | Product name removed; on-disk format gets a brand-neutral name | "MailBack" is retired and "MailStore" is an existing email archiving brand. A rename must never touch the archive format. |
| C2 | Migration runs through a local archive by default; direct server-to-server copy is an option | A backup always exists before the destination is written. Both modes share one engine. |
| C3 | Connection security profiles: Strict, Pinned certificate, Legacy TLS, Plaintext | Maximum compatibility when reading from old servers, without a global "ignore errors" switch. |
| C4 | Verification levels, including "equivalent" for servers that rewrite messages | Exchange Online does not return the bytes it was given, so byte-exact verification can never pass there. v1.0 would have reported every Microsoft 365 message as unverified. |
| C5 | Thin CLI in v0.1 | Makes acceptance tests scriptable and gives a usable tool before the UI is complete. |
| C6 | One active job at a time, others queue | Removes cross-job locking and deadlock design from the MVP. |
| C7 | Flag sync on reruns for messages the app created | Read and flagged state otherwise drifts during a multi-day migration. |
| C8 | v0.1 commits to three tested platforms; the other three are best-effort builds | Honest scope. |
| C9 | Milestones reordered: backup, then restore, then migration | Follows C2 and matches the rule that no real mailbox is migrated without a verified backup. |
| C10 | Requirements carry IDs and MUST/SHOULD wording | Traceable to acceptance tests. |
| C11 | Signed auto-update, one-button release and rollback, one-line installers (section 14) | Reuses the pipeline already proven in Task Rail and Keevoro. Replaces v1.0's "no auto-updater". |
| C12 | macOS ships as one universal build | Covers Intel Macs at no extra packaging cost, as Keevoro does. |
| C13 | SHA-256 instead of BLAKE3 | Every OS can check it with built-in tools. Transfers are network bound, so hash speed is irrelevant. |
| C14 | `rusqlite` instead of SQLx | Simpler for an embedded database and exposes the SQLite backup API the archive needs. |
| C16 | M0 spike results folded in: IMAP library and TLS backends chosen (ADR 0001, 0002), verification target set per message, journal and schema-version rules made precise | Evidence from experiments against Dovecot and local legacy TLS servers on 18 Dec 2026. |
| C15 | Each backup run also writes a plain-text journal | An archive stays readable if `index.sqlite` is damaged, and is ready for object storage later. |

MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119.

## 1. Summary

The app is a free, open-source, local-first desktop tool for preserving and moving email. It connects to IMAP accounts, creates portable offline archives, restores archives to any IMAP account, and migrates mail between servers. A later optional embedded IMAP service exposes an archive to ordinary mail clients.

It is a dependable utility, not a mail client, SaaS platform or mail transfer agent. The engine is a Rust library with no UI dependency. A Tauri 2 shell with a React UI and a thin CLI sit on top of it. There is no account, subscription, licence key, hosted backend or telemetry, and no artificial limits on mailboxes or messages.

The proving scenario is moving several family mailboxes from a legacy SmarterMail server to independent IMAP providers and Microsoft 365, keeping a usable local backup. Migration never alters the old mailbox and never needs MX or DNS changes.

### Success criteria

- A non-technical user can add two accounts, test them, pick folders, preview a migration and start it without a terminal.
- An archive made on one machine can be opened, verified and restored on another with the original server offline.
- A finished migration can be rerun and copies only what is new.
- Disconnects, crashes, server rejections and uncertain uploads are recovered or reported. Nothing is hidden.
- The app reads from old servers that only offer obsolete TLS, broken certificates or no encryption, after an explicit per-account choice.
- The app never deletes source mail or marks it read, and never deletes or overwrites destination mail.
- Installable, smoke-tested builds exist for Windows x64, macOS and Linux x64.
- An installed copy finds, verifies and installs the next release by itself, and a bad release can be withdrawn with one button.

## 2. Naming

The product is **MailSave**. "MailStore" was ruled out because it is an established email archiving brand in the same category.

- **N-1** The product name MUST appear only in: window title, binary name, package metadata, app-data directory name, keyring service name and docs. One constant in the core, one in the desktop config.
- **N-2** The archive format MUST NOT contain the product name. The format id is `mailarc`, the directory suffix is `.mailarc` (section 10).
- **N-3** Before first public release: check UKIPO and EUIPO registers, the domain, and the crates.io and npm names. A quick web search found only an old Outlook add-in called MailSave and the similarly named MessageSave. No register or domain check has been done yet.

## 3. Scope

| Capability | v0.1 | Later |
|---|---|---|
| Desktop UI, saved IMAP accounts, connection test | Required | |
| Thin CLI over the same core | Required | Headless service, schedules: v0.4 |
| Password and app-password IMAP over TLS or STARTTLS | Required | |
| Legacy TLS, pinned certificates, plaintext (explicit, per account) | Required | |
| Microsoft 365 delegated OAuth2 | Required for the 0.1.0 release | |
| Backup to local archive, open, verify, restore | Required | |
| Migration via archive (default) | Required | |
| Direct migration without a retained archive | Required | |
| Folder selection, explicit folder mapping, plan and dry run | Required | |
| Persistent jobs, pause, cancel, resume, incremental rerun | Required | |
| Flag sync on rerun for app-created messages | Required | |
| One running job, a queue for the rest, transfer reports | Required | Parallel jobs |
| Signed auto-update, one-line install, release and rollback pipeline | Required | OS code signing, staged rollout |
| Gmail over generic IMAP with app password | Best effort, labels caveat | Gmail OAuth and label semantics: v0.2+ |
| Read-only local IMAP archive service | | v0.2 |
| Writable IMAP staging service | | v0.3 |
| Encrypted archives, S3 and R2 targets | | v0.5 |
| Full-text browsing, message preview | | Optional |
| SMTP, MX hosting, spam filtering, POP3, calendars, contacts, rules, aliases, mailbox creation | | Out of scope |

- **S-1** Future features MUST NOT be built to satisfy MVP tickets. Future compatibility shapes the archive data model only.

## 4. User journeys

### 4.1 Accounts

- **AC-1** A saved account has: internal UUID, display name, host, port, security profile (section 5), username, auth mode, and optional Microsoft tenant and client IDs. The email address is a label, not necessarily the login.
- **AC-2** Defaults: port 993 with implicit TLS, port 143 with required STARTTLS, profile Strict. Custom ports allowed.
- **AC-3** Connection test walks DNS, TCP, TLS, greeting, capabilities, authentication and folder listing, and reports the phase that failed with a plain-language remedy. When the failure is a TLS version, cipher or certificate problem it names the profile that would work. It MUST NOT switch profile itself.
- **AC-4** Connection test and folder inspection use read-only commands only.
- **AC-5** Credentials may be session-only. Session-only secrets are never persisted.
- **AC-6** Removing an account does not touch archives, destination mail or reports. Running jobs must be stopped first. Warn when paused jobs will need re-authentication.
- **AC-7** Several accounts on one host with different logins are supported. The same account and folder as both source and destination is refused. Host aliases are detected where possible; if identity is uncertain, ask.

### 4.2 Backup

1. Choose a source account, folders (or all selectable folders) and a new or existing archive.
2. The app inspects the folder tree, sizes, free disk space and server capabilities, and shows an estimate.
3. Backup is incremental by default. A rerun adds new occurrences, updates observed metadata and records messages that have vanished from the source without removing their archived bytes.
4. Confirm and run. Per-folder progress. Mail arriving after the inventory was captured belongs to the next run.
5. Verify object hashes and inventory completeness. A partial archive stays usable and is labelled incomplete.

### 4.3 Restore

1. Choose an archive and the archived account and folders. No source connection needed.
2. The app checks format version and integrity. Newer unsupported formats are refused; corrupt objects are reported and excluded.
3. Choose a destination account and map folders: original names, existing folders, or under a new root such as `Restored Mail`.
4. Preview matches and additions, then run. Nothing at the destination is deleted or overwritten.
5. Verify. By default every preserved occurrence is restored, including ones no longer on the source, with a filter for "present at last backup". The UI explains that an archive is not a point-in-time snapshot of every flag change.

### 4.4 Migration

1. Choose source and destination accounts, test both, select folders.
2. Choose the mode:
   - **Via archive (default).** Back up to an archive, verify it, then restore from it. The archive is kept. Needs free disk roughly equal to the mailbox size.
   - **Direct.** Messages pass through a bounded local spool and are removed once safely delivered. No archive is kept. Offered with a note that no backup results.
3. Preview folder mapping (pre-filled from special-use folders, see IM-12), counts and bytes, existing destination content, conflicts, limits, and the verification level the destination can achieve.
4. Confirm and run. Missing destination folders are created only during execution.
5. Verify, export a report, and rerun later for a final incremental pass. A rerun copies new mail and syncs flags (section 9.6).

- **MG-1** The app MUST NOT promise zero downtime or perform DNS or MX changes.
- **MG-2** Both modes MUST produce the same destination result for the same inputs (test A31).

### 4.5 Jobs and reports

- **J-1** One job runs at a time. Further jobs queue in start order and can be reordered or removed while queued.
- **J-2** A job can be paused at a safe boundary, resumed, or cancelled. Cancel does not roll back copies already made.
- **J-3** Closing the window asks whether to keep running or pause and quit. No background processing after exit in v0.1.
- **J-4** After a restart, interrupted jobs are shown as recoverable. They never resume on their own.
- **J-5** Every job has an exportable report (JSON and CSV) plus a sanitised diagnostic bundle.

## 5. Connection security profiles

The goal is to read from any server that still answers, while keeping the weakening visible, per account, and never automatic.

| Profile | Transport | Certificate check | Use |
|---|---|---|---|
| Strict (default) | TLS 1.2 or 1.3 | Chain and host name against OS trust store | Everything modern. Mandatory for OAuth. |
| Pinned certificate | As Strict or Legacy TLS | The exact certificate the user accepted (SHA-256 fingerprint) | Self-signed, expired, wrong host name, private CA |
| Legacy TLS | TLS 1.0 or 1.1, obsolete cipher suites, small DH groups, legacy renegotiation | Chain and host name, or pinned | Old servers that cannot do TLS 1.2 |
| Plaintext | None | None | Servers with no working encryption |

- **SEC-1** Profile is set per account by the user. The app MUST NOT downgrade automatically, on first contact or mid-job. A server that stops meeting its profile fails the connection.
- **SEC-2** Strict uses `rustls`. Legacy TLS uses a separate backend (proposed: statically linked OpenSSL, minimum version TLS 1.0, security level 0), isolated in one module and only loaded for accounts with that profile. Confirmed by spike in M0.
- **SEC-3** SSLv2 and SSLv3 are not supported. Current TLS libraries no longer ship them. Document a local `stunnel` bridge plus the Plaintext profile to `localhost` as the workaround.
- **SEC-4** Pinning: on a failed certificate check the app shows subject, issuer, validity dates, SHA-256 fingerprint and the reason the check failed. Accepting stores the fingerprint against the account. A different certificate later stops the connection and asks again. There is no "accept any certificate" setting.
- **SEC-5** Selecting Legacy TLS or Plaintext needs a separate acknowledgement that states what is exposed (password and all mail on Plaintext). The account shows a permanent badge, and job plans and reports record the profile used.
- **SEC-6** After a Plaintext or Legacy TLS transfer the report recommends changing that account's password.
- **SEC-7** Weak profiles are intended for sources. They are allowed on a destination with an extra warning, since new mail would then be uploaded over the weak link.
- **SEC-8** Auth mechanisms: `LOGIN`, `AUTHENTICATE PLAIN`, `XOAUTH2`. SHOULD support `CRAM-MD5` because it avoids sending the password on a Plaintext link. A server advertising `LOGINDISABLED` is reported as such.
- **SEC-9** STARTTLS is always "required": if the server does not offer it or the upgrade fails, the connection fails. There is no opportunistic mode.

## 6. User interface

### 6.1 Desktop

Calm, modern utility. Light, dark and system themes, keyboard navigation, labelled controls, visible focus, accessible contrast, readable tables. System file pickers, system browser for OAuth. No marketing pages, no sign-in wall, no destructive controls.

| Screen | Content and actions |
|---|---|
| Dashboard | Backup, Migrate, Restore; recent jobs; account and archive summary; failure banners. Empty state leads to account setup. |
| Accounts | List, add, edit, test, remove; security profile badge; last test; auth renewal. Password fields are write-only. |
| Archives | Create or open; archived account tree, last run, size, completeness; verify; restore; reveal in file manager. No message viewer. |
| Transfer wizard | Mode, source, destination, folder tree with checkboxes, mapping preview, conflict warnings, limits, review. Back keeps choices. |
| Jobs | Running, queued and past jobs; status, per-folder counts, bytes, rate, ETA when meaningful; pause, resume, cancel, retry. |
| Job detail | Plan, progress, warnings, failures, uncertain items, verification levels; export report and diagnostics. |
| Settings | Default archive directory, theme, connections per server, timeouts and retries, diagnostic logging, updates (check now, install automatically, check at all), version, licence, docs. |

- **UI-1** Progress uses real message counts and bytes. Totals that can change are labelled as estimates.
- **UI-2** These counts are shown separately: discovered, copied, already present, verified (by level), unverified, failed, vanished, pending.
- **UI-3** Throughput is a moving average. No ETA until it is meaningful.
- **UI-4** An acknowledged but unchecked write is never shown as verified.

### 6.2 CLI

A thin front end over the same core and the same job database. It adds no logic.

```text
mailsave accounts add|list|test|remove
mailsave folders <account>
mailsave backup  <account> --archive <dir> [--folder ...] [--dry-run] [--max-message-size ...]
mailsave verify  <archive> [--rebuild-index]
mailsave archives list|show <archive>
mailsave restore <archive> --to <account> [--map ...] [--dry-run]
mailsave migrate <src> <dst> [--direct] [--map ...] [--dry-run]
mailsave jobs list|show|pause|resume|cancel|retry
mailsave report <job> --format json|csv
mailsave update
```

- **CLI-1** Secrets come from the OS keyring or an interactive prompt or stdin. Never from arguments or environment variables.
- **CLI-2** `--json` output on every command, stable exit codes (0 success, 1 completed with warnings, 2 failed, 3 needs attention).
- **CLI-3** CLI and desktop share the application lock: only one of them runs jobs at a time.

## 7. Architecture and technology

A modular monolith with ports and adapters only at real I/O boundaries. The core never imports Tauri or React. Business rules, retries, checkpoints, mapping and verification live in Rust. Front ends call typed commands and render snapshots and events. No local HTTP backend, microservices, broker or remote database.

```mermaid
flowchart TD
  UI[React + TypeScript UI] --> IPC[Tauri commands and events]
  CLI[CLI] --> CORE
  IPC --> CORE[Core library]
  CORE --> JOB[Job runner]
  JOB --> SRC{{Source}}
  JOB --> SINK{{Sink}}
  SRC --> IMAPS[IMAP client]
  SRC --> ARCH[Archive repository]
  SINK --> IMAPD[IMAP client]
  SINK --> ARCH
  JOB --> STATE[(Application SQLite)]
  ARCH --> DISK[(index.sqlite + .eml objects)]
  IMAPS --> TLS[TLS: strict or legacy backend]
  IMAPD --> TLS
  CORE --> KEY[OS credential store]
  FUTURE[Future embedded IMAP server] -. same archive API .-> ARCH
```

Every operation is one source feeding one sink:

| Operation | Source | Sink |
|---|---|---|
| Backup | IMAP | Archive |
| Restore | Archive | IMAP |
| Migration via archive | Backup, then restore | |
| Direct migration | IMAP | IMAP, through a bounded spool |

| Concern | Selection |
|---|---|
| Engine | Stable Rust, edition 2024, Tokio |
| Desktop | Tauri 2, React, TypeScript strict, Vite, Tailwind, shadcn/ui |
| CLI | `clap`, same workspace |
| IMAP client | `imap-next` on `imap-codec`, exact version pins, driven by our own loop behind a narrow adapter ([ADR 0001](adr/0001-imap-client-library.md)). `async-imap` was rejected: it drops the session on malformed responses and cannot cap a literal. |
| TLS | `rustls` with `rustls-platform-verifier`; vendored OpenSSL 3.5 LTS for the Legacy TLS profile only, behind a `legacy-tls` feature. One trust decision serves both backends ([ADR 0002](adr/0002-tls-backends-and-security-profiles.md)). |
| Database | SQLite via `rusqlite`, real migrations, foreign keys |
| Hash, IDs | SHA-256, UUIDs |
| MIME | Raw bytes preserved. `mail-parser` only for header hints and the equivalence signature |
| OAuth | `oauth2` crate, system browser, PKCE |
| Credentials | `keyring` |
| Diagnostics | `tracing`, `thiserror`, secret redaction, no network telemetry |
| Tests | Rust unit and integration tests, Vitest, React Testing Library, desktop smoke tests |
| CI | GitHub Actions |

- **AR-1** Exact dependency versions are pinned and reviewed. `Cargo.lock`, the frontend lockfile and `rust-toolchain.toml` are committed.
- **AR-2** Crate APIs MUST be verified against current docs, not assumed.
- **AR-3** Traits exist only for: mailbox client, archive repository, credential store, clock. No abstraction for its own sake.
- **AR-4** Typed IDs, exhaustive state enums, `Result` with typed errors, small pure functions for mapping and reconciliation.

### M0 spikes (each ends in a short ADR)

1. **IMAP library.** Can it return `APPENDUID`? (`async-imap`'s documented `append` returns no UID.) Does it tolerate malformed responses from old servers? Can it stream or bound large literals? Does it run over both TLS backends? The same library family serving the v0.2 server is a plus, not a requirement.
2. **Legacy TLS backend.** Prove TLS 1.0 and 1.1 handshakes with old cipher suites on all three primary platforms from one build.
3. **Rewrite behaviour.** Append known messages to Dovecot and to a Microsoft 365 test mailbox, fetch them back, and record what changed. This defines the equivalence signature (section 9.4).
4. **Keyring** backends on the three primary platforms, including a locked or missing Linux Secret Service.
5. **Folder names.** Modified UTF-7 and UTF-8 round trips, and raw 8-bit names from old servers.

### Repository layout

The same shape as Task Rail and Keevoro, so their CI, release and installer tooling ports without path changes.

```text
mailsave/
  Cargo.toml  Cargo.lock  rust-toolchain.toml  rustfmt.toml
  package.json  package-lock.json  vite.config.ts  tsconfig.json
  crates/
    mailsave-core/     accounts, auth, imap, tls, archive, transfer, jobs, persistence, security
    mailsave-cli/      the `mailsave` binary
    mailsave-update/   release lookup, version compare, checksum and signature check
    xtask/             changelog, version, release, licence check
  src-tauri/           desktop shell: commands, events, updater, capabilities
  ui/                  React + TypeScript
  tests/fixtures/      synthetic messages, test server configs, quirks corpus
  scripts/build-installer.sh
  install.ps1  install.sh
  docs/                SPECIFICATION.md STATUS.md ARCHIVE_FORMAT.md COMPATIBILITY.md developing.md adr/
  .github/workflows/   ci.yml release.yml rollback.yml
  CHANGELOG.md  AGENTS.md  README.md  SECURITY.md  LICENSE-MIT  LICENSE-APACHE
```

The core starts as one crate with modules. A module becomes its own crate only when a second consumer needs it without the rest.

## 8. IMAP behaviour

### 8.1 Session rules

- **IM-1** Read `CAPABILITY` after connect and after authentication. Use only advertised extensions. Target IMAP4rev1; test IMAP4rev2 rather than claim it.
- **IM-2** Source access uses `EXAMINE`, UID commands and `BODY.PEEK[]`. Sequence numbers are never stored as identity.
- **IM-3** A source identity is account + folder + UIDVALIDITY + UID. A UIDVALIDITY change invalidates earlier UID mappings and triggers a rescan and content reconciliation.
- **IM-4** Record folder hierarchy, delimiter, selectable status, special-use attributes and the exact wire name. Decode modified UTF-7 and negotiated UTF-8.
- **IM-5** All command parameters are encoded by the adapter. CR, LF and NUL in parameters are rejected. No string interpolation into commands.
- **IM-6** `INBOX` is case-insensitive. No other folder is assumed to be.
- **IM-7** Hierarchies that the destination cannot represent are never flattened silently. The user maps them or the plan reports a conflict.
- **IM-8** Non-selectable parents are not fetched. Two source folders are never merged into one destination folder without explicit consent.
- **IM-9** Messages are transferred as the exact bytes received. Never parsed and regenerated.
- **IM-10** New destination messages get the source's `\Seen`, `\Answered`, `\Flagged`, `\Draft` and supported keywords, and the original internal date. `\Recent` is never sent. `\Deleted` is not sent by default. The archive keeps the original flags regardless; anything not applied is reported.
- **IM-11** Source: no `STORE` (except the opt-in in LG-8), `EXPUNGE`, `DELETE`, `MOVE`, `COPY`, or `CLOSE` on a read-write mailbox. Destination: no delete or expunge, ever.
- **IM-12** Folder mapping is pre-filled by special-use role (Sent, Drafts, Trash, Junk, Archive), so that for example `Sent` maps to Microsoft 365's `Sent Items`. It is a suggestion the user reviews, and it is persisted with the plan.
- **IM-13** Size, quota and rate limits are respected and reported (`APPENDLIMIT`, `QUOTA`, throttling responses). No message is dropped or truncated silently.
- **IM-14** Long operations send `NOOP` on idle sessions to keep them alive.

### 8.2 Old and misbehaving servers

Old servers are a primary use case. The reader has to be tolerant; the writer stays strict.

- **LG-1** Missing extensions are normal: no `UIDPLUS`, `NAMESPACE`, `SPECIAL-USE`, `LITERAL+`, `ID` or `QUOTA`. Each has a defined fallback. Role detection falls back to `XLIST` and then to well-known names, as suggestions only.
- **LG-2** One malformed response fails that message or folder with a recorded error. It MUST NOT fail the whole job, and the job continues with the rest.
- **LG-3** Message bytes are opaque: bare LF, NUL bytes, 8-bit headers, missing final newline and over-long lines are preserved exactly.
- **LG-4** A wrong `RFC822.SIZE` is tolerated. The fetched byte count is authoritative and the mismatch is recorded.
- **LG-5** A missing or invalid `INTERNALDATE` falls back to the `Date` header, then to fetch time. The substitution is recorded on the message. Internal dates are stored as UTC instants; the server's original zone offset is not kept.
- **LG-6** Folder names that are not valid modified UTF-7 keep their wire bytes for source access. The display name is a lossy decode and the user confirms the destination name.
- **LG-7** If UIDVALIDITY changes on every session, the app says so, falls back to content identity for that folder, and warns that reruns will rescan it in full.
- **LG-8** On the first message of each source folder the app compares flags before and after the fetch. If the server set `\Seen` despite `PEEK`, the job stops for that account and reports it. The user may then opt in, per job and off by default, to "put the unread state back": the app clears `\Seen` on exactly the messages it fetched that were unread before. This is the only source write the app can ever make, and the report lists every message it was applied to.
- **LG-9** Opt-in diagnostic logging can capture a protocol transcript with credentials and message literals removed.
- **LG-10** `tests/fixtures` holds a quirks corpus of recorded odd responses. Every interoperability bug adds a case.

### 8.3 Authentication

**Password and app password.** Allowed on any profile, with the warnings in section 5.

**Microsoft 365.**

- **MS-1** Delegated OAuth2, public client, system browser, authorisation code with PKCE and state check, loopback redirect. Device code flow MAY be added as an alternative.
- **MS-2** Scopes `https://outlook.office.com/IMAP.AccessAsUser.All` and `offline_access`. Authenticate with `XOAUTH2`. No embedded client secret, no Graph tokens for IMAP, no basic auth fallback.
- **MS-3** Refresh tokens live in the credential store, access tokens in memory. Refresh before expiry, one refresh at a time per account.
- **MS-4** Clear errors for: consent refused, admin consent required, IMAP disabled on the mailbox, Conditional Access, revoked or expired token, MFA.
- **MS-5** Tenant and client ID are configurable (bring your own Entra app registration). This is the supported route until the project has its own registered and publisher-verified app; many tenants block user consent to unverified apps. The README carries a step-by-step registration guide.
- **MS-6** Exchange Online throttles IMAP. Throttling responses reduce concurrency and back off; they are not failures.

**Gmail.** Generic IMAP with an app password. Labels make one message appear in several folders and `[Gmail]/All Mail` holds everything. Observed membership is preserved and duplicates are stored once, but restoring to another provider recreates each folder copy. Backup includes `All Mail` by default, because mail with no label exists nowhere else. Restore and migration leave it unticked by default, with a warning that unlabelled mail is then not transferred. No Gmail-native equivalence is claimed.

## 9. Transfer engine

### 9.1 Planning

- **PL-1** A plan is persisted with: plan ID, account identity snapshots (no secrets), security profiles, folder selection, explicit mapping, captured inventory, policies, limits, creation time.
- **PL-2** A dry run sends no `CREATE`, `APPEND` or `STORE`.
- **PL-3** Plan counts are estimates from the captured inventory. Duplicate counts based on headers only are labelled as such.
- **PL-5** Default selection: backup takes every selectable folder, including Trash and Junk, and keeps `\Deleted` messages. Migration and restore leave Trash and Junk unticked and skip `\Deleted` messages unless the user includes them.
- **PL-4** Execution re-checks account identity, capabilities, UIDVALIDITY and plan age. Changes that break the plan's assumptions need a replan. An edited account never silently redirects a job to another mailbox.

### 9.2 Three identities

- **Source occurrence:** account, folder, epoch (UIDVALIDITY), UID, or the archive equivalent.
- **Content identity:** hash of the exact bytes.
- **Destination occurrence:** account, folder, epoch, UID, assigned by the destination server.

- **ID-1** These MUST NOT be conflated. Message-ID, Date, size and subject are hints, never keys.
- **ID-2** The same email may legitimately exist several times. Each source occurrence claims at most one destination occurrence, and each destination occurrence is claimed at most once per source-to-destination relationship.

### 9.3 Matching against an existing destination

- **MT-1** Find candidates with cheap metadata (size, Message-ID, date), then confirm by fetching the candidate and comparing at the best level the destination supports (section 9.4). Fall back to exhaustive comparison when hints are missing.
- **MT-2** Candidates are assigned in a stable order, preferring matching internal date and flags.
- **MT-3** Multiplicity is preserved: three identical source occurrences and two matching destination occurrences mean one new append.
- **MT-4** A match on Message-ID alone never skips a message. Uncertain candidates are shown for the user to copy anyway or leave.
- **MT-5** Matched existing messages are labelled as such and are never modified. Metadata differences are reported.
- **MT-6** If the destination UIDVALIDITY changes, earlier claims are void and the folder is reconciled by content before any further write.
- **MT-7** On a rerun, a mapped destination message that has disappeared is shown in the plan as a planned re-copy.

### 9.4 Verification levels

Some servers store what they are given. Others, notably Exchange Online, convert mail to an internal form and regenerate it on fetch, so the bytes and the size differ even though the message is intact. Verification therefore has levels, and the app reports the level reached, never a bare "verified".

| Level | Evidence |
|---|---|
| V0 none | Nothing checked |
| V1 acknowledged | Server accepted the `APPEND`; `APPENDUID` recorded where available |
| V2 metadata | The message exists at the recorded UID with the expected internal date and flags |
| V3 equivalent | Fetched back; the equivalence signature matches |
| V4 exact | Fetched back; the bytes hash identically |

- **VF-1** Archives are always verified at V4 against their object hashes.
- **VF-2** For a destination, the app learns whether the server is byte-preserving from the first verified messages of the job and records it. Default target: V4 on byte-preserving servers, V3 otherwise. The user may choose a faster V2 run, which is labelled as reduced.
- **VF-6** The target is decided per message, not only per server. Dovecot, which keeps ordinary messages byte for byte, was seen to change bare LF to CRLF and NUL to `0x80` on upload. A message that comes back different on an otherwise byte-preserving server is checked at V3 and reported as such, never as a failure by itself.
- **VF-3** The equivalence signature is versioned and documented. Proposed v1: Message-ID, Date, From, To, Cc and Subject after unfolding and whitespace normalisation, plus the count and the decoded-content hash of each attachment part. Final definition comes from spike 3. A signature match is reported as "equivalent (signature v1)", never as exact.
- **VF-4** Content is never normalised for storage. The signature is computed alongside, on a copy.
- **VF-5** "Fully verified" is claimed only when every in-scope occurrence reached the target level, required metadata was preserved and nothing is unresolved.

### 9.5 Safe APPEND

1. Have the bytes, hash, metadata and target folder. Persist an intent first: source occurrence, target epoch, attempt ID, and the destination's highest UID or candidate set before the attempt.
2. One writer per destination folder. Send `APPEND` once with flags and internal date.
3. Tagged OK: persist the acknowledgement and `APPENDUID` if given, claim the occurrence, then verify. Without `APPENDUID`, list UIDs above the recorded boundary and reconcile.
4. Definite rejection: record the server text. Retry only errors classed as transient and known not to have applied. Quota, size, permission and auth errors need the user.
5. Unknown outcome (drop, timeout, crash after sending): state `needs_reconciliation`. On reconnect compare the folder before and after, excluding claimed occurrences. One unclaimed new matching message is adopted. None means retry. Anything else pauses the item for the user.
6. Persist the result and mapping before progress advances.

- **AP-1** No blind retry of an `APPEND` whose outcome is unknown.
- **AP-2** The app MUST NOT claim exactly-once delivery. Other clients can write to the destination and cannot be locked out; reports say when provenance is uncertain.
- **AP-3** With valid `APPENDUID` and mapping, the destination is not rescanned after each upload.

### 9.6 Reruns and flag sync

- **RR-1** A job works from a captured inventory: epoch plus the set of UIDs per folder. Sparse UIDs and empty folders are handled. A high-water UID is never taken as proof that earlier messages were copied.
- **RR-2** A source message deleted after capture is `source_vanished` and reported. A later arrival belongs to the next run.
- **RR-3** Source deletions never propagate to archives or destinations.
- **FS-1** On a rerun, for destination messages the app itself created and whose mapping is still valid, `\Seen`, `\Answered`, `\Flagged`, `\Draft` and keywords are updated to match the source. On by default for migration reruns, switchable in the plan, and counted in the preview.
- **FS-2** The app stores the flags it last set. If the destination's flags have since been changed by someone else, that message is skipped and reported.
- **FS-3** Flag sync never touches `matched_existing` messages, never sets or clears `\Deleted`, and never writes to the source.

### 9.7 Direct migration spool

- **SP-1** The spool is a bounded, app-managed directory on local disk. Free space is checked before and during the job.
- **SP-2** A spooled message is removed only after its item reaches a durable final state. Payloads of unresolved items are kept.

## 10. Archive format `mailarc` version 1

A directory, not a container. Each message is an ordinary `.eml` file holding exactly the bytes fetched. Folder membership, dates and flags are in a documented SQLite index. File paths come from hashes, never from subjects or folder names. No compression or encryption in v1; the app says clearly that the archive is sensitive plaintext and recommends an encrypted volume.

```text
Family.mailarc/
  manifest.json
  index.sqlite
  objects/
    ab/
      ab…(64 lowercase hex).eml
  journal/
    <run-id>.jsonl
  .tmp/
```

`manifest.json`: `format: "mailarc"`, `format_version: 1`, archive UUID, UTC creation time, `hash_algorithm: "sha-256"`, `object_layout: "objects/{first2}/{hash}.eml"`. No credentials.

- **AF-1** `index.sqlite` is authoritative for mutable state. The archive is fully interpretable without the application database.
- **AF-2** A newer manifest `format_version` is a breaking change: opened read-only at most (and only if the hash algorithm and object layout are unchanged), with an upgrade notice, never written. A higher index `user_version` under the same format version is additive (RP-7): accepted and left alone.
- **AF-3** All object paths are relative and validated. The archive can be moved between machines and operating systems.
- **AF-4** `ARCHIVE_FORMAT.md` ships with every release.

### Index schema (logical)

| Table | Fields and invariants |
|---|---|
| archive_meta | archive UUID, schema version, created_at; single row |
| archived_accounts | id, label, source endpoint identity, created_at; no secrets |
| folders | id, account id, wire name (bytes), display name, delimiter, attributes, special-use role, local_uidvalidity, next_local_uid |
| objects | hash (PK, 64 lowercase hex), byte_length, created_at; immutable |
| messages | id, folder id, object hash, local_uid, source epoch and UID, internal date and how it was derived, flags and keywords, Message-ID hint, first_seen_at, last_seen_at, source_presence; unique (folder, local_uid) |
| source_observations | source epoch + UID (unique), message id, observed_at |
| backup_runs | id, account id, times, scope, status, inventory_complete, counts, warnings, security profile used |
| backup_run_folders | run id, folder id, captured epoch, UID coverage, status, counts |

- **AF-5** One `messages` row per occurrence. Object deduplication never merges two occurrences, whether in one folder or across folders. Deduplication is within one archive only.
- **AF-6** Local UIDs are positive, increase per folder, are never reused and survive reopen. Local UIDVALIDITY is independent of the source's. UID exhaustion is guarded; no silent wrap. This is cheap groundwork for the future IMAP service.

### Durable writes

1. Fetch to a temporary file under `.tmp/` on the same volume, hashing as it is written.
2. Flush and sync, then publish atomically to the object path without overwriting. An existing object with that hash is validated before reuse.
3. In one index transaction: object row, message row, source observation, checkpoint. Never before the object is durable.
4. A crash between 2 and 3 leaves an orphan object. It is detected, reported and reused on retry. Nothing is deleted automatically in v0.1.

- **AF-7** One writer process per archive (lock file), busy timeout, foreign keys on, durable journal settings.
- **AF-8** Closing an archive checkpoints it so the directory can be copied as plain files. The docs say to copy only a closed archive. Network shares and cloud-sync folders are untested and the app warns about them.
- **AF-9** Opened archives are untrusted input: path traversal, symlinks and reparse points, absolute paths, schema tricks and oversize metadata are rejected. No SQLite extensions are loaded.
- **AF-10** A referenced object that is missing or fails its hash makes verification fail for that message. The app never repairs or overwrites silently.
- **AF-12** Every backup run also appends a journal, `journal/<run-id>.jsonl`, holding every change made to the index, as typed lines (`run_begin`, `folder`, `scan_begin`, `message`, `flags`, `scan_end`, `run_end`; `docs/ARCHIVE_FORMAT.md` is normative). A line is written and synced before the matching index commit, so a rebuild can never miss a committed message. The journal is append-only and never read in normal operation. `mailsave verify --rebuild-index` can rebuild `index.sqlite` from the journals and objects.
- **AF-11** Only a completed folder scan may mark messages absent. A failed scan or an epoch change must not mark everything deleted. After an epoch change, messages are re-bound one-to-one by content; nothing is dropped. Occurrences with identical bytes are interchangeable, so no guess is involved.

## 11. Jobs, persistence and resilience

### Job states

`draft → planning → ready → queued → running → verifying → completed | completed_with_warnings | failed`

Also: `pausing → paused`, `cancelling → cancelled`, `interrupted`, `awaiting_credentials`, `needs_attention`.

- **JB-1** Only the runner changes persisted state, through validated transitions.
- **JB-2** Resume re-checks accounts and epochs first.
- **JB-3** `completed_with_warnings` covers skips, failures, vanished messages, reduced verification and metadata the destination could not hold. Any unresolved uncertain item keeps the job in `needs_attention`.

### Item states

| State | Meaning |
|---|---|
| pending, fetching, prepared | No remote write yet. Safe to retry. |
| stored | Durable in an archive |
| append_intent | Intent recorded; outcome unknown after a crash |
| acknowledged | Server accepted; verification pending |
| needs_reconciliation | The write may have happened. No blind retry. |
| matched_existing | Assigned to a message that was already there |
| done | Final, with its verification level (V0 to V4) recorded separately |
| failed, source_vanished, skipped_by_user | Final, with reason |

Attempt counts, flag and date discrepancies and errors are recorded per item.

### Application database

In the platform app-data directory, separate from any archive.

| Table | Purpose |
|---|---|
| accounts | UUID, endpoint, security profile, pinned fingerprint, auth fields, label, secret reference, last test |
| archive_locations | archive UUID, path, label, last opened |
| jobs | id, kind, plan, account snapshots, policies, state, queue position, times, summary |
| job_folders | mapping, source and destination epochs, inventory coverage, counts |
| job_items | source occurrence, hash, size, state, flags, date, verification level, error code, spool reference |
| transfer_mappings | source identity + target account and folder → target epoch and UID, hash, origin (created or matched), last flags set, last verified; unique against double claims |
| attempts | attempt id, item, operation, pre-append evidence, outcome, timings, diagnostic code |
| job_events | bounded, sanitised timeline |
| settings | typed configuration, schema version |

- **DB-1** State needed for restart is committed before any success event is emitted.
- **DB-2** On startup, jobs that were active become `interrupted` and open APPEND intents become `needs_reconciliation`.
- **DB-3** Archive transactions are authoritative. Job counters are reconciled from them, not the other way round.
- **DB-4** One application lock covers desktop and CLI.
- **DB-5** A database that fails to open is an error. The app never substitutes an empty one. Disk full and corruption stop the affected work safely.
- **DB-6** Retention may prune old diagnostics, never checkpoints needed for resume.

### Concurrency, limits and retries

- **RL-1** One running job. Default two connections per server endpoint, configurable within tested limits. One writer per destination folder. Source and destination on the same host each get their own allowance.
- **RL-2** Bounded channels and backpressure between fetch, store and upload. No task per message.
- **RL-3** Metadata in UID batches (default 100). One whole message at a time per worker.
- **RL-4** Per-message ceiling 64 MiB and total in-flight payload 128 MiB by default, both configurable. A message over the limit fails visibly with its size. Arbitrary sizes are not claimed. The chosen IMAP library buffers whole messages (measured: about 2x the message size on fetch and 3x on upload), so the budget is counted in those multiples until streaming is available.
- **RL-5** Timeouts: 15 s connect, 30 s auth and metadata, 120 s idle during body transfer (idle, not total). Configurable.
- **RL-6** Reads and transient failures retry up to three times with exponential backoff and jitter. Throttling lowers concurrency. Uncertain writes never auto-retry.
- **RL-7** Errors are classified: auth, certificate, TLS version, quota, permission, protocol, throttling, network.
- **RL-8** UI events are coalesced to about 4 per second per job. Final and user-action events are immediate. The UI refetches state after a gap.

## 12. Desktop command contract

Typed DTOs, camelCase JSON, stable enum strings, versioned report formats, TypeScript types generated from Rust. Every request is validated in Rust. Tauri capabilities allow only these commands and the native file picker: no arbitrary file access, shell or remote navigation.

| Commands | Purpose |
|---|---|
| list_accounts, save_account, remove_account | Account DTOs without secrets; secrets go in through a separate write-only call |
| set_account_password | The write-only secret call: stores a password where the account keeps it (M1 addition) |
| list_security_profiles | The profiles the account form offers, with the engine's own exposure statement for the SEC-5 acknowledgement (M1 addition) |
| test_account, list_folders | Connection result, capabilities, folder tree; `list_folders` also takes the inventory |
| cancel_inventory | Stops a running inventory after the folder being counted (M1 addition) |
| inspect_certificate, pin_certificate | Show a failing certificate; store the user's acceptance |
| diagnose_account | The opt-in Legacy TLS diagnostic, only on an explicit Diagnose action (M1 addition) |
| begin_oauth, cancel_oauth | Flow status; browser opens externally |
| create_archive, open_archive, list_archives, inspect_archive, verify_archive | Archive summaries and verification jobs |
| plan_transfer, get_plan, start_job | Plan, then a durable job |
| plan_backup, start_backup | The backup's plan (the dry run) and its job. The plan stays in Rust; the window sends back only its ID, so the job runs exactly the plan the person read (M2 addition, the backup form of plan_transfer and start_job) |
| plan_restore, start_restore, get_restore_report | A restore's plan (the dry run), its job and its report, in the manner of plan_backup and start_backup. A plan whose folders collide is refused at start (M5 addition) |
| plan_migration, run_migration | A migration's preview, and the backup and restore jobs it consists of, through an archive or directly. The command answers when the whole migration has ended (M5 addition) |
| stop_job_now | For a job this window runs: stop without waiting for the message in flight (M2 addition) |
| choose_folder | Opens the system folder picker from Rust and returns the chosen path (M2 addition) |
| list_jobs, get_job, get_job_items | Paged snapshots |
| pause_job, resume_job, cancel_job, retry_items, reorder_queue | Accepted transition or typed error |
| resolve_item | The user's decision on an uncertain item |
| export_report, export_eml | To a chosen folder; never overwrites |
| check_update, install_update | Update status; install now or when the running job reaches a safe stop |
| open_release_notes | Opens the release page for a validated version in the system browser; the page itself has no permission to open links |
| get_settings, update_settings | Validated settings |

Events: `job_state_changed`, `job_progress`, `job_warning`, `job_finished`, `auth_state_changed`, `update_available`, `inventory_progress` (M1 addition: one folder of a running inventory, by operation ID) `verify_progress` (M2 addition: messages checked of an archive verification, by operation ID), `restore_progress` (M5 addition: the counts of a running restore) and `migration_step` (M5 addition: the step of a running migration and the job of that step, by operation ID). Each carries an ID and an increasing revision. Events are hints; snapshots are authoritative. No message content, secrets or transcripts in events. Errors carry: code, user message, retryable, suggested action, correlation ID.

## 13. Security and privacy

The app handles private mail and possibly hostile servers and archives. It defends against accidental data loss, protocol injection, credential leaks, resource exhaustion, path traversal and archive tampering. It cannot make a compromised OS or source server trustworthy. A hash proves the stored bytes are unchanged, not who wrote them or that they are safe.

- **SE-1** Credentials live in Windows Credential Manager, macOS Keychain or Linux Secret Service. If none is available, session-only. Never a plaintext file.
- **SE-2** Secrets never appear in SQLite, frontend state after submit, reports, logs, crash output, config, arguments or environment.
- **SE-3** Section 5 is the only way to weaken transport security, per account.
- **SE-4** App-data and new archive directories are owner-only where the OS supports it.
- **SE-5** Messages are inert bytes: no HTML rendering, remote content, link fetching, attachment opening or content extraction. EML export uses generated file names and opens nothing.
- **SE-6** Inputs from servers and archives are size-limited without silent truncation. All SQL uses bound parameters.
- **SE-7** Strict Tauri CSP, no remote UI assets, no shell plugin, devtools off in release builds.
- **SE-8** No telemetry or analytics. The only outbound traffic that is not to a user-configured mail server or OAuth endpoint is the update check against GitHub Releases (section 14.3). It sends no identifiers and can be turned off.
- **SE-9** CI runs dependency audit (`cargo audit`, `cargo deny`, npm audit) and secret scanning with least-privilege tokens. No real mailboxes or tokens in CI.
- **SE-10** `SECURITY.md` and a private reporting route exist before public release.
- **SE-11** No local IMAP listener in v0.1.

## 14. Platforms, releases and updates

The release pipeline, updater and installers follow the pattern already working in Task Rail and Keevoro (`docs/release-playbook.md` in `markcastle/taskrail` is the reference, including its list of traps). Copy it; do not redesign it.

### 14.1 Platforms

| Target | Artifacts | v0.1 status |
|---|---|---|
| Windows x64 | NSIS installer (per user, no administrator), CLI `.exe` with the C runtime built in | Tested: install, update, real transfer |
| macOS universal (Apple Silicon + Intel) | DMG, CLI binary, ad-hoc signed until a Developer ID exists | Tested on Apple Silicon. Intel labelled untested until run on one. |
| Linux x64 | AppImage and DEB, CLI binary, built on the oldest supported Ubuntu LTS | Tested on Ubuntu LTS, incl. keyring and WebKitGTK |
| Windows ARM64, Linux ARM64 | Built where CI allows | Best effort, labelled untested |

- **PF-1** Support floor (to be validated): Windows 11, macOS 13+, Ubuntu 22.04 and 24.04.
- **PF-2** The core and CLI MUST compile for every target above.
- **PF-3** A cross-compiled binary is not evidence that it runs. Published status says exactly what was tested.
- **PF-4** Release asset names carry no version (`MailSave-windows-x64-setup.exe`, `MailSave-macos-universal.dmg`, `MailSave-linux-x64.AppImage`, `mailsave-windows-x64.exe`, ...), so "latest" download links never change. Scripts match assets by ending, never by full name.
- **PF-5** Operating-system code signing and notarisation cost the maintainer money and are external dependencies. Until they exist, hand-downloaded installers meet SmartScreen or Gatekeeper; the docs say so and do not coach users around OS protections. Updates through the app are unaffected.

### 14.2 Release pipeline

```mermaid
flowchart LR
  CL[Line under Unreleased in CHANGELOG.md] --> CI[CI green on that commit]
  CI --> BTN[Release button]
  BTN --> PREP[prepare: version, changelog, commit, tag, draft release]
  PREP --> BUILD[build: installers and CLI from the tag, per platform]
  BUILD --> PUB[publish: check assets, SHA256SUMS, signatures, open the draft]
  PUB --> APP[Installed apps see latest.json within the hour]
  BAD[Roll back button] -. withdraw newer releases, re-release good code under a higher number .-> PREP
```

- **RP-1** `CHANGELOG.md` in Keep a Changelog format with an `Unreleased` section. Every change a user would notice gets a line in the same commit, written for the user. Those lines are the release notes.
- **RP-2** The changelog decides the version: anything under Added or Removed makes a minor release, otherwise a patch. A typed version overrides it. An empty `Unreleased` refuses to release.
- **RP-3** Release tooling is Rust: `cargo xtask changelog next|release|section|note`, `cargo xtask version`, `cargo xtask release`, with unit tests for the numbering rule. The workflow and a person at a terminal run the same command. It sets the version in `Cargo.toml`, `package.json` and `tauri.conf.json` together.
- **RP-4** `release.yml` is one manually started workflow with three jobs. **prepare** refuses unless on `main`, the version is higher than every existing tag, and CI passed on that exact commit; then cuts, tags, pushes and creates the GitHub Release as a draft. **build** checks out the tag, builds each platform through the same `scripts/build-installer.sh` that CI uses, checks each binary reports the release version, and uploads to the draft. **publish** runs only if every build succeeded, checks every required asset is present, adds `SHA256SUMS`, then publishes and marks it latest.
- **RP-5** A "Rehearse" input runs prepare without pushing, building or publishing. One release at a time (concurrency group, never cancelled). A release whose commit landed but whose tag did not can be finished by pressing the button again.
- **RP-6** `rollback.yml` takes the last good version and a reason. It marks every newer release as a pre-release, puts the good version's code back on `main` in one commit (keeping the release tooling and changelog), notes the reason in the changelog, and calls the release workflow for the next patch number.
- **RP-7** Because a rollback runs old code against data a newer build has touched: application database and archive index migrations MUST be additive within a major version, the app database is copied aside before any migration, and a build that meets a schema it cannot handle stops with a clear message and changes nothing.
- **RP-8** CI is the gate, so it must mean something: format, Clippy with warnings denied, tests on all three platforms, frontend lint, typecheck, unit and browser tests, the xtask tests, licence check, dependency audit, `shellcheck` on `install.sh`, a parse check on `install.ps1`, line coverage threshold on the core, and a full installer build per platform.
- **RP-9** Actions are pinned to commits. Jobs get least-privilege tokens. Signing secrets are available only to the release workflow, never to pull requests.

### 14.3 Updates

- **UP-1** The desktop app uses `tauri-plugin-updater`. Update artifacts are signed in CI with a private key held only in repository secrets (set from a file, and backed up outside the repository). The public key is in `tauri.conf.json`. Anything that does not verify is refused.
- **UP-2** The feed is `latest.json` on the latest GitHub Release. No update server.
- **UP-3** The app checks 20 seconds after start and then hourly. The check sends nothing but the request itself.
- **UP-4** Default: offer, do not install. One line ("MailSave 0.2.0 is available"), an Install button, a link to the release notes, and a way to dismiss. "Install updates automatically" is a setting, off by default. "Check for updates" can be turned off entirely.
- **UP-5** An update MUST NOT interrupt work. While a job is running, Install offers "after this job" or "pause the job and update now"; pausing uses the normal safe-boundary pause, so every open APPEND intent is journalled first. Automatic install waits for no job to be running.
- **UP-6** Before installing, the app releases locks it holds (archive writer lock, application lock, database handles), since the Windows installer ends the process without the normal exit path.
- **UP-7** Only ever move up: a release that is not strictly higher than the running version is ignored.
- **UP-8** The CLI never checks in the background. `mailsave update` checks on request, downloads the build for this platform, verifies it against `SHA256SUMS` and the release signature, and swaps it in only if both match.
- **UP-9** Every check is logged in one line: up to date, update available, or why the check failed.
- **UP-10** On Linux the updater covers the AppImage. DEB installs are updated by installing the new package; the app says so instead of offering Install.
- **UP-11** If the signing key is lost, one release has to be installed by hand. The README says how.

### 14.4 One-line install

- **IN-1** `install.ps1` and `install.sh` read the latest release, download the installer for the platform, verify it against `SHA256SUMS`, stop a running copy, install per user without prompts, and start the app. Running the same line again updates.
- **IN-2** The scripts live in the repository and are served through a short redirect on the project domain, so there is one copy to maintain.

## 15. Testing and acceptance

Unit tests for pure logic. Fake adapters for fault injection. Real integration tests against isolated servers in pinned containers: current Dovecot, plus a deliberately old configuration (TLS 1.0 only, self-signed, plaintext). Manually authorised test mailboxes for SmarterMail and Microsoft 365. A fake adapter passing is not evidence of a working migration. End users never need Docker. `COMPATIBILITY.md` records server, version, capabilities, date and what was actually run.

| ID | Test and expected result |
|---|---|
| A01 | Two password accounts on one server with separate credentials both list their folders. |
| A02 | Back up 1,000+ synthetic messages: nested, empty and Unicode folders, repeated Message-ID, identical bytes twice, attachments, unread and flagged. Bytes, metadata and occurrences preserved. |
| A03 | Copy a closed archive to a second machine. Open, verify and restore with the source offline. |
| A04 | Migrate to an empty byte-preserving target: per-folder counts and hashes match (V4), flags and dates match. Same run against Microsoft 365 reaches V3 and is reported as equivalent. |
| A05 | Migrate to a partly populated target: multiplicity preserved, nothing existing deleted or changed. |
| A06 | Rerun with no changes: no `APPEND`. Add source mail and rerun: only the new occurrences are copied. |
| A07 | Drop the network mid-FETCH: resumes with correct bytes; source `\Seen` unchanged. |
| A08 | Lose the `APPEND` response after the server committed: reconciled to the new message or surfaced. Never appended twice. |
| A09 | Disconnect before the server accepts `APPEND`: retried or surfaced; no false completion. |
| A10 | Kill the process after intent, after server OK, after object write, after index commit: restart recovers with nothing lost or duplicated. |
| A11 | Change source or target UIDVALIDITY: old mappings void, conservative reconciliation, no false skips. |
| A12 | Server rewrites content: V4 does not pass; the report shows the level reached. |
| A13 | Quota, oversize, permission, invalid certificate, expired OAuth, locked keyring, disk full: clear errors, nothing lost. |
| A14 | Pause and cancel during an upload: no new dispatch; the open intent reconciles on resume; nothing copied is deleted. |
| A15 | Start a second job while one runs: it queues, then runs. Desktop and CLI cannot run jobs at once. Connection limits hold. |
| A16 | Path traversal through folder names and manifest, symlinks, a hostile archive, bad protocol strings: no access outside scope, nothing executed. |
| A17 | Canary passwords and tokens appear nowhere in logs, databases, reports or frontend messages. |
| A18 | Microsoft 365 OAuth: connect, refresh, migrate, re-authenticate after revoke, tenant restriction errors. Real registered app and test mailbox. |
| A19 | Wizard, progress, pause and resume, archive reopen and report export pass on the three tested platforms. |
| A20 | A 100,000-message inventory and large messages stay within the configured memory bounds; UI stays responsive. |
| A21 | Source changes during a job (arrivals, deletions, renames, flag changes): captured-inventory behaviour is correct and the rerun report is honest. |
| A22 | Command audit: no destructive or flag-changing command on the source; no delete or expunge on the destination; no change to matched existing messages. |
| A23 | Corrupt one archived `.eml` and remove another: verify finds both; restore never reports success for either. |
| A24 | `/` to `.` delimiter mapping, Unicode and case collisions, non-selectable parents: explicit resolution required. |
| A25 | Server offering only TLS 1.0: Strict fails with a message naming Legacy TLS. After opting in, backup succeeds and the report records the profile. |
| A26 | Server with no encryption: refused until Plaintext is chosen and acknowledged; then backup succeeds with the badge and report entry. |
| A27 | Self-signed and expired certificates: connection fails, details shown, pin accepted, connection works. Swap the certificate: connection stops and asks again. |
| A28 | Flag sync: mark source mail read and flagged, rerun: app-created destination messages update; matched existing and externally changed messages do not; the source receives no writes. |
| A29 | The CLI alone completes backup, verify, restore and migrate with correct exit codes and JSON output; no secret in arguments or output. |
| A30 | Quirks corpus: missing extensions, wrong sizes, invalid dates, 8-bit folder names, malformed responses. Each handled as section 8.2 says, and one bad message never fails the job. |
| A31 | Migration via archive and direct migration of the same mailbox produce identical destination contents and equivalent reports. |
| A32 | Install release N, publish N+1: the app offers it within the hour, verifies the signature, installs and restarts into N+1 with accounts, jobs and archives intact. A tampered or unsigned update is refused. `mailsave update` does the same for the CLI. |
| A33 | An update offered during a running job does not interrupt it. "Pause and update" leaves no unjournalled APPEND, and the job resumes correctly in the new version. |
| A34 | Rehearse a release (no push), then roll back a real pre-release: newer releases are withdrawn, the re-released old code installs over the newer build, and it opens the existing database without loss. |

Performance numbers are targets to be measured on documented hardware (10k and 100k messages, small and large attachments, added latency, throttling). Report throughput, peak memory and time. No fixed MB/s promises.

## 16. Later releases (not v0.1)

**v0.2 read-only archive server.** Serves an archive over IMAP using the same repository and local UIDs. Off by default, loopback only, port 1143, per-account local secrets. Implements what it advertises and rejects writes explicitly. Tested with Thunderbird, Apple Mail, Outlook and imapsync.

**v0.3 writable staging.** Separate staging mailboxes over the same object store. Historical backup membership stays immutable. APPEND, folder management, flags, COPY, MOVE, expunge within staging only. TLS with a configured certificate for any non-loopback bind; no automatic firewall or UPnP changes.

**v0.4 headless.** Service mode and schedules on the existing core and CLI, Raspberry Pi and NAS, retention policies.

**v0.5 encrypted and remote archives.** Authenticated encryption, key recovery, S3-compatible targets including R2.

Neither server is an SMTP server: no inbound delivery, sending or spam filtering. Version numbers show order, not dates.

## 17. Milestones

Small working slices. Each has tests and a demo. A mock-only screen is not a deliverable.

| Milestone | Deliverable | Gate |
|---|---|---|
| M0 Foundation and spikes | Workspace, Tauri shell, CLI skeleton, CI, release and rollback workflows, updater, install scripts, test servers (modern and legacy), five spike ADRs | Core builds on three platforms; IMAP library and legacy TLS backend chosen with evidence; a second pre-release is found and installed by the first (A32) |
| M1 Accounts and inventory | Account CRUD, security profiles, certificate pinning, connection test, folder list, UID inventory; via CLI and UI | A01, A25 to A27, A13 subset, source audit |
| M2 Backup | Archive format, durable writes, incremental backup, verify | A02, A07, A23, A30 |
| M3 Restore and migration via archive | Planning, mapping, safe APPEND, verification levels, CLI end to end | A03, A04 (Dovecot), A05, A24, A29 |
| M4 Resilience and reruns | Journal recovery, reconciliation, pause and resume, queue, flag sync | A06, A08 to A12, A14, A15, A21, A22, A28 |
| M5 Direct mode, full UI, OAuth | Spool mode, complete desktop journeys, reports, Microsoft 365 | A04 (Microsoft 365), A17 to A19, A31, usability walkthrough |
| M6 Release candidate | Performance and security review, docs, rollback drill | A01 to A34 evidence; platform matrix; open blockers listed |

Version 0.1.0 is declared only after M6. Earlier milestones may ship pre-release builds for test mailboxes.

### Definition of done

- Behaviour is real, tested and documented. No fake data in any release path.
- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` and the frontend checks pass.
- The UI is accessible and handles every job state and error.
- README covers build and test on all three platforms, real compatibility, backup, restore and migration guides, limits and the security model.
- Line coverage of `mailsave-core`, `mailsave-update` and `xtask` is at least 90%, enforced in CI. Code that can only run against a real server or OS service sits behind a trait and is covered by integration tests instead.
- Every public Rust item has a doc comment that says what it is for and when it fails. Each crate and module opens with a plain-language explanation.
- No plaintext credentials, logs redacted, no source mutation, verification never overstated.
- Docs separate implemented, tested, experimental and deferred. Signing and registration gaps are recorded.
- No real mailbox is migrated without the owner's approval and a verified archive of it.

## 18. Decisions and open questions

### Decided

| Decision | Note |
|---|---|
| Rust core; Tauri 2 + React UI; thin CLI | Confirmed 18 Dec 2026 |
| Migration via archive by default, direct as an option | Confirmed |
| Legacy TLS, pinned certificates and plaintext, per account and explicit | Confirmed |
| One running job with a queue | Confirmed |
| Three tested platforms for v0.1 | Confirmed |
| Auto-update, release and rollback pipeline modelled on Task Rail and Keevoro | Confirmed |
| Name: MailSave | Confirmed; register and domain checks still to do (N-3) |
| SHA-256 and `rusqlite` | Confirmed |
| Opt-in repair of unread state on servers that ignore `PEEK` (LG-8) | Confirmed |
| Plain-text journal per backup run (AF-12) | Confirmed |
| Gmail `All Mail`: in backups, unticked for restore and migration | Confirmed |
| Trash, Junk and `\Deleted`: backed up, unticked for migration (PL-5) | Confirmed |
| Licence MIT OR Apache-2.0 | Confirmed |
| Every release builds all three platforms | Confirmed |
| Built with Claude Code; `AGENTS.md` carries the working rules | Confirmed |
| SOLID, best practice, documentation and high coverage are release gates (section 17) | Confirmed |
| Flag sync on reruns for app-created messages | Confirmed |
| Raw `.eml` objects + SQLite index, stable local UIDs | From v1.0 |
| No built-in encryption in v0.1 | From v1.0 |
| Microsoft OAuth required for 0.1.0, bring-your-own app registration supported | From v1.0, clarified |

### External dependencies

Updater signing key (generated once, backed up), Entra app registration and publisher verification, code-signing certificates and Apple Developer membership, a Microsoft 365 test tenant, a SmarterMail test mailbox, ARM hardware or runners.

## 19. References

Check current primary documentation in M0. These are starting points, not proof of compatibility.

- IMAP4rev2: https://www.rfc-editor.org/rfc/rfc9051.html
- IMAP4rev1: https://www.rfc-editor.org/rfc/rfc3501.html
- UIDPLUS: https://www.rfc-editor.org/rfc/rfc4315.html
- SPECIAL-USE: https://www.rfc-editor.org/rfc/rfc6154.html
- Internet Message Format: https://www.rfc-editor.org/rfc/rfc5322.html
- async-imap: https://docs.rs/async-imap/latest/async_imap/
- imap-codec and imap-next: https://docs.rs/imap-codec/latest/imap_codec/ and https://docs.rs/imap-next/latest/imap_next/
- Tauri prerequisites, distribution and CI: https://v2.tauri.app/start/prerequisites/ · https://v2.tauri.app/distribute/ · https://v2.tauri.app/distribute/pipelines/github/
- Microsoft OAuth for IMAP: https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
- Release and auto-update playbook: https://github.com/markcastle/taskrail/blob/main/docs/release-playbook.md
- Rust release tooling and CLI self-update: https://github.com/markcastle/keevoro (`crates/xtask`, `crates/keevoro-update`, `.github/workflows`)
- Rust keyring: https://docs.rs/keyring/latest/keyring/
- SQLite backup API and WAL: https://www.sqlite.org/backup.html · https://www.sqlite.org/wal.html
