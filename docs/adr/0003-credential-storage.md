# ADR 0003: Credential storage

- Status: Accepted for Linux on the evidence below; Windows and macOS still to prove (see "Still to prove")
- Date: 2026-12-19
- Spike: M0 spike 4, "Keyring backends on the three primary platforms, including a locked or missing Linux Secret Service"
- Code: `crates/mailsave-core/src/credentials/`, tests in `crates/mailsave-core/tests/credentials_store.rs`

## Context

MailSave needs a password, app password or Microsoft refresh token for every account it connects to. The specification is strict about where they may live:

- **SE-1** Windows Credential Manager, macOS Keychain or Linux Secret Service. If none is available, session-only. Never a plaintext file.
- **SE-2** Never in SQLite, frontend state after submit, reports, logs, crash output, config, arguments or environment.
- **AC-5** Session-only secrets are never persisted.
- **A13** A locked keyring gives a clear error and loses nothing.
- **N-1** The keyring service name is the product name.

The spike had to answer: which crates reach the three stores, what they cost to build, what actually happens on Linux when the Secret Service is missing or locked, and whether a real round trip works.

## How the evidence was gathered

Everything ran on 2026-12-19 in an Ubuntu 24.04.5 x64 container with Rust 1.97.0, as root, with no desktop session. Crate sources were read from `~/.cargo/registry` (docs.rs was not reachable). Versions, as resolved in `Cargo.lock`:

| Crate | Version | Licence |
|---|---|---|
| `keyring-core` | 1.1.0 | MIT OR Apache-2.0 |
| `zbus-secret-service-keyring-store` (Linux) | 1.0.1, on `secret-service` 5.2.0 and `zbus` 5.19.0 | MIT OR Apache-2.0 |
| `windows-native-keyring-store` (Windows) | 1.1.0 | MIT OR Apache-2.0 |
| `apple-native-keyring-store` (macOS) | 1.0.3, on `security-framework` 3.7.0 | MIT OR Apache-2.0 |
| `zeroize` | 1.9.2 | Apache-2.0 OR MIT |

For the experiments, `gnome-keyring` 46.1 and `dbus` 1.14.10 were installed with `apt-get install -y gnome-keyring dbus dbus-x11 libsecret-tools`. A throwaway probe binary (not committed) called `zbus_secret_service_keyring_store::Store::new()` and then `get_secret`, `set_secret` and `delete_credential` on one entry. Each run used a fresh `XDG_DATA_HOME` so no keyring file carried over by accident.

## What the keyring crate is now

`keyring` 4.x is no longer the library an application links. Its own documentation says applications "should not be linking to this library at all; they should instead be linking to the keyring-core library and any specific credential stores they want to use." Its `v1` feature still offers the old one-call API, but it:

- sets a process-wide default store once, in a `LazyLock`. If the Secret Service is not running at that moment, every later call fails until the process restarts, even after the person starts or unlocks it;
- gives no way to pass per-store options, such as Windows credential persistence.

So MailSave uses `keyring-core` plus one store crate per platform, which is exactly what `keyring` 4's `v1` feature wires up internally, without the global state.

## Evidence

### Linux, observed

| Situation | How it was set up | Result |
|---|---|---|
| No D-Bus session bus (this container, a server, CI) | Run the probe directly, no `DBUS_SESSION_BUS_ADDRESS` | `Store::new()` fails in under 1 ms: `PlatformFailure(zbus error: Failed to connect to address unix:path=/run/user/0/bus: No such file or directory)`. MailSave maps it to `CredentialError::Unavailable`. |
| Bus, but nothing provides the Secret Service | `dbus-run-session --config-file=<config with no service directory> -- probe` | `Store::new()` fails: `org.freedesktop.DBus.Error.ServiceUnknown: The name org.freedesktop.secrets was not provided by any .service files`. Mapped to `Unavailable`. |
| Bus with gnome-keyring auto-started but no login keyring yet | `dbus-run-session -- probe` (D-Bus activates `gnome-keyring-daemon`) | `Store::new()` succeeds. `get` says no entry. `set` fails `NoStorageAccess(NoResult)`: creating the default collection needs a prompt and there is no display. Mapped to `Unavailable`. |
| Unlocked login keyring | `dbus-run-session -- sh -c 'echo -n test-pass \| gnome-keyring-daemon --unlock --components=secrets; probe'` | Full round trip: set, get the same bytes, delete, delete again reports no entry. |
| Same keyring, locked | Keyring file from the previous row kept; `dbus-run-session -- sh -c 'gnome-keyring-daemon --start --components=secrets; probe'` | `get` and `delete` of the existing entry fail `NoStorageAccess(Prompt)`; the unlock prompt (`gcr-prompter`) could not open a display. Mapped to `Unavailable` with detail "SS error: prompt dismissed". |
| Unlocked again | As row 4 | The secret written before locking is still there and reads back exactly. |
| Wrong unlock password | `echo -n wrong \| gnome-keyring-daemon --unlock ...` | Same as locked. |

