# ADR 0002: TLS backends and connection security profiles

- Status: Accepted (18 December 2026)
- Date: 2026-12-18
- Spike: M0 spike 2, code in `spikes/legacy-tls/`, raw output in `spikes/legacy-tls/evidence/`
- Deciders: project owner, on the evidence below

## Context

Section 5 of the specification defines four per-account profiles: Strict, Pinned certificate, Legacy TLS and Plaintext. SEC-2 proposes rustls for Strict and a statically linked OpenSSL, used only for Legacy TLS accounts. The spike had to answer, with experiments:

- can one build, on Windows x64, macOS universal and Linux x64, use rustls with the operating system's trust store for normal accounts, and also complete TLS 1.0 and 1.1 handshakes with obsolete suites, small DH groups and legacy renegotiation for accounts the user marked Legacy TLS;
- can every failure be classified into "protocol too old", "no shared cipher" or a named certificate problem, so the connection test can name the profile that would work (AC-3) without switching by itself (SEC-1);
- does pinning (SEC-4) work on both backends, with handshake signatures still checked, and can the app show subject, issuer, dates and fingerprint;
- does required STARTTLS (SEC-9) work on both backends;
- what vendoring OpenSSL costs in build time, binary size, CI setup and maintenance.

Only Linux could be run here. Windows and macOS were answered by reading crate sources; section "Still to prove" lists what that leaves open and gives the CI job.

## How the evidence was gathered

Everything ran on 2026-12-18 in a Linux x64 container (4 cores, shared with other agents, so timings are indicative), Rust 1.97.0. All servers listened on 127.0.0.1. No external host was contacted except crates.io and PyPI.

Versions (exact pins in `spikes/legacy-tls/Cargo.lock`):

| Role | Crates and versions |
|---|---|
| Modern backend | `rustls` 0.23.49 (aws-lc-rs 1.20.0 provider, aws-lc-sys 0.48.0), `tokio-rustls` 0.26.6, `rustls-platform-verifier` 0.7.1 (on Linux: `rustls-native-certs` 0.8.5, `rustls-webpki` 0.103.17) |
| Legacy backend | `openssl` 0.10.82, `openssl-sys` 0.9.118, `openssl-src` 300.5.5+3.5.5 (OpenSSL 3.5.5, LTS) with features `weak-crypto` and `legacy`, `tokio-openssl` 0.6.5. The whole matrix was also run on `openssl-src` 300.6.1+3.6.3 (OpenSSL 3.6.3) with the same results |
| Certificate parsing | `x509-parser` 0.18.1 (feature `verify-aws`), `sha2` 0.11.3 |
| Runtime | `tokio` 1.54.2 |
| Test servers | system `openssl s_server` from OpenSSL 3.0.13 (Ubuntu build); `fake-imapd` (spike binary on the vendored OpenSSL); tlslite-ng 0.8.2 (pure Python TLS) |

What was run: `spikes/legacy-tls/scripts/run.sh`. It generates throwaway certificates into a temp directory (a trusted test CA, an untrusted CA, a good leaf for `localhost`, a self-signed leaf, an expired leaf (2020-01-01 to 2021-01-01), a leaf for `mail.wrong.example`, a leaf from the untrusted CA, and a 2008-style leaf with a 1024-bit RSA key and SHA-1 signature), starts the servers, and runs `probe`, which makes about 50 connections and checks each against an expected outcome. After every successful handshake bytes were exchanged both ways: a line echoed back reversed (`s_server -rev`) or an IMAP greeting plus `NOOP`/`CAPABILITY`. On Linux the probe trusts the test CA through `SSL_CERT_FILE`, which `rustls-native-certs` reads; a second run passed the CA as an extra anchor to the platform verifier instead (`TRUST_MODE=extra-root`). Both runs: "all expectations met".

## Evidence

Everything in this section was observed. "Observed" is the probe's output, copied from `evidence/linux-x64-2026-12-18-openssl-3.5.5.txt`.

### 1. Strict profile (rustls) against modern, legacy and bad-certificate servers

