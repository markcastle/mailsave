# Server compatibility record

What MailSave has actually been run against, what was run, and what was observed. Only observations go here. Claims from vendor documentation or from reading library source belong elsewhere (for example the ADRs).

Each entry names the server version, its configuration, the date, the commands run and where the raw output is.

## Dovecot 2.3.21

- **Date:** 2026-12-18
- **Version:** `dovecot --version` printed `2.3.21 (47349e2482)`; Ubuntu 24.04 package `dovecot-imapd` / `dovecot-core` `1:2.3.21+dfsg1-2ubuntu6.5`.
- **Configuration:** throwaway instance from `spikes/imap-client/dovecot/` (template and start script). Maildir storage, passwd-file with one synthetic user, 127.0.0.1 only, port 10143 plaintext with STARTTLS offered, port 10993 implicit TLS with a throwaway test CA, `disable_plaintext_auth = no`, `auth_mechanisms = plain login`, four auto-created special-use folders (Drafts, Sent, Trash, Junk). No quota plugin, no `mail_max_size`.
- **Clients:** the M0 IMAP client spike, `async-imap` 0.12.0 and `imap-next` 0.3.4 (imap-codec 2.0.0-alpha.10), plus `io-imap` 0.12.0 for streaming, and `nc` for raw wire checks.
- **Rerun:** `spikes/imap-client/run_all.sh`. Raw output: `spikes/imap-client/results/` (`async_imap_dovecot.txt`, `imap_next_dovecot.txt`, `large.txt`, `io_imap.txt`, `dovecot.log`).
- **Context:** used for ADR 0001. Not a substitute for spike 3 (rewrite behaviour), which still has to run against Dovecot and Microsoft 365.

### Capabilities

Greeting on port 10143:

```text
IMAP4rev1 SASL-IR LOGIN-REFERRALS ID ENABLE IDLE LITERAL+ STARTTLS AUTH=PLAIN AUTH=LOGIN
```

Greeting on port 10993 (TLS): the same without `STARTTLS`.

After LOGIN:

```text
IMAP4rev1 SASL-IR LOGIN-REFERRALS ID ENABLE IDLE SORT SORT=DISPLAY THREAD=REFERENCES THREAD=REFS
THREAD=ORDEREDSUBJECT MULTIAPPEND URL-PARTIAL CATENATE UNSELECT CHILDREN NAMESPACE UIDPLUS
LIST-EXTENDED I18NLEVEL=1 CONDSTORE QRESYNC ESEARCH ESORT SEARCHRES WITHIN CONTEXT=SEARCH
LIST-STATUS BINARY MOVE SNIPPET=FUZZY PREVIEW=FUZZY PREVIEW STATUS=SIZE SAVEDATE LITERAL+
NOTIFY SPECIAL-USE
```

Not advertised in this configuration: `UTF8=ACCEPT`, `APPENDLIMIT`, `QUOTA`, `AUTH=XOAUTH2`.

### Observed behaviour

| Area | What was run | What happened |
|---|---|---|
| Transports | LOGIN, CAPABILITY, LOGOUT over plain TCP, STARTTLS then rustls, implicit rustls, implicit OpenSSL 3.0.13 | All four worked with both client libraries. TLS version not recorded. |
| Authentication | `LOGIN`; `AUTHENTICATE PLAIN` without initial response | Both worked. |
| Greeting | First connection after starting Dovecot, seen with `nc` | Two lines: `* OK Waiting for authentication process to respond..` and then `* OK [CAPABILITY ...] Dovecot (Ubuntu) ready.` Later connections sent only the second. Quirks case 14. |
| NAMESPACE | `NAMESPACE` | `* NAMESPACE (("" "/")) NIL NIL`. Quirks case 15. |
| LIST | `LIST "" "*"` and `LIST (SPECIAL-USE) "" "*"` | Plain LIST already carries `\Drafts`, `\Sent`, `\Trash`, `\Junk` next to `\HasNoChildren`. Delimiter `/`. |
| Folder names | `CREATE` with a modified UTF-7 name, a raw UTF-8 name, and raw Latin-1 bytes in a literal | `Spike-&AOk-t&AOk-` created. Raw UTF-8 `Spike-Café` and raw `Spike-Caf\xE9` both refused with `NO Mailbox name is not valid mUTF-7`. |
| APPEND | Seven synthetic messages with `(\Flagged \Answered $SpikeKeyword)` and `"01-Feb-2020 12:34:56 +0100"` | Every APPEND got `OK [APPENDUID <uidvalidity> <uid>]`. A 52,428,800-byte message was accepted. |
| NUL in APPEND | NUL inside an ordinary literal; NUL inside `literal8` (`~{n}`, BINARY) | Both accepted. |
| Flags | `UID FETCH (FLAGS)` after APPEND | `\Answered \Flagged $SpikeKeyword` kept, plus `\Recent`. |
| INTERNALDATE | `UID FETCH (INTERNALDATE)` | Same instant returned in `+0000`: `"01-Feb-2020 11:34:56 +0000"`. The original zone offset is not kept. |
| RFC822.SIZE | `UID FETCH (RFC822.SIZE BODY.PEEK[])` | Matched the fetched byte count on every message. |
| Body bytes | `UID FETCH (BODY.PEEK[])`, SHA-256 compared with what was appended | Identical: CRLF message, 8-bit header bytes (`0xE9`, `0xFF 0xFE`, UTF-8), no final newline, one 200,000-byte line, 50 MiB message. Changed: bare LF returned as CRLF (lone CR kept); NUL returned as `0x80`, for both literal kinds. Confirmed on the wire with `nc`. |
| `\Seen` | FLAGS after `BODY.PEEK[]` on every message | `\Seen` not set. |
| EXAMINE | `EXAMINE` | `OK [READ-ONLY]`. |