Two things matter for the design:

- **On a desktop, a locked keyring shows a prompt and the call blocks until the person answers.** Here the prompt failed at once because there was no display. All credential calls are therefore synchronous and documented as blocking; callers use a blocking thread.
- **No failure mode hung.** `Store::new()` returned within 60 ms in every case (timed in the probe), and every probe run finished well inside its 60 second `timeout`.

The committed contract tests (`tests/credentials_store.rs`) were then run against the real `OsCredentialStore`:

```bash
cargo test -p mailsave-core --test credentials_store --no-run
mkdir -p "$HOME/kr-test" && XDG_DATA_HOME="$HOME/kr-test/data" XDG_CACHE_HOME="$HOME/kr-test/cache" \
  dbus-run-session -- sh -c 'echo -n test-pass | gnome-keyring-daemon --unlock --components=secrets >/dev/null; \
  target/debug/deps/credentials_store-<hash> --include-ignored'
```

Result: 5 passed, including `the_os_store_meets_the_contract` (set, get, replace, both secret kinds, a 2000-byte token, delete) and `the_os_store_keeps_secrets_across_instances`. With the same keyring locked (`gnome-keyring-daemon --start` instead of `--unlock`), the two real-store tests failed with `Unavailable { detail: "SS error: prompt dismissed" }`, as they should. With no bus at all, `Unavailable { detail: "zbus error: Failed to connect ..." }`.

### Build cost on Linux

`zbus-secret-service-keyring-store` with the `crypto-rust` feature is pure Rust: `zbus` talks D-Bus itself and the session encryption uses RustCrypto. **No system packages are needed to build or to run the default test suite**: no `libdbus-1-dev`, no `pkg-config`, no OpenSSL. (The alternative `dbus-secret-service-keyring-store` links `libdbus` and needs `libdbus-1-dev` or a vendored copy.) `zbus` runs its own small `async-io` executor thread internally; nothing in MailSave's core uses Tokio for this.

### Windows and macOS, from source and type checks only

- Windows (`windows-native-keyring-store` 1.1.0) stores a generic credential with target name `<user>.<service>`. A secret is limited to 2560 bytes (`CRED_MAX_CREDENTIAL_BLOB_SIZE`); `set_password` converts to UTF-16 and so halves that, which is why MailSave stores UTF-8 bytes with `set_secret`. The default persistence is `Enterprise`, which roams with a roaming profile to other machines; MailSave asks for `Local`. Errors over the limit are `TooLong`, mapped to `CredentialError::TooLarge`. The `search` feature (it pulls in `regex`) is turned off.
- macOS (`apple-native-keyring-store` 1.0.3, `keychain` feature) uses the login keychain. Locked or disabled keychains map to `NoStorageAccess` (`errSecNotAvailable` -25291, `errSecInvalidKeychain` -25295 and others), item not found (-25300) to `NoEntry`.
- `cargo clippy -p mailsave-core --all-targets --target x86_64-pc-windows-gnu -- -D warnings` passed here (with `gcc-mingw-w64-x86-64` installed for the bundled SQLite). macOS could not be type-checked with the whole crate because the bundled SQLite needs the macOS SDK headers; the exact macOS code path (`apple_native_keyring_store::keychain::Store::new()` and `Entry::new_in_store`) was type-checked in a scratch crate with `cargo +1.97.0 check --target aarch64-apple-darwin`. Neither was run.

## Options considered

| Option | For | Against |
|---|---|---|
| `keyring` 4 with `v1` | One line per call | Global store fixed at first use, never retried; no per-store options; the maintainers advise against it for applications |
| **`keyring-core` 1 plus one store crate per platform** | The maintainers' recommended shape; explicit store object, no global state; per-store options; pure-Rust Linux path | Three target-specific dependencies to keep current |
| `dbus-secret-service-keyring-store` on Linux | Older, widely used | Links `libdbus`: a build dependency on every Linux machine and CI runner |
| Our own encrypted file when no store exists | Works on every machine | Forbidden by SE-1, and a key kept next to the file protects nothing |
| `secret-service` or the platform APIs directly | Fewest layers | Three hand-written platform integrations to maintain and test; the keyring-rs crates already have per-platform test suites |

