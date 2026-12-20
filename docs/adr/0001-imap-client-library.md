# ADR 0001: IMAP client library

- Status: Accepted (18 December 2026)
- Date: 2026-12-18
- Spike: M0 spike 1 (and the client half of spike 5), code in `spikes/imap-client/`, raw output in `spikes/imap-client/results/`
- Deciders: project owner, on the evidence below

## Context

MailSave reads mail from old and misbehaving IMAP servers and writes it to new ones. The adapter behind the mailbox client trait (AR-3) has to:

- keep message bytes exactly as received (IM-9, LG-3);
- get `APPENDUID` from the tagged OK of an `APPEND` (RFC 4315), because the safe APPEND protocol (section 9.5) claims destination occurrences from it;
- survive one bad response without losing the job, ideally without losing the session (LG-2);
- bound memory, so a hostile or broken server cannot make the app allocate without limit;
- run over rustls, a separate legacy TLS backend (SEC-2, proposed OpenSSL) and plain TCP;
- handle folder names as exact wire bytes, including invalid modified UTF-7 and raw 8-bit names (IM-4, LG-6).

The spec named two candidates: `async-imap` and the `imap-next` / `imap-codec` family. During the spike a third maintained option turned up, `io-imap` (pimalaya), which is also built on `imap-codec`. `imap-client` (pimalaya), the other high-level crate on `imap-next`, now says "Project moved: at https://github.com/pimalaya/io-imap", so it was not tested separately.

## How the evidence was gathered

Everything ran on 2026-12-18 in a Linux container, Rust 1.97.0, against:

- a throwaway **Dovecot 2.3.21 (47349e2482)** (Ubuntu 24.04 package `1:2.3.21+dfsg1-2ubuntu6.5`), Maildir, on 127.0.0.1, plaintext and STARTTLS on port 10143, implicit TLS on 10993, one synthetic user. Config and scripts: `spikes/imap-client/dovecot/`. Docker was not used.
- a **scripted fake server** replaying the 22 transcripts now in `tests/fixtures/quirks/` (format in that folder's README).

Versions under test (exact pins in `spikes/imap-client/Cargo.lock`):

| Candidate | Crates |
|---|---|
| A. async-imap | `async-imap` 0.12.0 (2026-09-30) with `runtime-tokio`, on `imap-proto` 0.17.0 (2026-09-28) |
| B. imap-next | `imap-next` 0.3.4 (2026-02-18), `default-features = false`, on `imap-codec` 2.0.0-alpha.10 and `imap-types` 2.0.0-alpha.8 (both 2026-11-02) |
| C. io-imap | `io-imap` 0.12.0 (2026-11-19), `default-features = false, features = ["std"]`, on the same `imap-codec` |

TLS: `tokio-rustls` 0.26.6 / `rustls` 0.23.49 (ring provider), `tokio-openssl` 0.6.5 / `openssl` 0.10.82 on system OpenSSL 3.0.13. The TLS protocol version negotiated was not recorded.

What was run (all in `spikes/imap-client/run_all.sh`):

- `async_imap_dovecot` and `imap_next_dovecot`: connect over four transports, LOGIN, AUTHENTICATE PLAIN, CAPABILITY, NAMESPACE, LIST, CREATE, APPEND seven synthetic messages with flags `(\Flagged \Answered $SpikeKeyword)` and INTERNALDATE `01-Feb-2020 12:34:56 +0100`, EXAMINE, `UID FETCH n (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])`, byte comparison by SHA-256, then FLAGS again to check `\Seen`.
- `large`: one 52,428,800-byte message, fetch and append, one operation per process, peak RSS (`VmHWM`) before and after the operation.
- `io_imap`: streaming FETCH and APPEND of the same 50 MiB message, EXAMINE by wire name, and streaming FETCH against fake-server cases 01, 10, 11 and 13.
- `quirk` via `run_quirks.sh`: each transcript against A and B, in three builds or settings (default, `crlf_relaxed = true` for B, B built with `ext_utf8`). After the scenario command the client sends a NOOP that must get a tagged OK. For A the strict `run_command_and_check_ok("NOOP")` is used, because `Session::noop` returned `Ok(())` on a dead connection (see point 5).

The synthetic messages: `plain_crlf`; `bare_lf` (LF only); `mixed_endings` (CRLF, LF and a lone CR); `nul_byte`; `eight_bit_header` (Latin-1 `0xE9`, `0xFF 0xFE`, and UTF-8 in `Subject`); `no_final_newline`; `long_line_200k` (one 200,000-byte line).

## Evidence

"Observed" means a command was run and the output is in `results/`. "Source" means read in the released crate under `~/.cargo/registry`, not run.

### 1. APPENDUID

| | A. async-imap | B. imap-next | C. io-imap |
|---|---|---|---|
| Observed | `Session::append` returned `Ok(())` for all seven messages: no UID. The raw path (`run_command`, `read_response` until `Continue`, write the literal through `Session::get_mut`, `read_response` until the tagged `Done`) gave `ResponseCode::AppendUid(uidvalidity, [Uid(n)])` for all seven on Dovecot and for case 20. Case 18 (`APPENDUID 42 0`) came through as `AppendUid(42, [Uid(0)])`, not rejected. | The tagged status carried `Code::AppendUid { uid_validity, uid }` for every successful APPEND on Dovecot and for case 20. Case 18 came through as `Code::Other("APPENDUID 42 0")`, so an invalid code is not mistaken for a valid one. | Streaming APPEND returned `(Some(EXISTS), Some((uidvalidity, uid)))` on Dovecot. |
| Source | `append` calls `check_done_ok` and drops the `Outcome`. `run_command` takes `&str`, so the command line must be valid UTF-8; the literal goes through `get_mut` as raw bytes. | `Code::AppendUid` holds a single UID (`nz-number`), not a UID set; fine for single APPEND, MULTIAPPEND would come back as `Code::Other`. | `ImapMessageAppendOutput = (Option<u32>, Option<(u32, u32)>)`. |

Conclusion: all three can give MailSave the APPENDUID without forking. A needs the low-level workaround; B and C give it typed.

### 2. Exact bytes and \Seen

| | A. async-imap | B. imap-next | C. io-imap |
|---|---|---|---|
| Observed, fake server (library alone) | Case 11 (bare LF, lone CR, 8-bit, fake tagged and BYE lines inside the literal, no final newline): identical. Case 10 (NUL in literal): identical. | Case 11: identical. Case 10: the whole FETCH response was rejected as `MalformedMessage`; the session continued and the raw bytes were handed back. | Case 11 and case 10: streamed 93 and 33 bytes, SHA-256 equal to the expected bodies. |
| Observed, Dovecot round trip | `plain_crlf`, `eight_bit_header`, `no_final_newline`, `long_line_200k` identical. `bare_lf` and `mixed_endings` came back with LF turned into CRLF (lone CR kept). `nul_byte` came back with `0x80` where the NUL was. | Same results byte for byte. A raw `nc` session showed the same bytes on the wire, so these changes are Dovecot's, not the libraries'. | Not run with the corpus. |
| \Seen after `BODY.PEEK[]` | Not set on any message (Dovecot). | Not set on any message (Dovecot). | Not checked. |
| Sending a NUL | `Session::append` sent the NUL inside an ordinary literal (not allowed by IMAP4rev1) and Dovecot accepted it. | `CommandBody::append` refused to build the command (`InvalidByteAt { byte: 0, at: 48 }`). Sending it as `literal8` (`~{n}`, BINARY is advertised by Dovecot) worked. | Not tested. |

### 3. APPEND with flags and INTERNALDATE

Observed for A and B on Dovecot: flags `\Answered \Flagged $SpikeKeyword` came back on every message, plus `\Recent`. INTERNALDATE came back as the same instant in UTC: both libraries reported `2020-02-01T11:34:56+00:00`, and the wire showed `"01-Feb-2020 11:34:56 +0000"`. RFC822.SIZE matched the fetched byte count for every message. C was not tested for this.

### 4. Large messages and literal limits

| | A. async-imap | B. imap-next | C. io-imap |
|---|---|---|---|
| Observed: 50 MiB FETCH, extra peak RSS | about 50 MiB (1x), 0.13 s | about 100 MiB (2x), 0.32 s | about 0 MiB (body streamed to a hashing sink), 0.06 s |
| Observed: 50 MiB APPEND, extra peak RSS beyond the caller's own buffer | about 0 MiB | about 149 MiB (3x) | about 0 MiB, streamed from a file |
| Observed: a limit below the message size | No setting exists. | `max_response_size = 10 MiB`: `ResponseTooLong`, about 20 to 30 MiB peak, the tagged OK still arrived and the next NOOP worked. | Not tried at 50 MiB. |
| Observed: case 13, 400 MB literal announced, then hang-up | Peak RSS 385 MiB from a handful of bytes received. | Peak RSS 4 MiB, clean `Closed` error. | `LiteralTooLong { len: 400000000, max: 104857600 }` before reading the body. |
| Source | The read buffer grows to the announced literal size before the data arrives; hard limit 512 MiB (`Buffer::MAX_CAPACITY`), not configurable. Whole responses are buffered. | `Fragmentizer` caps the bytes it keeps per message and keeps framing correctly past the cap. Default 100 MiB. Whole responses are buffered, then copied by `into_static`; `Command<'static>` forces a copy of the APPEND literal and the encoder produces another. | `fetch_stream` bypasses the `Fragmentizer` for the body literal and yields chunks; `append_stream` takes only the length and lets the caller write the bytes. `max_literal_len` defaults to 100 MiB. |

### 5. Tolerance of malformed and unusual responses

Observed with the fake server. "Session" means whether the follow-up NOOP got its tagged OK.

| Case | A. async-imap | B. imap-next (default) |
|---|---|---|
| 01 wrong RFC822.SIZE | Body exact, size 9999 reported. Session OK. | Body exact, size 9999 reported. Session OK. |
| 02 invalid INTERNALDATE | Body exact, date `None`. Session OK. | Whole FETCH response rejected, raw bytes returned. Session OK. |
| 03 INTERNALDATE NIL | **Process panicked** in `imap-proto` (`rfc3501/mod.rs:892`, `Option::unwrap()` on `None`). | Whole FETCH response rejected, raw bytes returned. Session OK. |
| 04 unknown response codes | Fine. Session OK. | Fine, codes kept as `Code::Other`. Session OK. |
| 05 unknown untagged responses | Parse error ends the FETCH. **Session dead** (`connection lost`). | Both unknown lines rejected, raw bytes returned, FETCH data intact. Session OK. |
| 06 missing space between FETCH items | Parse error. **Session dead.** | Whole FETCH response rejected, raw bytes returned. Session OK. |
| 07, 08 Latin-1 byte in LIST name | Accepted, but the name became `Caf\xef\xbf\xbd` (U+FFFD): the wire bytes are lost. Session OK. | That LIST line rejected, raw bytes returned, other lines kept. Same with `ext_utf8`. Session OK. |
| 09 invalid modified UTF-7 (ASCII) | Names kept as sent. | Names kept as sent. |
| 10 NUL in literal | Body exact. Session OK. | Whole FETCH response rejected, raw bytes returned. Session OK. |
| 11 hostile literal bytes | Body exact. | Body exact. |
| 12 LF-only protocol lines | Parse error. **Session dead.** | Default: lines rejected as `ExpectedCrlfGotLf`; the tagged OK was one of them, so the command only completed because our driver matched its tag in the raw bytes. With `crlf_relaxed = true`: body exact, session OK. |
| 13 400 MB literal announced | See point 4. | See point 4. |
| 14 Dovecot placeholder greeting | Greeting = placeholder; worked. | Greeting = placeholder; real capabilities arrived as an untagged OK during LOGIN; worked. |
| 15 Dovecot NAMESPACE response | **Parse error; session dead.** Also observed against real Dovecot. | Parsed. |
| 16 `BODY[] NIL` | Body `None`. Session OK. | Body `None`. Session OK. |
| 17 NIL delimiter, `\Noselect` | Fine. | Fine. |
| 18 `APPENDUID 42 0` | Accepted as UID 0. | Kept as `Code::Other`. |
| 19 tagged OK with unclosed `[` | Accepted, code `None`, text kept. | Tagged line rejected; completed only through our driver's tag match. Session OK. |
| 21 raw UTF-8 LIST name | Accepted as `Café`. | Default: line rejected. With `ext_utf8`: accepted as `QuotedUtf8("Café")`. |
| 22 XOAUTH2 | Worked. | Worked. |

Also observed: after the NAMESPACE parse error against real Dovecot, async-imap's `Session::noop` returned `Ok(())` although the reader had shut down. Source: `ImapStream` sets `read_closed` after any decode error and then yields `None` for ever; `parse_noop` treats `None` as success.

io-imap (C) was run only on cases 01, 10, 11 and 13 through its streaming FETCH, which framed and returned all four correctly (13 refused as too long). Its typed commands share B's `imap-codec` parser; source shows it returns undecodable untagged responses as raw bytes in `ImapOutput`.

Summary: A is lenient about values but any grammar error, including two real Dovecot responses, ends the session, and one value (`INTERNALDATE NIL`) crashes the process. B is strict about values but no single bad response ended a session, and it always hands back the raw bytes of what it rejected, so MailSave can record the quirk and recover the message.

Upstream notes (source, unreleased, not tested): `imap-proto` master has "reject INTERNALDATE NIL instead of unwrapping a missing date" (2026-12-16) and "Do not panic if response code is followed by multi-byte character" (2026-11-08). `async-imap` master has "get rid of custom buffer implementation" (2026-12-09). None of these is in a release yet.

### 6. Transports, authentication, extensions, folder names

| | A. async-imap | B. imap-next | C. io-imap |
|---|---|---|---|
| Any stream | Observed: worked over plain TCP, STARTTLS done by us then `tokio-rustls`, implicit `tokio-rustls`, implicit `tokio-openssl`. Bound: `AsyncRead + AsyncWrite + Unpin + Debug`. | Observed: same four transports through our 150-line driver (`next_driver.rs`). Source: imap-next's own `stream::Stream` accepts only `TcpStream` plus optional rustls, so MailSave must use its own driver. | Source: I/O-free coroutines, so any stream; only plain TCP was run. |
| STARTTLS | Source: no built-in upgrade; documented pattern is `run_command_and_check_ok("STARTTLS")` then `into_inner()`. In the spike we did STARTTLS before handing the stream over. | Source: `CommandBody::StartTLS` behind the `starttls` feature, and `Options::discard_greeting` for after the upgrade. In the spike we did STARTTLS ourselves. | Source: has a STARTTLS coroutine. |
| AUTHENTICATE PLAIN | Observed on Dovecot. | Observed on Dovecot (challenge and response, no SASL-IR). | Not tested. |
| XOAUTH2 | Observed on fake server (case 22) through the `Authenticator` trait. | Observed on fake server (case 22) with `AuthMechanism::XOAuth2`. | Source: PLAIN, LOGIN, XOAUTH2, OAUTHBEARER, SCRAM-SHA-256. |
| CAPABILITY | Observed. | Observed. | Observed (count only). |
| NAMESPACE | No typed API; Dovecot's response fails to parse (observed). | Typed, parsed (observed, feature `ext_namespace`). | Not tested. |
| LIST and SPECIAL-USE | Observed: typed LIST gives `\Drafts` etc. as typed attributes; `LIST (SPECIAL-USE) "" "*"` sent as a raw command parsed fine. | Observed: LIST gives special-use attributes as `Extension("Drafts")` atoms. Source: no LIST-EXTENDED command form in this version and no raw command API, so `LIST (SPECIAL-USE)` and `XLIST` cannot be sent through it. | Source: has a raw passthrough (`ImapRaw`), observed working for EXAMINE. |
| UIDPLUS | Advertised by Dovecot; APPENDUID as point 1. | Same. | Same. |
| Modified UTF-7 | Source: no helpers. Mailbox arguments are `&str`, quoted only; non-UTF-8 wire names cannot be sent through the typed API. | Source: no helpers in `imap-types`. Observed: a raw 8-bit name can be sent as a literal (Dovecot answered "Mailbox name is not valid mUTF-7"); `CommandBody::create("Spike-Café")` was accepted without any encoding (not sent). | Observed: the typed EXAMINE encodes Unicode itself, so a wire name that is already modified UTF-7 (`Spike-&AOk-t&AOk-`) was encoded again and Dovecot said the mailbox does not exist; the Unicode form `Spike-été` worked; raw passthrough with the wire name worked. Source: the codec functions are crate-private. |

### 7. Health and fit

| | A. async-imap | B. imap-next + imap-codec | C. io-imap |
|---|---|---|---|
| Licence | MIT OR Apache-2.0 (imap-proto the same) | MIT OR Apache-2.0 | MIT OR Apache-2.0 |
| Releases | 0.11.x from Jul 2025, 0.12.0 Sep 2026 | imap-next 0.3.4 Feb 2026 (0.3.x since Oct 2024); imap-codec 2.0.0-alpha.6 to alpha.10 from Oct 2025 to Nov 2026 | 0.9.0 to 0.12.0 within 13 to 19 Nov 2026 |
| Git activity in 2026 (cloned 2026-12-18) | 30 commits, mostly one maintainer (link2xt), last 2026-12-16 | imap-next 6 commits, last 2026-02-18; imap-codec 50 commits by several people (Clément DOUIN, Damian Poddebniak, Manos Pitsidianakis, dependabot), last 2026-12-14 | 154 commits, 152 by one author, last 2026-11-27 |
| Normal dependency tree as configured here | 57 crates | 38 crates | 49 crates |
| Runtime | Defaults to async-std; tokio behind `runtime-tokio` | Sans-I/O; tokio only if the `stream` feature is on | I/O-free; blocking std client optional |
| Stability risk | Stable 0.x | imap-codec is an alpha series with breaking changes (for example "feat!: report the offset at which decoding failed", unreleased) | Fast API churn, single maintainer |
| Server side for the v0.2 embedded server | None | `imap-next::server` and imap-codec's command decoding | `server` feature (I/O-free server session) |

Issue trackers were not read: the GitHub API is not reachable from this environment. Activity figures come from `git clone` and crates.io.

## Options considered

1. **async-imap.** Easiest API, byte-exact bodies, lowest buffering. Rejected: a single unexpected but valid response (Dovecot's own NAMESPACE reply, a vendor untagged response) kills the session; `INTERNALDATE NIL` crashes the process; a server can make it allocate up to 512 MiB with one line; folder names are decoded lossily, so a Latin-1 folder cannot be reopened. LG-2, LG-6 and the memory bound would each need changes inside `imap-proto` or `async-imap`, which means a fork.
2. **imap-next on imap-codec, with a MailSave-owned driver.** Strict parser, but recoverable framing: every rejected response comes back as raw bytes and the session carries on. Typed APPENDUID, configurable size limit, runs over any stream, has a server half. Costs: MailSave writes the driver and several tolerant fallbacks itself; 2x to 3x buffering for large messages; alpha `imap-codec`.
3. **io-imap.** Everything in option 2's parser plus true streaming FETCH and APPEND and a raw passthrough. Not chosen as the foundation now: one maintainer, four minor releases in a week, typed mailbox commands re-encode names (conflicts with keeping exact wire names) and only its streaming paths were exercised.
4. **Own parser from scratch.** Not justified: imap-codec's framing and grammar already do the hard part.

## Decision (recommended)

Build the MailSave IMAP adapter on **`imap-codec` / `imap-types` with `imap-next` 0.3.4 as the client state machine**, with `default-features = false`, driven by a MailSave-owned tokio driver over any `AsyncRead + AsyncWrite`. Pin exact versions (`=2.0.0-alpha.10`, `=2.0.0-alpha.8`, `=0.3.4`) and upgrade deliberately.

Settings: `crlf_relaxed = true` (old servers; it only relaxes line endings); `max_response_size` from a MailSave policy (default 64 MiB, raised per job when the user accepts larger messages); features `starttls`, `ext_namespace`, `ext_id`, and `ext_utf8` only together with the UTF8=ACCEPT work in IM-4.

Keep `io-imap` on watch. Its streaming FETCH and APPEND sit on the same `imap-codec`, so adopting it later, or copying its approach of bypassing the `Fragmentizer` for the body literal, stays inside the adapter. Re-evaluate before M2 if large-message memory becomes a problem, or once its API settles.

## Consequences

- One bad response fails one message or folder with a recorded quirk, not the session or the job (LG-2), because the raw bytes of anything rejected are always available.
- The adapter needs its own tests against the quirks corpus in CI; the corpus format moves from the spike into `mailsave-core` test helpers.
- Memory per connection is bounded by `max_response_size` times about 3 in the worst case (APPEND). With one running job (spec 18) and bounded connections this is acceptable for v0.1; the plan and report must say when a message was refused for size, never drop it silently (IM-13).
- `imap-codec` upgrades can break the build; ADRs or changelog entries record each bump.
- The same family can serve the v0.2 embedded server (a plus, not a requirement).
- The decision depends on findings from one server (Dovecot 2.3.21) and a synthetic corpus. Spike 3 (Microsoft 365) and every later interoperability bug add cases to the corpus.

## What the adapter in mailsave-core must own

These are not provided by the chosen crates, or are provided in a form MailSave cannot use as is:

1. **The I/O driver.** A tokio loop over any stream (the spike's `next_driver.rs` is the outline), a per-command timeout, NOOP keepalive (IM-14), and clean shutdown. imap-next's own `Stream` is TCP plus rustls only.
2. **Completion recovery.** If a tagged line fails to parse, match our tag at the start of the discarded bytes, treat the command as finished with an unknown or textual status, and record the quirk. Without this the command never completes (cases 12 and 19).
3. **Tolerant fallbacks for rejected FETCH responses.** When `imap-codec` rejects a FETCH response (invalid or NIL INTERNALDATE, missing space, NUL in the literal), extract UID, `BODY[]` literal bytes, flags and size from the raw bytes using the literal length, keep the bytes exact, and record what was substituted (LG-3, LG-4, LG-5). The byte count fetched is authoritative over RFC822.SIZE.
4. **Tolerant LIST fallback and exact wire names.** Keep every folder name as wire bytes. When a LIST line is rejected (raw 8-bit names, cases 07 and 08), extract attributes, delimiter and name bytes from the raw line. Re-send names exactly as received, as a literal when they are not valid as a quoted string (IM-4, IM-5, LG-6).
5. **Modified UTF-7.** Encode and decode for display and for user-typed destination names, with a lossy decode that never replaces the stored wire name. No helper exists in `imap-types`; `io-imap`'s is crate-private and re-encodes wire names.
6. **APPEND rules.** Read `Code::AppendUid` from the tagged OK; treat `Code::Other` that starts with `APPENDUID` as "APPENDUID present but invalid", never as a UID. A message containing NUL can only be sent as `literal8` when BINARY is advertised; otherwise report it, never alter it.
7. **Literal and response size limits.** Set `max_response_size`, map `ResponseTooLong` to a per-message, reported failure, and check `APPENDLIMIT` before sending.
8. **Commands imap-next cannot express.** `LIST (SPECIAL-USE)` (LIST-EXTENDED) and `XLIST` (LG-1) have no command form and there is no raw command API. Either write such commands directly on the stream between imap-next commands and parse their responses from the raw bytes, or rely on special-use attributes from plain LIST (Dovecot sends them there). This is untested and needs its own small test before M1 relies on it.
9. **STARTTLS and TLS backends.** Required-mode STARTTLS (SEC-9), done by the adapter before the stream is handed to the state machine, refusing any bytes buffered after the tagged OK; rustls and the legacy backend supplied as streams.
10. **Special-use mapping.** imap-types returns `\Drafts`, `\Sent` and so on as `Extension` atoms; mapping them to roles (IM-12) is the adapter's job.
11. **Redaction.** `discarded_bytes` arrive wrapped in `Secret`; diagnostic transcripts (LG-9) must keep literals and credentials out.

## Added 19 December 2026: what building the adapter showed

Two facts about `imap-next` 0.3.4 that the spike did not cover, found while writing `mailsave_core::imap` and covered by its tests:

- **Raw commands between `imap-next` commands work** (point 8 above). The adapter writes `XLIST "" "*"` as fixed text on the stream between two library commands and reads the answer through the library's receive side. `LIST (SPECIAL-USE)` is not needed: special-use attributes arrive on the plain `LIST` response from the servers tested.
- **A tagged `NO`, or a completion line that does not parse, that arrives before a literal has been fully sent leaves the library's send queue stuck.** The library keeps waiting for the continuation request that will now never come, and the next command is never sent. The driver does not try to repair this: it marks the session as unusable and the caller opens a new one. This matters for `LOGIN` with a literal password today and for `APPEND` later, where a refusal before the message was sent must end the connection, with the outcome known (nothing was appended).

A third fact concerns logging, not the protocol: the library emits every protocol fragment as a `tracing` event at TRACE level, sign-in commands and message bodies included. MailSave removes TRACE events at compile time (`tracing`'s `max_level_debug` features, set in the workspace `Cargo.toml`) and has a test that fails if that changes. See AGENTS.md, "Safety rules".

## Not tested, and why

- TLS 1.0 and 1.1 against a legacy server: that is spike 2. Here OpenSSL was only shown to work as a stream for both libraries against a modern Dovecot.
- XOAUTH2 against a real server: only the client side of the exchange was checked with the fake server; no OAuth provider is reachable or allowed.
- Microsoft 365 and other servers: spike 3. Only Dovecot was used.
- io-imap against the full quirks corpus and the exact-bytes corpus on Dovecot: time; only its streaming paths and name handling were run.
- Raw commands interleaved with imap-next (point 8 above): not tried.
- Unreleased upstream fixes (imap-proto, async-imap master): not built.
- GitHub issue trackers: the GitHub API was not reachable from the container.