### mailsave-core IMAP adapter, 2026-12-19

- **Date:** 2026-12-19
- **Version:** the same package; `dovecot --version` printed `2.3.21 (47349e2482)`.
- **Configuration:** throwaway instance from `tests/servers/dovecot/` (template and start script). Maildir storage, passwd-file with two synthetic users, 127.0.0.1 port 11143 only, no TLS listener, `disable_plaintext_auth = no`, `auth_mechanisms = plain login cram-md5`, separator `/`, four auto-created special-use folders.
- **Client:** the `mailsave_core::imap` adapter (read-only operations) on `imap-next` 0.3.4, `imap-codec` 2.0.0-alpha.10, `imap-types` 2.0.0-alpha.8. Test mail was seeded with raw `CREATE` and `APPEND` lines by the test itself, and a few facts were checked with `nc`.
- **Rerun:** `tests/servers/dovecot/start.sh`, then `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test imap_dovecot -- --ignored`. Eight tests passed.

Greeting on port 11143 in this configuration:

```text
IMAP4rev1 SASL-IR LOGIN-REFERRALS ID ENABLE IDLE LITERAL+ AUTH=PLAIN AUTH=LOGIN AUTH=CRAM-MD5
```

| Area | What was run | What happened |
|---|---|---|
| Sign-in | `LOGIN`; `AUTHENTICATE PLAIN` and `AUTHENTICATE CRAM-MD5`, both without an initial response | All three worked. The tagged OK carried the post-login `[CAPABILITY ...]` list every time, so no `CAPABILITY` command was needed after sign-in. |
| Wrong password | `LOGIN`, `AUTHENTICATE PLAIN` and `AUTHENTICATE CRAM-MD5` with another account's password | All three were refused. For `LOGIN` the line was `NO [AUTHENTICATIONFAILED] Authentication failed.` (seen with `nc`); the text for the other two was not recorded. Refusals took visibly longer than successful sign-ins (not timed). |
| Two accounts | `alice` and `bob` signed in at the same time, each ran `LIST "" *` | Each saw only its own folders (acceptance test A01 at the adapter layer). |
| Placeholder greeting | A connection with `nc` several minutes after the server was started, with other connections before it | Two greeting lines, `* OK Waiting for authentication process to respond..` first (quirks case 14). So it is not limited to the very first connection after a start. |
| LIST | `LIST "" *` after creating `Inv/Nested/Deep/Deeper` and others | Names without special characters are sent as atoms, including a modified UTF-7 name (`Projects/Entw&APw-rfe`); names with spaces are quoted. A parent that was never created itself is listed as `(\Noselect \HasChildren)`. Quirks case 32 is this output. |
| Non-selectable parent | `EXAMINE "Inv/Nested"` | `NO Mailbox doesn't exist: Inv/Nested`. |
| Unicode folder name | `CREATE` with the modified UTF-7 form of `Inv/Entwürfe 日本語 ☺`, then `LIST` | Listed with exactly the bytes this crate's encoder produced. |
| EXAMINE | `EXAMINE` on folders with and without mail | `FLAGS`, `OK [PERMANENTFLAGS ()] Read-only mailbox.`, `EXISTS`, `RECENT`, `OK [UNSEEN n]` when applicable, `OK [UIDVALIDITY n]`, `OK [UIDNEXT n]`, tagged `OK [READ-ONLY]`. Switching folders adds `OK [CLOSED] Previous mailbox closed.` |
| STATUS | `STATUS "Inv/Mail" (MESSAGES UIDNEXT UIDVALIDITY)` | Same UIDVALIDITY and UIDNEXT as EXAMINE reported. |
| UID list | `UID FETCH 1:* UID`; also on an empty folder, with `nc` | One `FETCH (UID n)` per message; on the empty folder a plain tagged OK with no data. |
| Metadata | `UID FETCH <set> (UID FLAGS INTERNALDATE RFC822.SIZE)` in batches | Flags and keywords as appended (`$Forwarded`, `MyKeyword`), plus `\Recent` on every message in an `EXAMINE` session. INTERNALDATE in `+0000`. RFC822.SIZE equal to the fetched byte count. |
| Missing UID | `UID FETCH 999 ...` for a UID that does not exist | Tagged OK with no data. |
| Bodies | `UID FETCH n (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])`, compared byte for byte with what was appended | Identical for a plain CRLF message, a message with 8-bit header bytes and no final newline, and a 200 KiB message. |
| `\Seen` | Flags before and after `BODY.PEEK[]` on every message, and again in a fresh session | Unread messages stayed unread. |
| Size ceiling | The 200 KiB message with the adapter's ceiling at 100 KiB and at 1 KiB | Refused as too large both times; the next fetch on the same session worked. |
| Commands sent | The adapter's audit over all of the above | Only `AUTHENTICATE`, `LOGIN`, `NAMESPACE`, `LIST`, `EXAMINE`, `STATUS`, `UID FETCH`, `NOOP`, `LOGOUT`. |

