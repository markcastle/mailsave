# Test servers

Scripts that start real mail servers for integration tests. Everything here is for a throwaway instance on the loopback interface with synthetic users and synthetic mail. Nothing in this folder may ever point at a real mail server.

## Dovecot

`dovecot/start.sh` starts a Dovecot that the IMAP adapter tests in `crates/mailsave-core/tests/imap_dovecot.rs` run against. Those tests are opt-in: without the environment variable below they return at once, so `cargo test` passes on a machine without Dovecot.

```bash
sudo apt-get install -y dovecot-imapd
```

```bash
sudo tests/servers/dovecot/start.sh
```

```bash
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test imap_dovecot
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

In CI on Linux: install the package, run `start.sh`, run the test command above with the variable set, run `stop.sh`.

The older `spikes/imap-client/dovecot/` scripts belong to the M0 spike and are kept with it; they use a different port (10143) and one user.