| Case | Server | Observed |
|---|---|---|
| S1 | s_server, defaults | ok, `TLSv1_3`, `TLS13_AES_256_GCM_SHA384`, bytes exchanged |
| S2 | s_server `-tls1` | `AlertReceived(ProtocolVersion)`, classified ProtocolTooOld, suggests Legacy TLS |
| S3 | s_server `-tls1_1` | same as S2 |
| S4 | s_server `-tls1_2 -cipher AES128-SHA` (RSA key exchange, CBC, SHA-1) | `AlertReceived(HandshakeFailure)`, NoSharedCipher, suggests Legacy TLS |
| S5 | s_server `-tls1_2 -cipher DHE-RSA-AES128-SHA`, 1024-bit DH | same as S4 |
| S6 | fake-imapd, TLS 1.0, 3DES only | ProtocolTooOld |
| S7 | self-signed | `InvalidCertificate(Other(OtherError(CaUsedAsEndEntity)))`, classified SelfSigned, suggests Pin |
| S8 | expired | `InvalidCertificate(ExpiredContext { .. })`, Expired |
| S9 | wrong name | `InvalidCertificate(NotValidForNameContext { .. })`, WrongHostName |
| S10 | unknown issuer | `InvalidCertificate(UnknownIssuer)`, UnknownIssuer |
| R1 | tlslite-ng TLS 1.2 server without RFC 5746 | ok (rustls never renegotiates, so it does not need the extension) |

Server logs agree: for S2 the TLS 1.0 server logged `unsupported protocol`, for S4 and S5 `no shared cipher`.

Note on S7: the typed error rustls gives for a self-signed certificate is `Other(CaUsedAsEndEntity)`, because `openssl req -x509` marks it `CA:TRUE`. Only looking at the certificate itself (issuer equals subject and its own key verifies its signature) turns that into "self-signed".

### 2. Legacy TLS profile (vendored OpenSSL)

Settings: minimum TLS 1.0, maximum left at TLS 1.3, security level 0, cipher list `ALL:!aNULL:!eNULL:@SECLEVEL=0`, `SSL_OP_LEGACY_SERVER_CONNECT` and `SSL_OP_ALLOW_UNSAFE_LEGACY_RENEGOTIATION`, default and legacy providers loaded, OpenSSL's own trust store and host name check off (our callback decides, see section 4).

| Case | Server | Observed |
|---|---|---|
| L1 | TLS 1.0 only | ok, `TLSv1`, `TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA` |
| L2 | TLS 1.1 only | ok, `TLSv1.1`, `TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA` |
| L3 | TLS 1.2, RSA key exchange only | ok, `TLS_RSA_WITH_AES_128_CBC_SHA` |
| L4 | TLS 1.2, DHE with 1024-bit group only | ok, `TLS_DHE_RSA_WITH_AES_128_CBC_SHA` |
| L5 | TLS 1.0, DHE with 512-bit group | not testable: no server would start. System s_server: `dh key too small`; vendored OpenSSL 3.5.5 and 3.6.3 server at security level 0: `EVP_PKEY_get_security_bits: unknown security bits` |
| L6 | TLS 1.0, 3DES only | ok, `TLS_RSA_WITH_3DES_EDE_CBC_SHA` |
| L7 | TLS 1.0, RC4 only | ok, `TLS_RSA_WITH_RC4_128_SHA` |
| L8 | modern server | ok, `TLSv1.3`: the legacy profile does not cap a server that has been upgraded |
| L9 | TLS 1.0, 1024-bit RSA SHA-1 leaf from the trusted CA, OS trust | rejected: the platform verifier (webpki on Linux) says `UnsupportedSignatureAlgorithmContext` for sha1WithRSA; classified ObsoleteAlgorithm, suggests Legacy TLS + pin |
| L10 | same server, pinned | ok |
| L11 to L14 | self-signed, expired, wrong name, unknown issuer, OS trust | rejected with SelfSigned, Expired, WrongHostName, UnknownIssuer respectively, same causes as S7 to S10 |
| R2 | tlslite-ng without RFC 5746 | ok |

Which knobs are actually needed (one changed at a time):

| Case | Change | Observed |
|---|---|---|
| K1 | TLS 1.0 server, no security level 0 | fails, `tlsv1 alert protocol version`: at the default level OpenSSL 3 does not offer TLS 1.0 |
| K2 | TLS 1.0 server, minimum TLS 1.2 | fails, same message |
| K3 | DHE-1024 server, no security level 0 | fails, `dh key too small` |
| K4 | 3DES server, no security level 0 | fails, `tlsv1 alert protocol version` |
| R3 | no-RFC 5746 server, `LEGACY_SERVER_CONNECT` cleared | fails, `unsafe legacy renegotiation disabled`. System `openssl s_client` against the same server printed `Secure Renegotiation IS NOT supported` and failed the same way, which confirms the fixture |
| second run | legacy provider not loaded | L6 (3DES) still ok; L7 (RC4) fails, `ssl/tls alert handshake failure` |