Not observed here: TLS of any kind, `XLIST` (Dovecot does not offer it), `LOGINDISABLED`, any malformed response (Dovecot sent none), `UTF8=ACCEPT`, a mailbox with more than four messages.

### The `mailsave` program, 2026-12-19

- **Date:** 2026-12-19
- **Version and configuration:** the same instance as the previous entry (Dovecot 2.3.21 from `tests/servers/dovecot/`, port 11143, no TLS listener, two synthetic users).
- **Client:** the `mailsave` command-line program (debug build), which goes through `mailsave_core::connection`: name lookup, TCP, the account's security profile, greeting, capabilities, sign-in, then read-only commands. Test mail was put there by the test with raw `CREATE` and `APPEND` lines.
- **Rerun:** `tests/servers/dovecot/start.sh`, then `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_dovecot -- --ignored`. Two tests passed.

| Area | What was run | What happened |
|---|---|---|
| No encryption offered | `mailsave accounts test` on an account set to Strict with STARTTLS | The plaintext exchange before TLS showed no `STARTTLS` capability (the instance has `ssl = no`). MailSave stopped in the TLS phase, named Plaintext as the only profile that would work, and sent neither a sign-in nor any other command (A26). |
| Plaintext profile | The same account after `accounts edit --security plaintext --accept-plaintext-risk` | All seven phases passed. The greeting text was `Dovecot (Ubuntu) ready.` and 38 capabilities were advertised after sign-in. |
| Sign-in on an unencrypted link | Automatic choice of mechanism with `AUTH=PLAIN AUTH=LOGIN AUTH=CRAM-MD5` offered | `AUTHENTICATE CRAM-MD5` was used, so the password itself did not cross the wire. |
| Wrong password | `alice`'s account with `bob`'s password | Refused at the sign-in phase; one attempt. |
| Two accounts | `mailsave folders --inventory` for `alice` and for `bob` | Each listed its own folders only, with its own message counts (A01). |
| Folder roles | The folder list | `Sent`, `Drafts`, `Trash` and `Junk` reported with the role from the server's special-use attribute on plain `LIST`. |
| Inventory | `EXAMINE` and `UID FETCH` on every folder | A folder with two appended messages reported 2 messages and an announced size equal to the bytes appended (372). Every `EXAMINE` was confirmed `[READ-ONLY]`. Empty folders needed no `UID FETCH`. |
| Commands sent | The program's own report of the session | Connection test: `AUTHENTICATE`, `NAMESPACE`, `LIST`, `LOGOUT`. Inventory: the same plus `EXAMINE` and `UID FETCH`. No `CAPABILITY` command was needed: the greeting and the sign-in answer both carried the list. |

