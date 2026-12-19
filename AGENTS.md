# MailSave: working rules for coding agents

Read `docs/SPECIFICATION.md` before changing code. It is the source of truth for scope, safety rules, data format and acceptance tests. `docs/STATUS.md` says what is actually built and tested. Keep it honest and current.

Do not build the embedded IMAP server, schedules, cloud storage or any other deferred feature.

## Safety rules that are never traded away

- Never delete source messages or change source flags. The single exception is the opt-in in LG-8.
- Never delete or expunge at a destination. Never change a message the app did not create.
- Keep raw message bytes exactly as received. Source occurrence, content hash and destination occurrence are three different identities. A Message-ID is only a hint.
- Persist the intent before an `APPEND`. Reconcile an unknown outcome; never retry blind.
- Never report a verification level that was not reached. Never hide a failure.
- No secrets in logs, SQLite, config, frontend responses, arguments, source control or fixtures.
- Transport security is weakened only through a per-account security profile the user chose (section 5). Never automatically.
- Protocol traffic never reaches a log. The IMAP library (`imap-next`) writes every protocol fragment, sign-in commands and message bodies included, as `tracing` events at TRACE level. The workspace `Cargo.toml` therefore turns on `tracing`'s `max_level_debug` and `release_max_level_debug` features, which remove TRACE events at compile time. Do not remove those features, do not enable `tracing`'s `log` or `log-always` feature anywhere in the workspace, and do not add a logger that would need them. `crates/mailsave-core/tests/logging_safety.rs` fails if any of this changes. For protocol diagnostics use the scrubbed transcript (`SessionOptions::capture_transcript`).
- Messages are inert bytes. No HTML rendering, no shell, no arbitrary file access from the UI.
- Never silently overwrite or repair user data.
- Use only disposable test accounts and synthetic mail. Never contact a real mail server, register an app, publish a release or use a signing key without the owner's explicit go-ahead.

## Engineering standards

- **SOLID, KISS, YAGNI, DRY.** Small modules with one job. Traits only at real I/O boundaries (mail server, archive, credential store, clock, network), so everything else is plain code that is easy to test.
- **Typed errors.** `thiserror` enums per module. Error messages say what happened and what the person can do. No `unwrap`, `expect` or `panic!` outside tests; the workspace lints deny them.
- **Explicit ownership.** Typed IDs, exhaustive state enums, validated state transitions. No stringly typed state.
- **Coverage.** At least 90% of lines in `mailsave-core`, `mailsave-update` and `xtask`, enforced in CI with `cargo llvm-cov`. Test behaviour, including the failure paths, not getters.
- **Docs for people.** Every crate and module opens with a plain-language explanation of what it is for and why it is shaped that way. Every public item has a doc comment covering purpose, errors and invariants. Comment the non-obvious decision, not the syntax. Keep TypeScript strict.
- **Dependencies.** Check the current crate docs and licence before adding one. Versions live once, in the workspace `Cargo.toml`. Record a significant choice as a short ADR in `docs/adr/`. Do not invent APIs.
- **Changelog.** Every change a user would notice gets a line under `Unreleased` in `CHANGELOG.md`, in the same commit, written for the person using MailSave. The heading it sits under decides the next version number.
- **No fakes in the product.** Test doubles in tests only. A screen that shows invented data is not a deliverable.
- **Honest reporting.** Say which commands you ran and what they printed. Never claim a build, test or platform result you did not see.

## Checks

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

Tests that need a real mail server or a real keyring are marked `#[ignore]`, so the command above reports them as ignored and never as passed. `tests/servers/README.md` says how to run them; CI runs them in its `mail-server` job.

```bash
cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90 --summary-only
```

```bash
npm ci && npm run lint && npm run ui:build && npm run ui:unit
```

## Layout

See "Repository layout" in the specification. Milestones are built in order (M0 to M6), each with its acceptance tests from section 15.
