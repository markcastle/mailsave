# Quirks corpus (spec LG-10)

Recorded and synthetic odd server behaviour, replayed by a scripted fake server so the IMAP adapter can be tested without the server that produced it. Every interoperability bug adds a case here.

All content is synthetic. No real mailbox, address or credential appears in any file.

## Format

One `.imap` file per case. One directive per line:

| Directive | Meaning |
|---|---|
| `# text` | Comment. The first line says what the case is about. |
| `# scenario: NAME` | Which client flow to run: `fetch`, `list`, `namespace`, `append` or `xoauth2`. |
| `# expect-body: BYTES` | The exact `BODY[]` bytes a correct client must hand back (escaped as below). |
| `S: text` | Server sends `text` followed by CRLF. `{tag}` becomes the tag of the last client command. `{len:next}` becomes `{N}`, where N is the byte length of the next `SR:` line. |
| `SR: text` | Server sends `text` with no CRLF added (literal data, or lines with odd endings). |
| `C: WORD` | Server reads one client command line and remembers its tag. `WORD` is only a label. |
| `CL: WORD` | Server reads one client line of literal or SASL data; the tag is not updated. |
| `CLOSE` | Server closes the connection. |

Escapes in `S:`, `SR:` and `expect-body`: `\r`, `\n`, `\0`, `\xNN`, `\\`.

After the script ends the fake server answers any further command with `{tag} OK fake fallback` (and `LOGOUT` with `* BYE` plus a tagged OK), so a client that survived the odd response can show it by completing a `NOOP`.

The parser and server live in `spikes/imap-client/src/fake_server.rs` for now. When `mailsave-core` gets its adapter tests, this format moves into a test helper there and these files are replayed in CI.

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

What each library did with each case on 2026-12-18 is in `spikes/imap-client/results/quirks*.txt` and summarised in `docs/adr/0001-imap-client-library.md`.