So: security level 0 is required for TLS 1.0/1.1 and for small DH; `LEGACY_SERVER_CONNECT` is required for pre-2010 servers; the legacy provider is required only for RC4.

Build configuration findings:

- `openssl-src` by default configures `no-weak-ssl-ciphers` (no 3DES and no RC4 TLS suites, guarded by `OPENSSL_NO_WEAK_SSL_CIPHERS` in `ssl/s3_lib.c`), `no-ssl3`, `no-camellia`, `no-idea`, `no-seed`, `no-module`. Feature `weak-crypto` gives `enable-weak-ssl-ciphers`. `openssl-sys` already turns on feature `legacy`, so the legacy provider is compiled into libcrypto (with `no-module` it is a built-in provider, no `.dll`/`.so` to ship). Observed in the `Configure` line of the build log.
- Trap: declaring `openssl-src` with `features = ["weak-crypto"]` as a normal dependency did nothing. `openssl-sys` uses it as a build-dependency and cargo does not unify features between the two. It must be listed under `[build-dependencies]` (the spike has an empty `build.rs` for that). The first build silently still had `no-weak-ssl-ciphers`.
- SSLv3: `openssl s_server -ssl3` and `s_client -ssl3` on the system say `Unknown option: -ssl3`, and the vendored build defines `OPENSSL_NO_SSL3` and `OPENSSL_NO_SSL3_METHOD`. SSLv3 is not available. `openssl-src` does have an `ssl3` feature; it was not tried, and SEC-3 keeps SSLv3 out of scope (stunnel bridge plus Plaintext to localhost).

### 3. Cost of vendoring (Linux x64, release, stripped)

| Measure | Strict only (`--no-default-features`) | With legacy backend |
|---|---|---|
| `probe` binary size | 4,926,568 bytes | 10,592,360 bytes (OpenSSL 3.5.5); 10,693,368 (3.6.3) |
| Dynamic libraries (`ldd`) | libc, libm, libgcc_s | the same: OpenSSL is static, nothing extra to ship |
| Clean build, wall clock | 1 min 09 s | 2 min 27 s (3.5.5), 2 min 46 s (3.6.3) |
| Biggest build steps | aws-lc-sys build script 67 s | `openssl-sys` build script (compiles OpenSSL) 131 s (3.5.5), 152 s (3.6.3); aws-lc-sys 67 s |

So the legacy backend adds about 5.7 MB to each binary that links it and about 1.5 minutes to a clean build here. Incremental builds are not affected once OpenSSL is built.

### 4. Pinning (SEC-4), both backends

| Case | Observed |
|---|---|
| P1 to P4 | rustls, pinned to the self-signed, expired, wrong-name and unknown-issuer leaf: all ok, TLS 1.3, bytes exchanged |
| P5 | rustls, pinned to a different certificate: PinMismatch, with the presented certificate's subject, issuer, dates, names, algorithm, key size, self-signed flag and SHA-256 fingerprint |
| P6 to P8 | OpenSSL, pinned: ok |
| P9 | OpenSSL, wrong pin: PinMismatch with the same details |
| P10 | OpenSSL, pinned on the TLS 1.0 server: ok |
| P11 | rustls, pinned to the good certificate, but the server (tlslite-ng) holds a different private key: rejected, `InvalidCertificate(BadSignature)`; server logged `decrypt_error` |
| P12 | OpenSSL, same impostor: rejected, `bad signature` |

P11 and P12 show pinning compares the fingerprint and still verifies the handshake signature against the pinned certificate's key. In rustls this is a custom `ServerCertVerifier` set through `dangerous().with_custom_certificate_verifier`, whose signature methods call `rustls::crypto::verify_tls12_signature` / `verify_tls13_signature` with the provider's algorithms. In OpenSSL it is a verify callback; OpenSSL checks the signature itself regardless of the callback.

For trust System on the OpenSSL backend, the callback hands the leaf to the same `rustls-platform-verifier` instance the rustls backend uses (L11 to L14), so both backends make the same chain and host name decision and the vendored OpenSSL never needs to find the OS root store.

