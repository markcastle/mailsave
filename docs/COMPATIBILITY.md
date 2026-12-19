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
- **Rerun:** `tests/servers/dovecot/start.sh`, then `MAILSAVE_TEST_DOVECOT=127.0.0.1:11143 cargo test -p mailsave-core --test imap_dovecot`. Eight tests passed.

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
