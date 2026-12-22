# Test servers

Scripts that start real mail servers for integration tests. Everything here is for a throwaway instance on the loopback interface with synthetic users and synthetic mail. Nothing in this folder may ever point at a real mail server.

## Dovecot

`dovecot/start.sh` starts a Dovecot for five sets of tests:

- the IMAP adapter tests in `crates/mailsave-core/tests/imap_dovecot.rs`;
- the end-to-end tests of the `mailsave` program in `crates/mailsave-cli/tests/cli_dovecot.rs`;
- the backup engine tests in `crates/mailsave-core/tests/backup_dovecot.rs` (the synthetic A02 mailbox, reruns, and a proxy that breaks connections);
- the backup through the `mailsave` program in `crates/mailsave-cli/tests/cli_backup_dovecot.rs`;
- restore and migration through the `mailsave` program in `crates/mailsave-cli/tests/cli_restore_dovecot.rs` (acceptance tests A03, A04 and A05).

All are marked `#[ignore]`, so a plain `cargo test` reports them as ignored, never as passed, on a machine without Dovecot. Run them with `--ignored` and the address of the server:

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
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test backup_dovecot -- --ignored
```

```bash
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_backup_dovecot -- --ignored
```

```bash
MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_restore_dovecot -- --ignored
```

```bash
sudo tests/servers/dovecot/stop.sh
```

What the instance looks like:

- Listens on `127.0.0.1:11143` only (`PORT=...` changes the port), without TLS. The adapter under test takes a connected stream; TLS is tested with its own module.
- Sixteen users from a passwd-file, each with the password `<name>-synthetic-pass`: `alice` and `bob` (two accounts on one server are what acceptance test A01 needs); `carol`, `dave` and `erin` for the backup tests, one user per test file so that the files can run at the same time; and `frank`, `grace`, `heidi`, `ivan`, `judy` and `ken` for the restore and migration tests (`frank` and `ivan` are read from, the others are restored into), one set per test so that they can run at the same time; and `laura` and `mike` for the rerun and flag sync test (`laura` is read from, `mike` is restored into); and `nina`, `oscar` and `peggy` for the test that migrates one mailbox both ways and compares the results (`nina` is read from, `oscar` gets her mail through an archive, `peggy` directly).
- The server writes its own record of every session under `<run directory>/rawlog/<user>/`: a `.in` file with what the client sent and a `.out` file with what the server answered. The backup tests read the `.in` files of the sessions MailSave opened and check that only reading commands are in them. The restore tests do the same for the destination: only reading commands, `CREATE` and `APPEND`, and never `SELECT`. Set `MAILSAVE_TEST_DOVECOT_DIR` if the run directory is not the default.
- The backup tests empty their own user's mailbox and fill it again each time, with a few lines of raw IMAP that share no code with MailSave (`crates/mailsave-core/tests/common/corpus.rs`).
- Sign-in mechanisms `PLAIN`, `LOGIN` and `CRAM-MD5`.
- Maildir storage under the run directory (default `/tmp/mailsave-test-dovecot`), hierarchy separator `/`, and four auto-created special-use folders: Drafts, Sent, Trash, Junk.
- `start.sh` wipes the run directory every time, so the mailboxes start empty. The tests seed what they need and skip seeding when it is already there, so they can be re-run against the same instance.

The start script needs root because Dovecot's master process drops privileges itself. Run through `sudo`, the mail and the session logs belong to the user who called it, so that the tests can read the logs; run directly as root, they belong to the unprivileged `dovenull` user the package creates.

CI does all of this in its `mail-server` job (`.github/workflows/ci.yml`), which also runs the credential store contract against a headless keyring.

## Servers started by the tests themselves

The backup commands are also tested against a very small IMAP server that the tests start themselves (`crates/mailsave-core/tests/common/mini_imap.rs`): plain `std::net`, a mailbox in memory, and its own list of every command it received. It is what lets `mailsave backup` be run end to end, cut off mid-message and killed on every platform without a mail server installed. It also takes `CREATE` and `APPEND`, with or without `UIDPLUS`, and can store an appended message and then cut the connection before answering, which is how the restore tests (`crates/mailsave-cli/tests/cli_restore.rs`) provoke an `APPEND` whose outcome is unknown. It is a test tool, not evidence about any real server.

The TLS tests need servers with good, bad and old encryption. Those are started inside the test process on `127.0.0.1` by `crates/mailsave-core/tests/tls_support`, with certificates made at test time, so they need nothing installed. They answer like a very small IMAP server with one empty folder. The end-to-end tests of the `mailsave` program use them too (`crates/mailsave-cli/tests/cli_security.rs`).

The older `spikes/imap-client/dovecot/` scripts belong to the M0 spike and are kept with it; they use a different port (10143) and one user.
