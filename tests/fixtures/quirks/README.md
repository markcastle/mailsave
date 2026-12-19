# Quirks corpus (spec LG-10)

Recorded and synthetic odd server behaviour, replayed by a scripted fake server so the IMAP adapter can be tested without the server that produced it. Every interoperability bug adds a case here.

All content is synthetic. No real mailbox, address or credential appears in any file.

## Format

One `.imap` file per case. One directive per line:

| Directive | Meaning |
|---|---|
| `# text` | Comment. The first line says what the case is about. |
| `# scenario: NAME` | Which client flow the case is about: `fetch`, `list`, `namespace`, `examine`, `inventory`, `login`, `cram-md5`, `xoauth2`, `preauth` or `append`. Informational; the test for the case decides what is run. |
| `# expect-body: BYTES` | The exact `BODY[]` bytes a correct client must hand back (escaped as below). |
| `S: text` | Server sends `text` followed by CRLF. `{tag}` becomes the tag of the last client command. `{len:next}` becomes `{N}`, where N is the byte length of the next `SR:` line. |
| `SR: text` | Server sends `text` with no CRLF added (literal data, or lines with odd endings). |
| `C: TEXT` | Server reads one client command line and remembers its tag. The command, without its tag, must start with `TEXT` (ignoring case, and ignoring a leading `UID `). So `C: FETCH` accepts any FETCH or UID FETCH, and `C: FETCH 1:* UID` only that exact command. Anything else fails the test. |
| `C+: TEXT` | Like `C:`, but if the command announces a literal (`{N}`), the server sends a continuation, reads the literal, and treats the whole thing as one command. Use it when the client has to send a name or password that needs a literal. |
| `CL: WORD` | Server reads one client line of literal or SASL data; the tag is not updated. `WORD` is only a label. |
| `WAIT n` | Server does nothing for `n` seconds (Tokio time, so tests with paused time do not really wait). |
| `HANG` | Server sends nothing more and keeps the connection open until the client closes it. |
| `CLOSE` | Server closes the connection. |

Escapes in `S:`, `SR:` and `expect-body`: `\r`, `\n`, `\0`, `\xNN`, `\\`.

Two things happen without being in a script:

- A `CAPABILITY` command is always answered, with the capability list the script most recently sent. MailSave asks for capabilities on its own when the server did not volunteer them (IM-1), and the older cases were recorded before that.
- After the script ends the fake server answers any further command with `{tag} OK fake fallback` (and `LOGOUT` with `* BYE` plus a tagged OK), so a client that survived the odd response can show it by completing a `NOOP`.

The parser and the fake server are in `crates/mailsave-core/tests/common/imap_fake.rs`. Every case is replayed against the adapter by `crates/mailsave-core/tests/imap_quirks_corpus.rs` (the `APPEND` cases 18 to 20 by `crates/mailsave-core/src/imap/driver_tests.rs`, because the read-only session cannot send an `APPEND`). A test in that file fails when a `.imap` file here has no test, so adding a case means adding its test.

The cases are also met by a real backup: `crates/mailsave-core/tests/backup_quirks.rs` splices each recorded answer into the longer conversation of a backup or a plan and checks that the job goes on and the archive is right (acceptance test A30). It too has a test that fails when a file here is neither met there nor named as not a backup's to meet (the `APPEND` and XOAUTH2 cases).

## Cases

