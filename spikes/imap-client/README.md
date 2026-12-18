# Spike: IMAP client library (M0 spike 1)

Throwaway experiments behind [ADR 0001](../../docs/adr/0001-imap-client-library.md). Nothing here is product code. It uses `anyhow`, `unwrap` and `println!` freely and is excluded from the MailSave workspace (it has its own `[workspace]` table and `Cargo.lock`).

Candidates exercised:

| Crate | Version | How it is driven here |
|---|---|---|
| `async-imap` (on `imap-proto`) | 0.12.0 (imap-proto 0.17.0) | Its own `Client` / `Session` over any tokio stream, `runtime-tokio` feature |
| `imap-next` (on `imap-codec` / `imap-types`) | 0.3.4 (imap-codec 2.0.0-alpha.10, imap-types 2.0.0-alpha.8) | The sans-I/O `client::Client` state machine, driven by our own loop in `src/next_driver.rs`. Default `stream` feature off. |
| `io-imap` (on `imap-codec`) | 0.12.0 | Its I/O-free coroutines (streaming FETCH and APPEND only), over blocking std sockets |

## What is where

```text
Cargo.toml            pinned candidate versions
dovecot/              throwaway Dovecot config template, start.sh, stop.sh
src/lib.rs            shared helpers: synthetic credentials, SHA-256, peak RSS, byte diff
src/msgs.rs           hostile but legal synthetic messages (bare LF, NUL, 8-bit header, ...)
src/transport.rs      plain TCP, STARTTLS-then-rustls, implicit rustls, implicit OpenSSL
src/next_driver.rs    ~150-line driver for imap-next over any AsyncRead + AsyncWrite
src/fake_server.rs    scripted fake IMAP server replaying tests/fixtures/quirks/*.imap
src/bin/async_imap_dovecot.rs   points 1, 2, 3, 6 for async-imap against Dovecot
src/bin/imap_next_dovecot.rs    points 1, 2, 3, 6 for imap-next against Dovecot
src/bin/large.rs      point 4: 50 MiB FETCH and APPEND, one operation per process, peak RSS
src/bin/io_imap.rs    point 4 for io-imap: streaming FETCH/APPEND, plus its mailbox-name handling
src/bin/quirk.rs      point 5: one transcript against one library, then a follow-up NOOP
run_quirks.sh         every transcript against both libraries
run_all.sh            everything, from a fresh Dovecot, into results/
results/              output of the last run_all.sh (2026-12-18)
```

## Rerun

Everything runs on localhost only, with synthetic users and synthetic mail. Nothing contacts an outside mail server.

```bash
apt-get update && apt-get install -y dovecot-imapd   # Ubuntu 24.04 gives Dovecot 2.3.21
cd spikes/imap-client
export CARGO_TARGET_DIR=/home/user/.targets/spike-imap
./run_all.sh
```

`run_all.sh` stops any earlier spike Dovecot, deletes `/tmp/mailsave-spike-dovecot`, starts a fresh one, builds all binaries in release mode, runs each experiment into `results/`, copies the Dovecot log and stops Dovecot again.

To run pieces by hand:

```bash
dovecot/start.sh                     # 127.0.0.1:10143 plain + STARTTLS, 127.0.0.1:10993 implicit TLS
cargo run --release --bin async_imap_dovecot
cargo run --release --bin imap_next_dovecot
cargo run --release --bin large -- setup 50
cargo run --release --bin large -- imap-next fetch 50 10    # with a 10 MiB response limit
cargo run --release --bin io_imap -- dovecot 50
./run_quirks.sh                      # or: CRLF_RELAXED=1 ./run_quirks.sh, ./run_quirks.sh --features next-utf8
dovecot/stop.sh
```

### The Dovecot test instance

`dovecot/start.sh [rundir]` (default `/tmp/mailsave-spike-dovecot`):

- writes a passwd-file with one synthetic user, `spike` / `spike-pass`, mail owned by the unprivileged `dovenull` user, Maildir under the run directory;
- creates a throwaway test CA and a `localhost` leaf certificate with `openssl` (rustls rejects a self-signed certificate used directly as the server certificate, so a separate CA is needed);
- renders `dovecot.conf.template` and starts `dovecot -c <rundir>/dovecot.conf`.

The config listens on 127.0.0.1 only, allows plaintext LOGIN (`disable_plaintext_auth = no`) so that the plaintext profile can be tested, and offers STARTTLS on the plain port. `dovecot/stop.sh` runs `doveadm stop` for that instance. The run directory, certificates and keys are never committed.

Port numbers can be changed with `PORT=... TLSPORT=...`, but the experiment binaries assume the defaults.

## Notes on the code

- `next_driver.rs` is the important piece of evidence for transport independence: imap-next's own `stream::Stream` only takes a `TcpStream` plus an optional rustls connection, but its state machine runs over any stream with this small loop. It also shows two things the MailSave adapter has to do itself: recognise a tagged completion that failed to parse (by matching our tag at the start of the discarded bytes), and keep going after a malformed response.
- `async_imap_dovecot.rs` contains `raw_append`, the workaround for `Session::append` discarding the tagged response code: `run_command`, `read_response` until the continuation, write the literal through `get_mut`, then `read_response` until the tagged `Done`.
- `quirk.rs` uses `run_command_and_check_ok("NOOP")` for async-imap rather than `Session::noop`, because `Session::noop` returned `Ok(())` on a connection whose reader had already shut down (seen in `results/async_imap_dovecot.txt`, NAMESPACE section).