Not observed here: TLS of any kind against Dovecot (the TLS paths of the program were run only against the test suite's own in-process servers, which are not a real server product), name lookup of a real host name (the server is addressed by IP), more than two messages in a folder, Windows or macOS.

### Backup, 2026-12-19

- **Date:** 2026-12-19
- **Version and configuration:** the same instance (Dovecot 2.3.21 from `tests/servers/dovecot/`, port 11143, no TLS listener), now with three more synthetic users for the backup tests and with `rawlog_dir` set, so that the server writes every session's commands to a file.
- **Client:** the backup engine (`mailsave_core::backup`) and the `mailsave backup` command, debug builds, on the Plaintext profile.
- **Mail:** the synthetic A02 corpus of `crates/mailsave-core/tests/common/corpus.rs`: 1,023 messages in 12 folders. It was put on the server, and read back as the truth to compare with, by raw IMAP over `std::net` that shares no code with MailSave.
- **Rerun:** `sudo tests/servers/dovecot/start.sh`, then `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test backup_dovecot -- --ignored` and `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_backup_dovecot -- --ignored`. Three tests passed.

| Area | What was run | What happened |
|---|---|---|
| Whole mailbox | A first backup of the corpus | 1,023 messages stored, 0 failed, about 3 seconds including verification. Every archived `.eml` file equals, byte for byte and by SHA-256, what a raw `UID FETCH (BODY.PEEK[])` returns; flags (without `\Recent`), internal dates and the number of occurrences per folder match |
| What Dovecot changes on delivery | The corpus as appended against the corpus as fetched back | 1,021 messages identical. Two changed, as recorded before: bare LF line ends came back as CRLF, and a NUL byte came back as `0x80`. The 8-bit header bytes, the message with no final newline, the 5,000-character line, the 2-byte message (`CRLF` only) and the 1, 2 and 5 MiB messages were unchanged |
| Folder names | Folders created as modified UTF-7: `Gr&APwA3w-e`, `&ZeVnLIqe-`, `Archiv/&AMQ-rzte &- Co` | Listed back the same; MailSave shows them as `Grüße`, `日本語` and `Archiv/Ärzte & Co` and stores the exact wire bytes |
| Nested and empty folders | `Projects`, `Projects/2026`, `Projects/2026/Q4`, `Empty` | A parent with mail of its own is selectable and was backed up. An empty folder needs only `EXAMINE` |
| Special-use folders | `Sent`, `Trash`, `Junk` (auto-created) | Archived with the roles from the server's attributes |
| Flags and keywords | `\Seen`, `\Flagged`, `\Answered`, `\Draft`, `\Deleted`, `$Label1`, `$Forwarded`, `NonJunk` set at `APPEND` | All returned and archived. `\Deleted` messages are listed and fetched like any other until someone expunges them |
| `\Recent` | Flags seen by MailSave's read-only sessions | Dovecot reports `\Recent` on messages no read-write session has seen. A second backup recorded no flag change because of it |
| Read state | Flags of every message before and after the backups, read raw | Unchanged. `BODY.PEEK[]` did not set `\Seen` on any message |
| Rerun | A second backup with nothing changed | 0 stored. The server's log shows no body fetch at all: only `EXAMINE`, the UID list and metadata |
| Changes between runs | Two messages appended, one message's flags replaced with `UID STORE`, one deleted with `UID EXPUNGE`, then a third backup | Exactly two bodies fetched, one flag update recorded, the deleted message kept in the archive and marked as gone from the server |
| Commands | Dovecot's own session logs (`rawlog_dir`) for exactly the sessions MailSave opened | Only `NAMESPACE`, `LIST`, `EXAMINE`, `UID FETCH` and `LOGOUT` after sign-in. Every body fetch asked for `BODY.PEEK[]`; `BODY[]` without `PEEK` never appears |
| Faults on the wire | A proxy in front of Dovecot that cut one connection in the middle of a message literal, stalled the next after 100,000 bytes, and ended the third early after 70,000 bytes | 30 of 30 messages stored with the right bytes over four connections; three reads repeated; every message's `\Seen` as before |
| Session logs | `rawlog_dir = <dir>/%u` | One `.in` and one `.out` file per session, written after sign-in, so the sign-in command itself is not in them. The directory must exist and belong to the mail user |

Not observed here: TLS of any kind against Dovecot, a UIDVALIDITY change made by Dovecot itself (the tests change it on the in-memory account only), throttling (Dovecot sent none), quota, a mailbox larger than about 10 MB, Windows or macOS.

### Restore and migration, 2026-12-20

- **Date:** 2026-12-20
- **Version and configuration:** the same instance (Dovecot 2.3.21 from `tests/servers/dovecot/`, port 11143, no TLS listener), with six more synthetic users.
- **Client:** the `mailsave restore` and `mailsave migrate` commands, debug build, on the Plaintext profile.
- **Mail:** the synthetic A02 corpus (1,023 messages in 12 folders), and two small hand-made mailboxes. What each account held before and after was read by raw IMAP that shares no code with MailSave.
- **Rerun:** `sudo tests/servers/dovecot/start.sh`, then `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-cli --test cli_restore_dovecot -- --ignored`. Three tests passed.

| Area | What was run | What happened |
|---|---|---|
| Whole mailbox into an empty account | `mailsave migrate` of the corpus from one user to another, with Trash, Junk and messages marked as deleted included | 1,023 messages added in about 5 seconds, 0 failed. In every folder the destination holds the same number of messages with the same SHA-256, the same flags (without `\Deleted`, which MailSave never sets at a destination) and the same internal date as the source. All 1,023 came back byte for byte (V4) |
| `APPENDUID` | Capability `UIDPLUS` | Every `APPEND` was answered with `APPENDUID`, so each new message's UID was known without looking for it |
| Folder creation | Nested folders and modified UTF-7 names created with `CREATE` | `Archiv/Ärzte & Co` was created in one `CREATE`; Dovecot made the parent `Archiv` itself, as a folder that only groups. Names listed back identically |
| Internal dates and flags | Set in `APPEND`, read back raw | Kept exactly, keywords (`$Label1`, `$Forwarded`, `NonJunk`) included |
| Rerun | The same migration again | 0 added; 1,023 recognised from MailSave's record and confirmed present |
| An archive moved elsewhere | The archive directory copied, then verified and restored into a third user by a MailSave with its own data folder that had never seen the source account | Restored in full, same comparison as above. Dovecot's session log directory for the source user gained no session |
| A partly filled account | Source: one message twice, two others, a second folder. Destination before: one copy of the repeated message, one of the others under different flags, mail and a folder of its own | 3 added, 2 recognised by content. The destination's earlier messages kept their UIDs, flags, dates and bytes; the message with different flags was left as it was and reported. Two copies of the repeated message afterwards, not one and not three |
| A NUL byte in a message | An archive made from the tests' own server (Dovecot stores no NUL), restored into Dovecot | Sent as a binary literal (`~{n}`, capability `BINARY`) and accepted. Dovecot stored `0x80` in place of the NUL, as it does on delivery. MailSave reported that message as equivalent (V3) and the other as exact (V4), and a rerun recognised both |
| Commands at the destination | Dovecot's own session logs for exactly the sessions MailSave opened | After sign-in only `NAMESPACE`, `LIST`, `STATUS`, `EXAMINE`, `UID FETCH`, `CREATE`, `APPEND` and `LOGOUT`. No `SELECT`, `STORE`, `EXPUNGE`, `DELETE`, `COPY` or `MOVE` |

Not observed here: a destination without `UIDPLUS` (only on the tests' own server), a quota, an `APPENDLIMIT`, a server that drops keywords or changes dates, a destination with `.` as its separator (the mapping is tested without a server), a lost answer to an `APPEND` on a real server (only on the tests' own server), TLS, Microsoft 365, Gmail, Windows or macOS.

## In-process test servers (not a server product)

The TLS behaviour of the engine and of the `mailsave` program is tested against servers the test suite starts itself on 127.0.0.1 (`crates/mailsave-core/tests/tls_support`): rustls for TLS 1.2 and 1.3, the vendored OpenSSL 3.5 for TLS 1.0, 1.1 and old cipher suites, with certificates made at test time. They prove MailSave's side of each case (old protocol, self-signed, expired, wrong name, changed certificate, STARTTLS not offered, no TLS). They say nothing about how a real old server product behaves, and are listed here only so that nobody reads those tests as compatibility with one.
