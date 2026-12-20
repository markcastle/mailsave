# 📬 MailSave

**Your email. Your data. Your control.**

[![CI](https://github.com/markcastle/mailsave/actions/workflows/ci.yml/badge.svg)](https://github.com/markcastle/mailsave/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/markcastle/mailsave?include_prereleases&label=release)](https://github.com/markcastle/mailsave/releases)
[![Licence: MIT OR Apache-2.0](https://img.shields.io/badge/licence-MIT%20OR%20Apache--2.0-blue)](#licence)
![Rust](https://img.shields.io/badge/rust-1.97-orange)
![Status](https://img.shields.io/badge/status-early%20development-red)

MailSave is a free, open-source desktop tool that backs up, restores and migrates email over IMAP. It runs on your own computer. There is no account to create, no subscription and no telemetry.

> 🚧 **MailSave is at the start of its build.** It cannot back up or move mail yet. [docs/STATUS.md](docs/STATUS.md) says exactly what exists and what has been tested. Please do not point it at mail you care about until a release says you can.

## What works today

Only the first step, in the desktop app and from the command line:

- ✅ Save a mail account, in the app's Accounts screen or with `mailsave accounts add`. The password goes into your system's credential store, never into a file of MailSave's, or is kept only until MailSave closes if you prefer.
- ✅ Test its connection step by step, and be told which step failed and what to do.
- ✅ Reach servers with old TLS, a certificate nobody vouches for, or no encryption, each only after you choose it for that account. Weak choices keep a warning badge.
- ✅ List its folders and count the mail in them. This only reads: nothing is downloaded, changed or marked as read.

The desktop app and the command line share one data folder, so an account added in one is there in the other.

![The Accounts screen with a Plaintext account and its warning badge](docs/images/m1-accounts-list-weak-badge.png)

Not yet: backing up, restoring, migrating and Microsoft 365 sign-in. So far this has run against one server product (Dovecot), on Linux only; see [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md).

[docs/command-line.md](docs/command-line.md) shows how to use it.

## What it is for

- 💾 **Back up** a mailbox to a folder on your disk. Every message is an ordinary `.eml` file you can open without MailSave.
- ♻️ **Restore** a backup to any IMAP account, even when the original server is gone.
- 🚚 **Migrate** from one mail server to another without touching the old mailbox.
- 🕰️ **Read from old servers.** Outdated TLS, broken certificates or no encryption at all can each be allowed for one account, by you, with a clear warning. Never automatically.

Later releases add a small local IMAP service so an ordinary mail client can read a backup.

## The promises it is built around

- It never deletes mail from the source and never marks it read.
- It never deletes or overwrites mail at the destination.
- It stores exactly the bytes the server sent.
- It tells you how well each message was verified, and never says "verified" when it only means "sent".
- Anything it is unsure about is shown to you, not hidden.

## How it fits together

```mermaid
flowchart LR
  UI[Desktop app<br/>Tauri + React] --> CORE
  CLI[mailsave CLI] --> CORE
  CORE[mailsave-core<br/>Rust engine] --> IMAP[IMAP servers]
  CORE --> ARCH[(Archive folder<br/>.eml files + index)]
  CORE --> KEY[OS credential store]
  UPD[mailsave-update] --> GH[GitHub Releases]
  UI --> UPD
  CLI --> UPD
```

| Part | Where | What it does |
|---|---|---|
| Engine | `crates/mailsave-core` | Accounts, connections, IMAP, archives; later transfers and jobs. No user interface. |
| Command line | `crates/mailsave-cli` | The `mailsave` program. |
| Updater | `crates/mailsave-update` | Finds, checks and installs a newer release. |
| Project tooling | `crates/xtask` | Changelog, version numbers, cutting a release. |
| Desktop app | `src-tauri`, `ui` | The window you click in. |

## Documentation

| Read this | When you want to |
|---|---|
| [docs/SPECIFICATION.md](docs/SPECIFICATION.md) | Know what MailSave will do and why |
| [docs/STATUS.md](docs/STATUS.md) | Know what is built and tested today |
| [docs/command-line.md](docs/command-line.md) | Use the `mailsave` command line |
| [docs/developing.md](docs/developing.md) | Build, test and release it |
| [docs/ARCHIVE_FORMAT.md](docs/ARCHIVE_FORMAT.md) | Read a backup without MailSave |
| [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) | See which servers it has really been tested with |
| [docs/adr/](docs/adr/) | See why a technical choice was made |
| [SECURITY.md](SECURITY.md) | Report a security problem |
| [AGENTS.md](AGENTS.md) | Work on the code, as a person or a coding agent |

## Building from source

You need Rust (the version in `rust-toolchain.toml` installs itself) and Node 22.

```bash
npm ci
```

```bash
cargo test --workspace
```

```bash
npm run tauri dev
```

[docs/developing.md](docs/developing.md) has the full guide, including the extra packages Linux needs.

## Licence

MailSave is released under either the [MIT licence](LICENSE-MIT) or the [Apache Licence 2.0](LICENSE-APACHE), whichever you prefer.