### 5. STARTTLS (SEC-9) and Plaintext

| Case | Observed |
|---|---|
| T1 | STARTTLS then rustls: ok, TLS 1.3, `CAPABILITY` asked again after TLS |
| T2, T3 | server does not offer STARTTLS: StartTlsNotOffered on both, before any TLS |
| T4 | STARTTLS to a TLS 1.0 server, rustls: ProtocolTooOld, suggests Legacy TLS |
| T5 | the same, OpenSSL: ok, `TLSv1`, `TLS_RSA_WITH_AES_128_CBC_SHA` |
| T6, T7 | server sends a plaintext `* CAPABILITY` right after `OK Begin TLS`: StartTlsInjection on both |
| T8, T9 | STARTTLS to a self-signed server, pinned: ok on both |
| T10 | the same, Strict: SelfSigned |
| X1 | Plaintext profile: greeting and `NOOP` over plain TCP |

The upgrade works on an existing `tokio::net::TcpStream` for both backends: the STARTTLS exchange reads one byte at a time so nothing after the `OK` line is consumed, checks the socket has nothing pending, then hands the same stream to `TlsConnector::connect` or `tokio_openssl::SslStream::new`.

## Options considered

| Option | TLS 1.0/1.1 | DHE small groups | 3DES / RC4 | No RFC 5746 | Same on all three OSes | Licence | Evidence |
|---|---|---|---|---|---|---|---|
| A. rustls for Strict, vendored OpenSSL for Legacy (spec proposal) | yes | yes (1024) | yes / yes | yes | yes, one source version compiled everywhere (inferred for Windows and macOS) | rustls Apache-2.0 OR ISC OR MIT; OpenSSL 3 Apache-2.0; `openssl` crate Apache-2.0, `openssl-sys` MIT, `openssl-src` and `tokio-openssl` MIT/Apache-2.0 | run on Linux |
| B. rustls only | no: TLS 1.2 and 1.3 only, ECDHE only, AEAD plus a few CBC suites, by design | no | no | n/a | yes | as above | run (S2 to S6) |
| C. rustls plus `native-tls` (SChannel, Secure Transport, system OpenSSL on Linux) | depends on the OS and its settings | no cipher API at all | no control | no control | no | `native-tls` MIT OR Apache-2.0 | source reading only |
| D. rustls plus `boring` (BoringSSL) | yes (version table has TLS1 and TLS1.1) | no: the cipher table in boring-sys 5.7.2 has no DHE suites | 3DES yes, RC4 no | yes (`SSL_OP_LEGACY_SERVER_CONNECT` exists) | yes | `boring` Apache-2.0, `boring-sys` MIT | source reading only |
| E. OpenSSL for everything | yes | yes | yes | yes | yes | Apache-2.0 | partly run (L8: modern server over OpenSSL) |
| F. Pure Rust TLS 1.0 client | none maintained that I know of | | | | | | not found |

Notes on C, inferred and not verified here: Microsoft announced in 2023 that TLS 1.0 and 1.1 are disabled by default in new Windows 11 releases, and re-enabling them is a machine-wide registry change by an administrator; Apple deprecated Secure Transport and TLS 1.0/1.1 in its networking stacks. I am fairly sure of the direction and not sure of the exact state on current Windows 11 and macOS releases. Either way `native-tls` exposes no cipher or renegotiation options, so it cannot promise "read from any server that still answers", and its behaviour would differ per machine. Rejected.

Notes on D: BoringSSL removed DHE and RC4, and old servers without ECC (for example OpenSSL 0.9.8 on RHEL 5) often offer only DHE or RSA key exchange. Case L4 is exactly what D would fail. Rejected.

Notes on E: one stack is simpler, but it gives up rustls's memory safety and its use of the OS verifier as the default for every normal account, and makes every account depend on the OpenSSL patch cadence. Rejected.

## Decision (recommended)

Adopt option A, as the spec proposes, with these specifics:

1. Strict and Pinned (modern transport) use rustls 0.23 with TLS 1.2 and 1.3 only, through `tokio-rustls`. Trust comes from `rustls-platform-verifier` (0.7), not `rustls-native-certs` or `webpki-roots` directly. Reason: on Windows and macOS it asks the OS (CryptoAPI, Security.framework) to verify, which honours enterprise roots and OS policy exactly as the user's other apps do; on Linux it uses webpki with the system CA files (via `rustls-native-certs`). One verifier instance is shared by both backends.
2. Legacy TLS uses `openssl` with feature `vendored` plus `tokio-openssl`, behind a cargo feature (`legacy-tls`, on by default in release builds) and in its own module, created only when an account with that profile connects. Pin the OpenSSL source to the 3.5 LTS line (`openssl-src = "=300.5.x"` under `[build-dependencies]`, features `weak-crypto` and `legacy`), not the non-LTS 3.6 line that cargo picks by default. `openssl-sys` 0.9.118 accepts `>=300.2, <301`, so OpenSSL 4.x (`openssl-src` 400.x) is not selectable today.
3. Legacy TLS settings are exactly those in section 2 of the evidence. Anonymous and NULL suites stay excluded: they protect nothing, and Plaintext is the honest name for that.
4. Pinning means "this exact leaf, by SHA-256 of its DER", for both transports, with handshake signatures still verified. Dates, chain and name are not checked when pinned; that is the point of SEC-4.
5. Certificate problems are diagnosed from the certificate itself (dates, self-signature, names, signature algorithm, key size) and only then refined by the verifier's error, because the OS verifiers report causes inconsistently (see "Inferred from source" below).
6. STARTTLS is required, rejects a `PREAUTH` greeting, rejects bytes that arrive before the handshake, and the IMAP layer must discard pre-TLS capabilities.
7. The connection test never changes the profile. It reports the classified cause and the suggested profile from the table below.

### Failure classification

What the connection test shows (AC-3). "Observed" means the library produced exactly that error in the named case.

| Library error | Seen in | Cause shown to the user | Suggested profile |
|---|---|---|---|
| rustls `AlertReceived(ProtocolVersion)` | S2, S3, S6, T4 | The server only supports TLS 1.0 or 1.1 | Legacy TLS |
| rustls `PeerIncompatible(ServerDoesNotSupportTls12Or13)` or `(ServerTlsVersionIsDisabledByOurConfig)` | not observed, from rustls source | same | Legacy TLS |
| rustls `AlertReceived(HandshakeFailure)` or `(InsufficientSecurity)` | S4, S5 | No cipher suite in common (likely: the alert does not say why) | Legacy TLS |
| rustls `PeerIncompatible(NoCipherSuitesInCommon)` or `(NoKxGroupsInCommon)` | not observed | No cipher suite or key exchange in common | Legacy TLS |
| rustls `InvalidCertificate(..)` other than `BadSignature`, plus our look at the leaf | S7 to S10, T10 | Self-signed / expired / not yet valid / wrong host name / unknown issuer / obsolete algorithm, with the certificate details | Pinned certificate (Legacy TLS + pin when the transport is legacy and the cause is an obsolete algorithm) |
| rustls `InvalidCertificate(ApplicationVerificationFailure)` from our pinned verifier | P5 | The server's certificate is not the one you accepted | None: confirm with the provider before accepting the new one |
| rustls `InvalidCertificate(BadSignature)` | P11 | A signature did not verify; possible impersonation | None |
| OpenSSL `tlsv1 alert protocol version`, `unsupported protocol`, `no protocols available` | K1, K2, K4 | Protocol too old (only possible on the legacy backend if a server is older than TLS 1.0) | None (SSLv3 is out of scope, SEC-3) |
| OpenSSL `handshake failure`, `no shared cipher`, `no ciphers available` | L7 without the legacy provider | No cipher suite in common | None |
| OpenSSL `dh key too small` | K3 | The server's Diffie-Hellman group is too small | None (Legacy TLS already accepts 1024 bits) |
| OpenSSL `unsafe legacy renegotiation disabled` | R3 | Server lacks secure renegotiation | None (Legacy TLS already allows it) |
| OpenSSL `certificate verify failed` with our callback's recorded outcome | L9, L11 to L14, P9 | as the rustls certificate rows | as the rustls certificate rows |
| OpenSSL `bad signature` | P12 | A signature did not verify; possible impersonation | None |
| STARTTLS not in `CAPABILITY` | T2, T3 | The server does not offer STARTTLS | None: use implicit TLS (993) if the server has it, or Plaintext if the user accepts it |
| Bytes after `OK Begin TLS` | T6, T7 | Possible STARTTLS injection | None |
| `PREAUTH` greeting with STARTTLS required | not exercised: the check exists, no fixture sends PREAUTH | STARTTLS is impossible on this connection | None |