| File | What it does | Origin |
|---|---|---|
| `01-wrong-rfc822-size.imap` | `RFC822.SIZE 9999` for a 42-byte literal (LG-4) | Synthetic |
| `02-invalid-internaldate.imap` | `INTERNALDATE "31-Foo-2020 99:00:00 +0000"` (LG-5) | Synthetic |
| `03-internaldate-nil.imap` | `INTERNALDATE NIL` (LG-5) | Synthetic |
| `04-unknown-response-code.imap` | Unknown codes in an untagged and in the tagged OK | Synthetic |
| `05-unknown-untagged-response.imap` | `* XSERVERINFO ...` and `* 1 XWEIRD ...` before the FETCH data | Synthetic |
| `06-missing-space-in-fetch.imap` | `FLAGS (\Seen)INTERNALDATE` with no space | Synthetic |
| `07-list-8bit-quoted-name.imap` | Latin-1 byte `0xE9` in a quoted LIST name (LG-6) | Synthetic |
| `08-list-8bit-atom-name.imap` | Same, as an atom (LG-6) | Synthetic |
| `09-list-invalid-mutf7.imap` | ASCII names that are not valid modified UTF-7 (LG-6) | Synthetic |
| `10-fetch-nul-in-literal.imap` | NUL byte inside the `BODY[]` literal (LG-3) | Synthetic |
| `11-fetch-hostile-literal-bytes.imap` | Bare LF, lone CR, 8-bit bytes, fake tagged and BYE lines inside the literal, no final newline (LG-3) | Synthetic |
| `12-bare-lf-response-lines.imap` | Protocol lines ending in LF instead of CRLF | Synthetic |
| `13-huge-literal-announcement.imap` | Announces a 400 MB literal, sends a few bytes, hangs up | Synthetic (memory exhaustion probe) |
| `14-dovecot-waiting-greeting.imap` | Placeholder greeting, then the real greeting as an untagged OK | Observed from Dovecot 2.3.21 on its first connection after start |
| `15-namespace-dovecot.imap` | `* NAMESPACE (("" "/")) NIL NIL` | Observed from Dovecot 2.3.21 |
| `16-body-nil.imap` | `BODY[] NIL` | Synthetic |
| `17-list-nil-delimiter-noselect.imap` | NIL delimiter, `\Noselect` parent, unknown attribute | Synthetic |
| `18-appenduid-zero.imap` | `[APPENDUID 42 0]`; UID 0 is not allowed by RFC 4315 | Synthetic |
| `19-tagged-ok-broken-code.imap` | Tagged OK whose `[` code is never closed | Synthetic |
| `20-appenduid-normal.imap` | Correct `[APPENDUID 42 7]` (control case) | Synthetic |
| `21-list-raw-utf8-name.imap` | Raw UTF-8 `Café` in LIST without UTF8=ACCEPT (IM-4, LG-6) | Synthetic |
| `22-authenticate-xoauth2.imap` | XOAUTH2 exchange without SASL-IR, synthetic token | Synthetic |
| `23-uidvalidity-zero.imap` | `[UIDVALIDITY 0]` and `[UIDNEXT 0]` on EXAMINE, plus an undefined untagged response (LG-7) | Synthetic |
| `24-xlist-roles.imap` | No SPECIAL-USE on LIST; roles from `XLIST`, including a garbled XLIST line (LG-1, IM-12) | Synthetic, modelled on old Gmail |
| `25-fetch-response-without-uid.imap` | FETCH response without a UID item, body named `RFC822` | Synthetic |
| `26-inventory-one-bad-response.imap` | UID inventory with a NIL date, an unreadable response and a response for a UID that was not asked for (LG-2) | Synthetic |
| `27-logindisabled.imap` | `LOGINDISABLED` and no SASL mechanism (SEC-8) | Synthetic |
| `28-authenticate-cram-md5.imap` | CRAM-MD5 with the challenge and credentials of the RFC 2195 example | RFC 2195 example |
| `29-preauth-greeting.imap` | `PREAUTH` greeting without a capability code | Synthetic |
| `30-xoauth2-refused.imap` | XOAUTH2 refused: JSON error challenge, empty response, tagged NO | Synthetic, following the documented exchange |
| `31-list-literal-duplicate-and-root.imap` | LIST name as a literal, a folder listed twice, `inbox` in lower case, the empty root name | Synthetic |
| `32-dovecot-special-use-list.imap` | AUTHENTICATE PLAIN, NAMESPACE and a LIST with SPECIAL-USE attributes, a never-created parent and a modified UTF-7 name | Observed from Dovecot 2.3.21 on 2026-12-19 |
| `33-bye-during-fetch.imap` | `* BYE` in the middle of a FETCH, then the connection closes | Synthetic |

