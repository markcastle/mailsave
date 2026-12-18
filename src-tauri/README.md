# MailSave desktop shell

This folder is the Tauri 2 shell around the React screens in `../ui`. It owns the window, the commands the screens may call, the person's settings and the in-app updater. It holds no mail logic; that lives in `crates/mailsave-core` and is connected in later milestones.

## Layout

| Path | What it is |
|---|---|
| `src/lib.rs` | Starts Tauri, loads settings, registers the commands and the update timer. |
| `src/commands.rs` | The commands the window may call. Thin: validate, delegate, return a DTO or an `AppError`. |
| `src/settings.rs` | The settings type and `settings.json` in the app config folder. Moves to the SQLite `settings` table in M1. |
| `src/update.rs` | Update policy (pure, unit tested) and its glue to `tauri-plugin-updater`. |
| `src/work.rs` | The "is a job running?" and "release your locks" hooks the updater uses. Wired to `NoJobsYet` until the job runner exists (M2). |
| `src/state.rs` | What the commands share while the app runs. |
| `src/error.rs` | The one error type: code, message, retryable, suggested action, correlation ID. |
| `src/app_info.rs` | Version, licence and commit for the About section. |
| `build.rs` | Records the git commit and lists the commands so each gets a permission. |
| `capabilities/default.json` | What the window may call: MailSave's own commands and event listening. Nothing else. |
| `icons/` | App icons, made with `npx tauri icon` from `icons/source.svg`. A first design; replace freely. |

## Commands

| Command | Returns | Notes |
|---|---|---|
| `app_info` | `AppInfo` | Name, version, licence, commit, repository, install route. |
| `get_settings` | `Settings` | `theme`, `checkForUpdates` (default on), `autoUpdate` (default off). |
| `update_settings` | `Settings` | Takes `{ change }` with only the fields to change. Unknown fields are refused. |
| `check_update` | `UpdateStatus` | Asks the feed now. Refused with `updatesTurnedOff` when checks are off. |
| `install_update` | `InstallOutcome` | `{ pauseFirst }`. Installs now, or answers `waitingForJob` while a job runs. |
| `open_release_notes` | nothing | Takes `{ version }`. Opens the GitHub release page for that version in the system browser. The address is built in Rust, so the page cannot open any other link. |

Events: `update_available`, carrying `id` (the release version), an increasing `revision`, the current version, the install route and the release.

Adding a command means adding it in three places: `generate_handler!` in `src/lib.rs`, `COMMANDS` in `build.rs`, and an `allow-...` line in `capabilities/default.json`. A command missing from the capability cannot be called.

## Security

- The content security policy in `tauri.conf.json` allows only the app's own files and Tauri's IPC. No remote scripts, styles, fonts, images or frames (SE-7).
- No shell, file system, dialog or opener permissions are given to the page. The opener plugin is used from Rust only.
- Devtools are available in debug builds only, as Tauri does by default.
- The settings folder is made owner-only (0700) and the file owner read/write (0600) on Unix (SE-4).

## Updates

The policy is spec section 14.3, implemented in `src/update.rs`:

- First check 20 seconds after start, then hourly, while "Check for updates" is on.
- Default is to offer: the window shows "MailSave X.Y.Z is available" with Install, What's new and Not now.
- "Install updates automatically" (off by default) installs only when the app can update itself and no job is running.
- Install never cuts a job short. With jobs running it waits, or pauses the job at a safe point if the person chose that. Until the job runner exists nothing is ever busy.
- Held locks are released just before the installer runs.
- Only a strictly higher version is ever installed.
- Every check writes one log line: up to date, update available, skipped, or why it failed, with a correlation ID on failures.
- Windows (NSIS), macOS (app) and Linux AppImage update in the app. A DEB install is told to install the new package instead. A development build can check but not install.

Logs go to the standard output and to `MailSave.log` in the app's log folder.

### The updater signing key: placeholder until the owner makes one

`plugins.updater.pubkey` in `tauri.conf.json` holds a placeholder, `PLACEHOLDER-NOT-A-KEY-...`. It is not a key. With it, a check can still reach the feed, but any downloaded update fails signature verification and is refused, which is the safe failure.

Before the first release the owner makes the key pair once, on their own machine:

```bash
npx tauri signer generate -w ~/.tauri/mailsave.key
```

Then:

1. Put the whole contents of `~/.tauri/mailsave.key.pub` in place of the placeholder in `plugins.updater.pubkey`.
2. Store the private key and its password as repository secrets, from the file so the line break survives:

    ```bash
    gh secret set TAURI_SIGNING_PRIVATE_KEY --repo markcastle/mailsave < ~/.tauri/mailsave.key
    ```

    ```bash
    gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo markcastle/mailsave
    ```

3. Back the private key up somewhere that is not the repository. If it is lost, installed copies will refuse updates signed with a new key, and one release has to be installed by hand (UP-11).

`bundle.createUpdaterArtifacts` is on, so a full `tauri build` needs `TAURI_SIGNING_PRIVATE_KEY` in the environment. Local checks use `npx tauri build --debug --no-bundle`, which does not.

## Building on Linux

Install the system libraries Tauri needs (Ubuntu 22.04 or 24.04):

```bash
sudo apt-get install -y --no-install-recommends libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev patchelf
```

Then, from the repository root:

```bash
npm ci
```

```bash
npx tauri build --debug --no-bundle
```

`npm run tauri dev` runs the app against the Vite dev server with hot reload.
