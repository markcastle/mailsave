# Developing MailSave

How to build MailSave from source, test it, keep the changelog, cut a release, roll one back, and set up the key that signs updates. For what MailSave must do and why, read [SPECIFICATION.md](SPECIFICATION.md). For the rules every change follows, read [AGENTS.md](../AGENTS.md).

The release pipeline is a port of the one Task Rail and Keevoro use. Task Rail's [release playbook](https://github.com/markcastle/taskrail/blob/main/docs/release-playbook.md) explains the design in full, and its list of traps is worth reading once before you change anything in `.github/workflows`.

## What you need

- **Rust**, through [rustup](https://rustup.rs). `rust-toolchain.toml` pins the exact version, and rustup fetches it the first time you build.
- **Node.js 22** and npm, for the desktop app's screens.
- **On Linux**, the libraries Tauri builds against. On Ubuntu 22.04 or 24.04:

    ```sh
    sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev libxdo-dev libssl-dev file xdg-utils libdbus-1-dev pkg-config
    ```

- **On Windows**, the Visual Studio C++ build tools. **On macOS**, the Xcode command line tools (`xcode-select --install`).
- **On Windows, also [Strawberry Perl](https://strawberryperl.com/).** The engine builds OpenSSL from source for its legacy TLS backend, and that build needs a full Perl. Build from PowerShell or the Visual Studio prompt. In Git Bash, which has its own smaller Perl, point the build at the full one first: `export OPENSSL_SRC_PERL=C:/Strawberry/perl/bin/perl.exe`.

Then, once:

```sh
npm ci
```

## Building and testing

These must pass before a change is merged. CI runs the same, so a green run on your machine means a green run on GitHub.

```sh
cargo fmt --all -- --check
```

```sh
cargo clippy --workspace --all-targets -- -D warnings
```

```sh
cargo test --workspace
```

```sh
npm run lint && npm run ui:build && npm run ui:unit
```

Coverage must stay at 90% of lines or more. To see where you stand, install the tool once and run it:

```sh
cargo install cargo-llvm-cov --locked
```

```sh
cargo llvm-cov --workspace --exclude mailsave-app --summary-only
```

The desktop shell (`mailsave-app`) is left out because it only runs inside a window. Everything with logic in it is in the crates that are counted.

Some tests only mean something against the real thing: a real mail server, a real keyring. They are marked `#[ignore]`, so `cargo test --workspace` reports them as ignored and never as passed. [tests/servers/README.md](../tests/servers/README.md) has the commands for the mail server tests, and [ADR 0003](adr/0003-credential-storage.md) has the ones for the keyring. CI runs both in its own job.

Two more kinds of test are not part of the plain run:

- **Killing the program.** `crates/mailsave-cli/tests/cli_backup_crash.rs` and `cli_restore_crash.rs` kill the real `mailsave` with `SIGKILL` at chosen moments of a backup and of a restore (just before an upload leaves, and just after the server took it). They need stopping points inside the engine that exist only with the `test-hooks` cargo feature ([ADR 0005](adr/0005-backup-jobs-and-test-hooks.md)), so they are built and run only like this, on Linux and macOS:

  ```sh
  cargo test -p mailsave-cli --features test-hooks --test cli_backup_crash --test cli_restore_crash
  ```

  Never build anything you ship with that feature. The engine refuses to compile with it in a release profile, and `crates/mailsave-core/tests/release_safety.rs` checks that no release tooling names it.

- **Size.** `cargo test -p mailsave-cli --test cli_backup_memory -- --ignored` backs up 100,000 messages and prints the time and the peak memory. It takes about five minutes.

To run the command line from source ([command-line.md](command-line.md) is its guide):

```sh
cargo run -p mailsave-cli -- --help
```

### What CI checks

`.github/workflows/ci.yml` runs on every push to `main` and every pull request:

| Job | What it proves |
| --- | --- |
| key-setup | The Windows key setup script runs to the end in both PowerShells, hands `gh` the key byte for byte, changes exactly three lines, and refuses a second run |
| lint | Formatting, Clippy with warnings denied, the licence list is current, `shellcheck` passes on the shell scripts (the install script, the installer build and the key setup), `install.ps1` parses |
| test | Every Rust test passes on Windows, macOS and Ubuntu 22.04 |
| release tooling tests | `xtask`, `mailsave-update` and the CLI on their own |
| real mail server and keyring tests | The IMAP adapter, the backup engine and the `mailsave` program against a throwaway Dovecot on the runner (including the 1,000-message synthetic mailbox and a proxy that breaks connections), the `mailsave` program killed with `SIGKILL` in the middle of a backup, and the credential store against a headless keyring. These are the tests that are ignored, or not built, everywhere else |
| screens | Frontend lint, type check (`ui:build` runs `tsc`), unit tests and build |
| dependency audit | `cargo audit` and `npm audit` find no known vulnerability |
| coverage | At least 90% of lines covered, or it fails |
| installer | A full installer build on each platform through `scripts/build-installer.sh` (on `main` and by hand, not on pull requests, where it would add a quarter of an hour) |

Every third-party action is pinned to a full commit, with the version it was beside it. CI has read-only access to the repository and no secrets.

### The licence list

The desktop app shows every open source package it ships, with its licence. The list lives in `ui/src/licences.json` and is made from `Cargo.lock` and `package-lock.json`, so it cannot drift. When a dependency changes, CI fails until you make it again:

```sh
cargo xtask licences
```

Commit what it changes. Only what ships is listed: crates used to build or test, and npm packages marked as development only, are not.

## The changelog habit

Every change a person using MailSave would notice gets a line in [CHANGELOG.md](../CHANGELOG.md) under **Unreleased**, in the same commit as the change. Not at release time, when nobody remembers.

Write it for the person using MailSave: what they will see, not which function moved. Those lines become the release notes word for word, the text on the GitHub Release, and the notes the desktop app shows when it offers the update.

File it under the right heading, because **the heading decides the version number**:

| Unreleased lists | The release is | From 0.2.1 |
| --- | --- | --- |
| Something under **Added** or **Removed** | A minor release | 0.3.0 |
| Anything else (**Changed**, **Fixed**, **Security**) | A patch | 0.2.2 |

A new ability goes under Added even when it is small. A rework of something that already exists goes under Changed. The rule is `next_version` in `crates/xtask/src/changelog.rs`, with tests. You can always overrule it by typing a version, which is how 1.0.0 will happen: leaving 0.x is a judgement no heading can make.

An empty Unreleased section, or one that says "Nothing yet.", refuses to release. A release nobody can read about should not go out.

The small commands, if you want them:

| Command | What it does |
| --- | --- |
| `cargo xtask version` | Prints the version in `Cargo.toml` |
| `cargo xtask changelog next 0.2.1` | Prints what should follow 0.2.1 (the number on standard output, the reason on standard error) |
| `cargo xtask changelog section 0.2.1` | Prints that version's notes |
| `cargo xtask changelog release 0.3.0` | Turns Unreleased into 0.3.0, dated today, and opens a fresh Unreleased |
| `cargo xtask changelog note "text"` | Adds a line under Changed in Unreleased (the Roll back workflow uses it) |

## Cutting a release

### The button

On GitHub, open **Actions**, pick **Release**, press **Run workflow**, leave the version blank and press the green button. The run's page says which number it chose and why. About twenty minutes later the release is published.

What happens, in order:

1. **Prepare.** It checks the release keys are set and agree (see [The updater key](#the-updater-key)), works out the version, and refuses if it is not higher than every release so far, if CI has not passed on that exact commit, if the changelog is empty, or if it is not running on `main`. Then it runs `cargo xtask release`, which dates the changelog, sets the version in `Cargo.toml`, `package.json` and `src-tauri/tauri.conf.json`, updates `Cargo.lock`, commits as `Release vX.Y.Z` and tags. It pushes both and creates the GitHub Release as a **draft**.
2. **Build.** From the tag, on Windows, macOS and Ubuntu 22.04 at once: the `mailsave` command line (each build must say `mailsave X.Y.Z` when asked its version) and the desktop installers through `scripts/build-installer.sh`, the same script CI uses. The installer builds have the updater key, so `tauri build` signs each update file. Everything is uploaded to the draft.
3. **Sign and publish.** It checks every file is on the draft, signs the three command-line builds with the same key, checks those signatures with the key built into `mailsave`, writes `latest.json` for the desktop updater, adds `SHA256SUMS`, and publishes the release as **latest**.

If any build fails, the release stays a draft and nobody is offered it. Fix the cause and re-run the failed jobs.

Tick **Rehearse** to run step 1 without pushing, building or publishing anything. It is the safe way to ask "what number would the next release be?" and to test a change to the workflow. It can run from any branch.

### The terminal

```sh
cargo xtask release
```

```sh
git push --follow-tags
```

The first command fetches tags (so it counts from releases made on GitHub), works out the number the same way the button does and says why, then commits and tags. `cargo xtask release 0.3.0` chooses the number for it. It refuses if you have uncommitted changes. The tag push starts the Release workflow at the build step. The terminal route does not check CI for you.

If the release commit reaches `main` but the tag does not, press the button and leave the version blank: the workflow sees the version is already cut, tags it and builds.

### What a release carries

The names carry no version, so "the latest Windows installer" is always the same address.

| File | What it is |
| --- | --- |
| `MailSave-windows-x64-setup.exe` | The desktop app for Windows, installs for one user with no administrator prompt |
| `MailSave-macos-universal.dmg` | The desktop app for macOS, Apple silicon and Intel |
| `MailSave-linux-x64.AppImage` | The desktop app for Linux, runs without installing |
| `MailSave-linux-x64.deb` | The desktop app for Debian and Ubuntu |
| `MailSave-macos-universal.app.tar.gz` | What the macOS app downloads to update itself |
| `*.sig` | The updater's signature for each update file |
| `latest.json` | The desktop updater's feed: version, notes, and where each update file is |
| `mailsave-windows-x64.exe`, `mailsave-macos-universal`, `mailsave-linux-x64` | The command line |
| `*.minisig` | The signature for each command-line build |
| `SHA256SUMS` | The checksum of every file above |

On Windows and Linux the installer is itself the update file (Tauri 2 updates in place from it). A DEB install is updated by installing the next DEB, so `latest.json` points Linux at the AppImage only.

### How `latest.json` is made

Task Rail gets `latest.json` from `tauri-action`. MailSave builds through `scripts/build-installer.sh` instead (Keevoro's approach, so CI and the release build the same way), so it makes the feed itself:

1. With `TAURI_SIGNING_PRIVATE_KEY` set, `tauri build` writes a `.sig` beside each update file (the NSIS installer, the macOS `.app.tar.gz`, the AppImage). The script copies each `.sig` into `installers/` beside its file, under the release name.
2. The publish job downloads them and runs `cargo xtask latest-json <version> assets`. That reads each `.sig`, takes the notes from the changelog, and writes the feed in Tauri's static JSON format: each platform under `windows-x86_64`, `darwin-aarch64`, `darwin-x86_64` and `linux-x86_64`, and again under the installer-specific keys (`windows-x86_64-nsis` and so on) that the updater looks for first. Each address is the versioned download address of that exact file.
3. It refuses if any platform's signature is missing, so a release can never go out that some installed copies cannot update from.

The code is `crates/xtask/src/updater_feed.rs`, with tests.

## Rolling back a release

If a release is broken, open **Actions**, pick **Roll back**, give the last good version and one sentence on why.

Updaters only ever install a higher version, so you cannot move people from 0.9.0 back to 0.8.1 by pointing them at 0.8.1. A rollback is therefore a new, higher release holding the old code. The workflow:

1. **Withdraws** every release newer than the good one by marking it a pre-release. GitHub's "latest" skips pre-releases, so it points at the good version at once: new installs get the good build, and copies that had not updated yet stop being offered the bad one.
2. **Puts the good version's code back on `main`** in one commit, `Roll back to vX`, keeping the release tooling (`.github`, `.cargo`, `crates/xtask`, `scripts`, the install scripts, the toolchain file and the changelog) as it is today, and adds a line to the changelog saying so and why.
3. **Releases it** as the next patch number, skipping the CI check because that exact code was released before.

Work that landed after the good version is gone from `main` afterwards. It is not lost: `git revert` the Roll back commit, fix what was wrong, and release again.

Old code then runs against data a newer build has touched. That is why database and archive changes must be additive within a major version (spec RP-7).

## The updater key

One key signs everything an installed copy will accept as an update: the desktop app's update files (checked by `tauri-plugin-updater`) and the command-line builds (checked by `mailsave update`). It is a [minisign](https://jedisct1.github.io/minisign/) key made by Tauri's own tool. One key means one secret to guard and one thing to back up.

Until it exists, releases refuse to start (a rehearsal only warns), and `mailsave update` refuses to install anything, saying why. It never skips the check.

### Setting it up, once

**The short way: one command.** On your own computer, in a clean checkout of `main`, with the GitHub CLI signed in:

```sh
npm ci && scripts/setup-updater-key.sh
```

On Windows, in PowerShell or Windows Terminal (no Git Bash needed):

```powershell
npm ci; powershell -ExecutionPolicy Bypass -File scripts\setup-updater-key.ps1
```

`-ExecutionPolicy Bypass` applies to this one run only: Windows refuses to run any script file by default, and this lets this one through without changing your settings. The two scripts do the same thing; CI runs the Windows one for real on every change, against a stand-in for `gh`.

It makes the key in `~/.tauri/mailsave.key` (on Windows, `%USERPROFILE%\.tauri\mailsave.key`), puts the public half in both places below, checks they agree the way the Release workflow does, gives the private key to the Release workflow as the `TAURI_SIGNING_PRIVATE_KEY` secret, commits, and offers to push. It never replaces a key that already exists. Then back up `~/.tauri/mailsave.key`, wait for CI on `main`, and press **Release**.

The key it makes has no password, so `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` stays unset. The script's opening comment says why: the password would have to travel as a command-line argument or sit in a file beside the key.

**The long way, by hand**, is the same thing in steps, and lets you choose a password:

**1. Make the key** on your own computer, not in the repository:

```sh
npx tauri signer generate -w ~/.tauri/mailsave.key
```

It asks for a password and writes two files: the private key `~/.tauri/mailsave.key` and the public key `~/.tauri/mailsave.key.pub`.

**2. Back up the private key and its password** somewhere that is not this repository and not this computer, such as a password manager. If it is lost, see [If the key is lost](#if-the-key-is-lost).

**3. Give the public key to the desktop app.** Put the whole contents of `mailsave.key.pub` (one line of base64) in `src-tauri/tauri.conf.json` as `plugins.updater.pubkey`.

**4. Give the public key to the command line.** `mailsave` wants the plain minisign form, which is the second line of the decoded public key:

```sh
base64 -d ~/.tauri/mailsave.key.pub | sed -n 2p
```

It starts with `RW`. In `crates/mailsave-update/src/signature.rs`, replace `PLACEHOLDER` in this line with that text in quotes:

```rust
pub const RELEASE_PUBLIC_KEY: &str = PLACEHOLDER;
```

so it reads `pub const RELEASE_PUBLIC_KEY: &str = "RW...";`. The Release workflow checks that this and the key in `tauri.conf.json` are the same key, and stops if not.

**5. Give the private key to the Release workflow** as two repository secrets. Set them from the file, not by pasting into the web form, which tends to drop the line break and breaks signing with "Missing comment in secret key":

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo markcastle/mailsave < ~/.tauri/mailsave.key
```

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo markcastle/mailsave
```

The second asks for the password at the prompt. Only the Release workflow can read these, and only in the steps that sign; CI and pull requests never see them.

**6. Commit steps 3 and 4 together**, with a line in the changelog, and run **Release** with **Rehearse** ticked. The first step should say "The command line and the desktop app trust the same release key".

**7. Prove it end to end.** Cut a first release and install it by hand. Cut a second and watch the first one find it, both the desktop app and `mailsave update`. Until that works, the updater is not proven.

### What signing does and does not do

The key proves an update came from MailSave's release workflow. The app and `mailsave update` refuse anything that does not verify, so a tampered download cannot install. The command line's signature also records the file name and the version, and both are checked, so a genuine signature cannot be moved to another file or used to pass off an old build as a new one. Anyone can check a command-line build by hand:

```sh
minisign -V -P RW... -m mailsave-linux-x64 -x mailsave-linux-x64.minisig
```

It is not operating-system code signing. Without a Windows certificate and an Apple Developer ID, a person who downloads an installer by hand meets SmartScreen or Gatekeeper on first run. The one-line install scripts clear the download flag and give macOS builds the free ad-hoc signature Apple silicon insists on, after checking the download against `SHA256SUMS`, as Task Rail's do. Updates through the app are unaffected. When certificates exist they go in as repository secrets.

### If the key is lost

Generate a new pair, put the new public key in both places (steps 3 and 4), update the two secrets and release. Copies already installed hold the old public key and will refuse updates signed with the new one, so that one release has to be installed by hand, with the install script or from the release page. Then updates work again from there on. Rolling back to a release made before the new key would bring the old key back; roll back only to a release signed with the current key.

## How installing and updating work

**One-line install.** `install.sh` (macOS and Linux) and `install.ps1` (Windows) read the latest release, pick the file for this computer by how its name ends, check it against `SHA256SUMS`, close a running copy, install it for this user only and start it. Running the same line again updates. With `--cli` (or `MAILSAVE_INSTALL=cli` in PowerShell) they install the `mailsave` command line instead, into `~/.local/bin` or `%LOCALAPPDATA%\Programs\MailSave CLI` (added to your PATH). Nothing needs an administrator.

```sh
curl -fsSL https://raw.githubusercontent.com/markcastle/mailsave/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/markcastle/mailsave/main/install.ps1 | iex
```

On Linux the AppImage goes to `~/Applications/MailSave.AppImage` with a menu entry. AppImages need FUSE 2, which Ubuntu 24.04 does not install by default (`sudo apt install libfuse2t64`); the `.deb` does not need it.

**The desktop app** checks `latest.json` twenty seconds after it starts and then hourly, and offers the update; installing by itself is a setting, off by default (spec section 14.3).

**The command line** checks only when you run `mailsave update`. It downloads the build for this computer, checks it against `SHA256SUMS` and its signature, and only then swaps itself for it in one step. `mailsave update --check` only reports. Exit codes: 0 worked or up to date, 2 failed (network, checksum, signature), 3 needs you (no build for this computer, no key built in, cannot write to the folder).

No token is sent. The repository's releases are public, and the command line takes no secrets from arguments or environment variables. While the repository is private, the install scripts accept `GITHUB_TOKEN` (a fine-grained token with read-only Contents access to this repository), but `mailsave update` cannot reach the releases.

## Where things are

| Path | What it is |
| --- | --- |
| `crates/xtask` | `cargo xtask`: changelog, version, release, `latest.json`, licence list |
| `crates/mailsave-update` | Finding, checking and installing a newer `mailsave` |
| `crates/mailsave-core` | The engine: accounts, connections, IMAP, TLS, archives |
| `crates/mailsave-cli` | The `mailsave` program |
| `tests/servers` | A throwaway Dovecot for the tests that need a real mail server |
| `scripts/build-installer.sh` | Builds the desktop installers, for CI and releases alike |
| `install.sh`, `install.ps1` | One-line install and update |
| `.github/workflows/ci.yml` | The gate |
| `.github/workflows/release.yml` | The Release button |
| `.github/workflows/rollback.yml` | The Roll back button |