## What MailSave does with each case

This is what the tests assert. "Quirk" means an entry in the session's quirk log, which ends up in the job report.

| Case | Behaviour |
|---|---|
| 01 | Body exact. The announced size (9999) is kept as a hint; quirk `SizeMismatch` (LG-4). Session continues. |
| 02 | Strict parser rejects the response; tolerant parser recovers it. Body exact. Date reported as invalid, so the caller falls back to the `Date` header or the fetch time and records which (LG-5). Quirks `FetchRecovered`, `InternalDateUnusable`. |
| 03 | As 02, with the date reported as `NIL`. |
| 04 | Unknown codes ignored. No quirk. |
| 05 | Both unknown lines recorded as `UnrecognisedResponse`; the FETCH succeeds. |
| 06 | Tolerant parser recovers flags, date, size and body. Quirk `FetchRecovered`. |
| 07, 08 | The Latin-1 folder keeps its wire bytes, gets a lossy display name marked `Undecodable`, and is opened with those bytes sent as a literal (LG-6). Quirk `FolderLineRecovered`. The other folders are unaffected. |
| 09 | Names kept as sent. The two invalid ones are marked `Undecodable` and shown as they are; the valid one is decoded. |
| 10 | Tolerant parser recovers the body, NUL included (LG-3). Quirk `FetchRecovered`. |
| 11 | Body exact through the strict parser. No quirk. |
| 12 | Accepted with `crlf_relaxed` (the default). With it switched off the message is still recovered and the completion is recognised by its tag. |
| 13 | The fetch fails with "connection closed"; nothing near 400 MB is allocated. Session over. |
| 14 | The placeholder greeting has no capabilities, so `CAPABILITY` is sent; the real list is used. |
| 15 | Parsed: one personal namespace, empty prefix, delimiter `/`. |
| 16 | That message fails with "the server cannot read the message"; session continues. |
| 17 | `Archive` is listed as not selectable with no delimiter; the unknown attribute is kept. |
| 18 | The command succeeds and the code is not treated as an APPENDUID (driver level). |
| 19 | The command completes through tag matching; no code is read from the broken line. Quirk `CompletionRecovered` (driver level). |
| 20 | APPENDUID 42 7 read as typed values (driver level). |
| 21 | The folder keeps its bytes, is displayed as `Café` and marked `RawUtf8`. Quirk `FolderLineRecovered`. |
| 22 | Signs in; the documented XOAUTH2 message is sent after the continuation, not as an initial response. |
| 23 | UIDVALIDITY 0 and UIDNEXT 0 are kept as sent. Quirks `MailboxNumberRecovered` for each. |
| 24 | Roles taken from XLIST (`\Spam` as junk, `\AllMail` as all, `\Starred` as flagged); `Trash` gets a role suggested by its name only. The garbled XLIST line is a `FolderLineUnreadable` quirk. |
| 25 | Accepted because exactly one message was requested. Quirk `FetchWithoutUid`. |
| 26 | Three of four messages described; the fourth is reported as not described. The stranger's response is ignored. Session continues. |
| 27 | Sign-in refused before anything is sent, with an error naming LOGINDISABLED. Forcing `LOGIN` does not override it. |
| 28 | Answers the challenge with the RFC's expected digest. The password never crosses the wire. Capabilities are taken from the tagged OK. |
| 29 | No credentials are sent. Quirk `PreAuthenticated`. |
| 30 | The error challenge is answered with an empty response; the sign-in fails with the server's text and without the token. |
| 31 | The literal name is kept and sent back quoted; the duplicate is dropped (first wins); `inbox` becomes `INBOX`; the empty root name is skipped with a `FolderSkipped` quirk. |
| 32 | Roles from SPECIAL-USE; the UTF-7 name decoded for display and kept as wire bytes; the never-created parent is not selectable. No quirk. |
| 33 | The fetch fails with the server's BYE text. Session over. |