## Decision

1. Use `keyring-core` 1 with `windows-native-keyring-store` 1 (no default features), `apple-native-keyring-store` 1 (`keychain`) and `zbus-secret-service-keyring-store` 1 (`crypto-rust`). Each is a target-specific dependency, so a build only compiles its own platform's store.
2. One entry per secret: service `MailSave` (`crate::PRODUCT_NAME`), user `account/<account UUID>/<kind>`, kind `password` or `oauth-refresh-token`. No email address or host in the entry name. Values are stored as UTF-8 bytes. Windows entries use `Local` persistence.
3. `OsCredentialStore` connects on first use and does not remember a failure: the next call tries again, and a connection that reports the store unavailable is dropped and reopened. Unlocking or starting the keyring never needs a restart of MailSave.
4. Every keyring error becomes a `CredentialError` without secret material. `keyring-core` has two error variants that carry the stored bytes (`BadEncoding`, `BadDataFormat`); MailSave wipes those bytes and never formats them. `CredentialError::offers_session_only()` is true for `Unavailable` and `TooLarge`: that is the user interface's cue to offer session-only storage (A13).
5. The only fallback is `SessionCredentialStore`: memory only, wiped on drop (AC-5). There is no file fallback (SE-1).
6. Secrets travel as `Secret`: redacted in `Debug` and `Display`, not `Serialize`, zeroised on drop with `zeroize`.

## Consequences

- Linux CI and developer machines need no extra packages to build or to pass `cargo test`. The real-keyring tests are `#[ignore]`d and opt-in.
- On a Linux desktop with a locked keyring, a credential call can wait for the person to answer the unlock prompt. Front ends must not call it on a UI thread.
- KDE Wallet only stores UTF-8; MailSave's secrets are UTF-8 text, so this is not a restriction.
- Windows Subsystem for Linux has no default Secret Service collection (keyring-rs issue 133). MailSave will report the store as unavailable there and offer session-only. Not tested.
- A Microsoft refresh token over 2560 bytes cannot be kept on Windows; MailSave says so and offers session-only. Typical refresh tokens are well under that, but this is not proven (see below).

## Still to prove on Windows and macOS

Each needs a real run, not a type check:

1. **Round trip.** The ignored contract tests on each platform: `cargo test -p mailsave-core --test credentials_store -- --ignored`. The GitHub-hosted `windows-latest` and `macos-latest` runners are expected (not yet verified) to give the runner user a usable Credential Manager and login keychain, so these can run in CI as their own job on those two runners. If the macOS run shows a prompt or fails with `Unavailable`, create and unlock a temporary keychain first: `security create-keychain -p <pw> test.keychain && security default-keychain -s test.keychain && security unlock-keychain -p <pw> test.keychain`.
2. **Linux in CI.** On `ubuntu-22.04`, install `gnome-keyring dbus-x11` and run the same command under `dbus-run-session -- sh -c 'echo -n test | gnome-keyring-daemon --unlock --components=secrets >/dev/null; cargo test -p mailsave-core --test credentials_store -- --ignored'`, exactly as was done here.
3. **Locked store.** macOS: `security lock-keychain` on the test keychain, then expect `Unavailable` (and check that no GUI prompt blocks the run). Windows has no "locked" Credential Manager for the signed-in user; check instead that a 2561-byte secret gives `TooLarge`.
4. **Persistence.** Windows: confirm the credential is written with `Local` persistence (for example with `cmdkey /list`, or by reading the entry's `persistence` attribute through `keyring-core`).
5. **Refresh token size.** Measure a real Microsoft 365 refresh token during the OAuth milestone (A18) against the 2560-byte Windows limit.
6. **macOS access control.** An unsigned development build and the signed release build are different "applications" to the keychain; confirm that an entry written by one build is readable by the next signed release without a prompt for every update (A32).
7. **What the person sees.** The keychain or Credential Manager entry name should be recognisable as MailSave's. Check how each platform displays service `MailSave` and user `account/<uuid>/password`.

## Not tested, and why

- KWallet and KeePassXC as Secret Service providers: not installable headlessly in a useful way here.
- A desktop unlock prompt that the person answers: no display in the container.
- WSL: not available.