The OpenSSL reason strings change between releases (3.0.13 says `sslv3 alert handshake failure`, 3.5.5 says `ssl/tls alert handshake failure`), so the matcher uses substrings, and the mapping needs a test with real servers whenever `openssl-src` is bumped. The spike's probe is that test.

Not done in the spike, recommended: when a Strict handshake fails with ProtocolTooOld or NoSharedCipher, the connection test may run one diagnostic handshake with the legacy backend (no credentials, no IMAP command, closed straight away) to report the version and suite the server would use. That makes the suggestion certain instead of likely and still does not change the profile (SEC-1). Needs an owner decision because it does contact the server with the weaker stack.

### Proposed module shape for `mailsave-core::tls`

```text
tls/
  mod.rs        connect(), Negotiated, Connected, the MailStream alias
  profile.rs    SecurityProfile { Tls { transport, trust }, Plaintext }, Transport, Trust, Wrapping, Fingerprint
  cert.rs       CertSummary::from_der, visible_problems()
  failure.rs    TlsFailure { kind, backend, detail, peer }, TlsFailureKind, Suggestion, classify_rustls()
  strict.rs     StrictBackend (rustls), Recording and Pinned verifiers
  legacy.rs     #[cfg(feature = "legacy-tls")] LegacyBackend (OpenSSL), classify_openssl()
  starttls.rs   negotiate() for IMAP
```

The public surface, as built in the spike:

```rust
pub enum Transport { Modern, Legacy }
pub enum Trust { System, Pinned(Fingerprint) }
pub enum SecurityProfile { Tls { transport: Transport, trust: Trust }, Plaintext }
pub enum Wrapping { Implicit, StartTls }

pub trait MailStream: AsyncRead + AsyncWrite + Unpin + Send {}

pub struct Negotiated {
    pub backend: Backend,          // Rustls, OpenSsl, None
    pub protocol: String,          // "TLSv1_3", "TLSv1", "none"
    pub cipher: String,            // IANA name
    pub peer: Option<CertSummary>, // subject, issuer, dates, names, algorithm, key bits, SHA-256
}

pub struct Connected { pub stream: Box<dyn MailStream>, pub negotiated: Negotiated }

pub async fn connect(
    backends: &Backends,
    tcp: TcpStream,
    host: &str,
    wrapping: Wrapping,
    profile: SecurityProfile,
) -> Result<Connected, TlsFailure>;
```

The four profiles in the spec map to `Tls { Modern, System }` (Strict), `Tls { Modern, Pinned }` (Pinned certificate), `Tls { Legacy, System }` and `Tls { Legacy, Pinned }` (Legacy TLS, with or without a pin), and `Plaintext`. `Negotiated` goes into the job plan and report (SEC-5). In the product `TcpStream` should become the network port trait's stream type so tests can inject failures, and `String` fields for protocol and cipher should become enums with a `Display`. A build without the `legacy-tls` feature still compiles, and a Legacy TLS account then fails with `LegacyBackendMissing` (observed).

## Consequences

- Build: every platform needs a C toolchain, perl and make (nmake on Windows) to compile OpenSSL, about 1.5 to 2.5 extra minutes per clean build on this machine. Cache the target directory in CI. If the workspace keeps the aws-lc-rs provider for rustls (this spike) it also compiles AWS-LC (67 s here); ADR 0001 used the ring provider. Choose one provider for the workspace; nothing here depends on aws-lc except `x509-parser`'s `verify-aws` feature, which has a ring twin (`verify`).
- Size: about 5.7 MB more per binary on Linux x64 (CLI and desktop shell each, unless the CLI is built without the feature). The macOS universal binary carries two copies.
- Security maintenance: a vendored OpenSSL does not get OS security updates. MailSave must ship a release when OpenSSL publishes a security fix that affects a TLS client. Concretely: `cargo deny` / `cargo audit` in CI (RP-8) already flag `openssl-src` advisories from RustSec; add a weekly scheduled CI run so an advisory fails a build even when nobody pushes; pin `openssl-src` exactly to the 3.5 LTS line and bump within it; rerun the spike probe (moved into the test suite) on each bump because error strings change. OpenSSL 3.5 is the current LTS (I understand its support runs to 2030; confirm on openssl.org before relying on the date).
- Exposure is limited to accounts the user switched to Legacy TLS: OpenSSL code runs only for them, and Strict accounts never touch it. A vulnerability in OpenSSL's TLS client still affects those accounts, which is part of what the SEC-5 acknowledgement must say.
- Loading the legacy provider changes the default OpenSSL library context for the whole process. Harmless while only this module uses OpenSSL; keep it that way (no other crate in the tree may link `openssl` for anything else without revisiting this).
- The platform verifier runs inside the handshake on both backends and is synchronous. On Windows it may fetch intermediates or revocation data over the network. Expect the connection worker to block for that time; acceptable for a handful of connections, but keep TLS connects off any thread that must stay responsive.
- Licence: OpenSSL 3 is Apache-2.0, compatible with MailSave's MIT OR Apache-2.0. The licence check (`cargo deny`) must allow it and the about/notice file must include it.

