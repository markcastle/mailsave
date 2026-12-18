# Spike: legacy TLS backend and security profiles

Throwaway code for M0 spike 2. The decision and the full evidence are in [ADR 0002](../../docs/adr/0002-tls-backends-and-security-profiles.md). This README only says how to rerun it.

## What it is

- A small library (`src/`) in the shape proposed for `mailsave-core::tls`: one `connect()` that takes a TCP stream, the endpoint's wrapping (implicit TLS or STARTTLS) and the account's security profile, and returns a boxed stream plus what was negotiated, or one classified failure.
- `probe`: runs a matrix of about 50 connections against local test servers and prints a markdown table with the expected and observed result of each. Exit code 1 if any expectation fails.
- `fake-imapd`: a test-only IMAP-ish server on the vendored OpenSSL, for things the distro `openssl s_server` cannot do (3DES, RC4, 512-bit DH, IMAP STARTTLS, STARTTLS response injection).
- `scripts/no-ri-server.py`: a tlslite-ng server with no RFC 5746 support, plus an impostor that presents the pinned certificate without its private key.

## Run it

Needs cargo, the `openssl` command line tool, perl and make (for the vendored OpenSSL build) and python3 with venv.

```bash
cd spikes/legacy-tls
scripts/run.sh
```

It generates fresh certificates and keys in a temp directory, builds, starts every server on 127.0.0.1 ports 19001 to 19031, runs the probe twice (with and without the OpenSSL legacy provider), and cleans up. No private key is ever written inside the repository; `.gitignore` is a safety net. Nothing outside 127.0.0.1 is contacted, except PyPI for tlslite-ng.

Options:

- `TRUST_MODE=extra-root scripts/run.sh` passes the test CA to the OS verifier as an extra anchor instead of through `SSL_CERT_FILE` (what the Windows and macOS CI jobs do).
- `PROBE=/path/to/probe` runs another build of the probe, for example the x86_64 half of a macOS universal binary.
- `probe CERTDIR --os-store-check HOST:443` does one Strict handshake against a publicly trusted server. Only for CI.
- `cargo build --release --no-default-features` builds without the legacy backend, to compare binary size; Legacy TLS accounts then fail with `LegacyBackendMissing`.

The default target directory is `/home/user/.targets/spike-tls`; set `CARGO_TARGET_DIR` to change it.

## Files

| Path | What |
|---|---|
| `src/profile.rs` | Security profile as two choices: transport (modern, legacy) and trust (system, pinned) |
| `src/cert.rs` | Certificate summary for the SEC-4 dialog and our own diagnosis of what is wrong with it |
| `src/failure.rs` | One failure type, the error classification for both libraries, the suggested profile |
| `src/strict.rs` | rustls backend, platform verifier, pinned verifier |
| `src/legacy.rs` | Vendored OpenSSL backend |
| `src/starttls.rs` | IMAP STARTTLS, required, with the PREAUTH and injection checks |
| `src/connect.rs` | The single entry point |
| `ci/tls-spike.yml` | The GitHub Actions job that proves this on Windows and macOS. Not run yet. |
| `evidence/` | Raw output of `scripts/run.sh` on Linux x64, 2026-12-18 |
