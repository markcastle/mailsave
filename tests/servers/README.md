# Test servers

Scripts that start real mail servers for integration tests. Everything here is for a throwaway instance on the loopback interface with synthetic users and synthetic mail. Nothing in this folder may ever point at a real mail server.

## Dovecot

`dovecot/start.sh` starts a Dovecot for two sets of tests:

- the IMAP adapter tests in `crates/mailsave-core/tests/imap_dovecot.rs`;
- the end-to-end tests of the `mailsave` program in `crates/mailsave-cli/tests/cli_dovecot.rs`.

Both are marked `#[ignore]`, so a plain `cargo test` reports them as ignored, never as passed, on a machine without Dovecot. Run them with `--ignored` and the address of the server:

```bash
sudo apt-get install -y dovecot-imapd
```

```bash
sudo tests/servers/dovecot/start.sh
```

```bash
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test imap_dovecot -- --ignored
```

```bash
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_dovecot -- --ignored
```

```bash
sudo tests/servers/dovecot/stop.sh
```

What the instance looks like:

- Listens on `127.0.0.1:11143` only (`PORT=...` changes the port), without TLS. The adapter under test takes a connected stream; TLS is tested with its own module.
- Two users from a passwd-file: `alice` / `alice-synthetic-pass` and `bob` / `bob-synthetic-pass`. Two accounts on one server are what acceptance test A01 needs.
- Sign-in mechanisms `PLAIN`, `LOGIN` and `CRAM-MD5`.
- Maildir storage under the run directory (default `/tmp/mailsave-test-dovecot`), hierarchy separator `/`, and four auto-created special-use folders: Drafts, Sent, Trash, Junk.
- `start.sh` wipes the run directory every time, so the mailboxes start empty. The tests seed what they need and skip seeding when it is already there, so they can be re-run against the same instance.

The start script needs root because Dovecot's master process drops privileges itself; mail is owned by the unprivileged `dovenull` user the package creates.

CI does all of this in its `mail-server` job (`.github/workflows/ci.yml`), which also runs the credential store contract against a headless keyring.

## Servers started by the tests themselves

The TLS tests need servers with good, bad and old encryption. Those are started inside the test process on `127.0.0.1` by `crates/mailsave-core/tests/tls_support`, with certificates made at test time, so they need nothing installed. They answer like a very small IMAP server with one empty folder. The end-to-end tests of the `mailsave` program use them too (`crates/mailsave-cli/tests/cli_security.rs`).

The older `spikes/imap-client/dovecot/` scripts belong to the M0 spike and are kept with it; they use a different port (10143) and one user.