## Inferred from source, not run here

- Windows static C runtime: OpenSSL's `Configurations/10-main.conf` compiles the static libraries with `/MT /Zl` (`/Zl` drops the default runtime library name), so the objects carry no runtime reference and should link into a `+crt-static` binary. `openssl-src` on MSVC needs perl and `nmake.exe` (found through the Visual Studio install), and uses NASM if `nasm` is on PATH, otherwise `no-asm`. The perl used can be forced with `OPENSSL_SRC_PERL`. Git Bash's MSYS perl is a known source of OpenSSL build failures; Strawberry Perl is expected on GitHub's Windows images.
- macOS universal: `openssl-src` maps `x86_64-apple-darwin` and `aarch64-apple-darwin` to OpenSSL targets, so building both targets and joining them with `lipo` should work. Cross-compiling the x86_64 half on an arm64 runner was not tried.
- Certificate causes from the OS verifiers: `rustls-platform-verifier` 0.7.1 maps Windows `CERT_E_EXPIRED`, `CERT_E_UNTRUSTEDROOT`, `CERT_E_CN_NO_MATCH` to typed rustls errors, but on macOS maps only host name mismatch, chain failure, EKU and revocation; an expired certificate comes back as an opaque `Other` string. Our own certificate analysis is what keeps "Expired" right on macOS. This is why decision 5 exists.
- On Windows and macOS `SSL_CERT_FILE` is ignored by the platform verifier. The CI job therefore passes the test CA with `Verifier::new_with_extra_roots` (`TRUST_MODE=extra-root`, which also passed on Linux), and checks the real OS store separately with one handshake to github.com.

## Still to prove on Windows and macOS

| Item | Why it matters |
|---|---|
| Vendored OpenSSL builds on `windows-latest` with MSVC, Strawberry Perl and NASM, with `RUSTFLAGS=-C target-feature=+crt-static` | the release pipeline builds the CLI that way |
| `dumpbin /dependents probe.exe` shows no `VCRUNTIME*`, `MSVCP*`, `api-ms-win-crt*` or `ucrtbase` | proves the static CRT claim |
| The probe matrix passes on Windows and macOS (all "pass" rows identical to Linux) | the classification must not depend on the OS verifier's error mapping |
| macOS: both architectures build, `lipo -info` shows `x86_64 arm64`, the x86_64 half runs under Rosetta | universal binary; Intel stays "untested" until run on Intel hardware (PF-3) |
| `--os-store-check github.com:443` succeeds on all three | proves the real OS trust store is used, not only an extra anchor |
| Build time and binary size with and without `legacy-tls` per OS | sizing for the installers |
| Windows ARM64 and Linux ARM64 build (best effort) | PF-2 |

The job is in `spikes/legacy-tls/ci/tls-spike.yml` (manual trigger, read-only token, matrix `ubuntu-22.04`, `windows-latest`, `macos-latest`, uploads the evidence). It has not been run. Before it is used, pin the actions to commit SHAs (RP-9); the spike did not look them up. The core of it:

```yaml
jobs:
  tls-spike:
    strategy:
      fail-fast: false
      matrix:
        include:
          - { os: ubuntu-22.04, trust: env }
          - { os: windows-latest, trust: extra-root }
          - { os: macos-latest, trust: extra-root }
    runs-on: ${{ matrix.os }}
    defaults: { run: { shell: bash, working-directory: spikes/legacy-tls } }
    env:
      CARGO_TARGET_DIR: ${{ github.workspace }}/.targets/spike-tls
      MSYS_NO_PATHCONV: "1"
    steps:
      - uses: actions/checkout@v4            # pin to SHA
      - uses: dtolnay/rust-toolchain@stable  # pin to SHA
        with:
          targets: ${{ runner.os == 'macOS' && 'aarch64-apple-darwin,x86_64-apple-darwin' || '' }}
      - uses: actions/setup-python@v5        # pin to SHA
        with: { python-version: "3.12" }
      - if: runner.os == 'Windows'
        run: |
          echo "OPENSSL_SRC_PERL=C:/Strawberry/perl/bin/perl.exe" >> "$GITHUB_ENV"
          choco install nasm -y --no-progress
          echo "C:/Program Files/NASM" >> "$GITHUB_PATH"
          echo "RUSTFLAGS=-C target-feature=+crt-static" >> "$GITHUB_ENV"
          echo "PYTHON=python" >> "$GITHUB_ENV"
      - if: runner.os == 'macOS'
        run: echo "$(brew --prefix openssl@3)/bin" >> "$GITHUB_PATH"
      - run: cargo build --release --locked
      - if: runner.os == 'Windows'
        shell: pwsh
        run: |   # fail if the C runtime is dynamic
          $vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath
          $dumpbin = Get-ChildItem "$vs\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Select-Object -First 1
          & $dumpbin /dependents "$env:CARGO_TARGET_DIR\release\probe.exe" | Tee-Object deps.txt
          if (Select-String deps.txt -Pattern 'VCRUNTIME|MSVCP|api-ms-win-crt|ucrtbase') { throw 'dynamic CRT' }
      - run: TRUST_MODE=${{ matrix.trust }} scripts/run.sh | tee "evidence/${{ matrix.os }}.txt"
      - run: '"$CARGO_TARGET_DIR/release/probe" . --os-store-check github.com:443'
```

The full file adds the strict-only size build, the macOS universal and Rosetta step, and the artifact upload. When it passes, move the probe matrix into `mailsave-core`'s integration tests (servers started by the test harness) so the classification table stays tested on every platform.

## Added 19 December 2026: two things that changed under the decision

- **`openssl-sys` 0.9.119 and `openssl` 0.10.83 silently move the vendored build to OpenSSL 4.** From those releases on, the `vendored` feature pulls `openssl-src` 400.x, which is OpenSSL 4, not the 3.5 LTS line this ADR chose and tested. Nothing in the build says so; the tests of the legacy backend are what noticed. The workspace `Cargo.toml` therefore pins `openssl = "=0.10.82"`, `openssl-sys = "=0.9.118"` and `openssl-src = "=300.5.5"` exactly. Moving to OpenSSL 4 is a new decision that needs the whole legacy server matrix run again, because OpenSSL 4 removes more of what old servers need.
- **rustls has deprecated its `ring` crypto provider.** The workspace still selects `ring` explicitly, as decided here, and the deprecation shows only as a warning that the test support silences. Which provider replaces it (`aws-lc-rs` is the upstream default) affects build tools on Windows and the licence list, so the choice is deferred and listed in `docs/STATUS.md`.

The macOS behaviour that the first CI run exposed is now handled: macOS refuses a server certificate issued on or after 1 July 2019 that is valid for more than 825 days, even under a root the caller trusts, and reports only a generic failure. The certificate inspection names it (`CertificateProblem::ValidityTooLong`), so the connection test explains it and suggests pinning.

## Not tested, and why

- Windows and macOS: only Linux is available in this environment. See the previous section.
- DHE with a 512-bit group: no server would start with it (system OpenSSL 3.0.13 and vendored 3.5.5 / 3.6.3 all refuse), so whether the client accepts it is unknown. Such servers are export-grade era and rare; if one turns up the answer is the stunnel workaround.
- Real old server software (Exchange 2003, old Dovecot or Courier builds): the fixtures reproduce their protocol, suite and certificate traits, not their implementations. M0 spike 3 or the quirks corpus should add one real old server image if available.
- Renegotiation initiated by the server mid-session: `ALLOW_UNSAFE_LEGACY_RENEGOTIATION` is set, but no fixture renegotiates.
- SSLv3 through `openssl-src`'s `ssl3` feature: deliberately not tried (SEC-3).
- The `native-tls` and `boring` rows: read from source and vendor statements, not run.
