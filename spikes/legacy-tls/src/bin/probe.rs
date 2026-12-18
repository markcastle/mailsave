//! Runs the spike's connection matrix against the local test servers and
//! prints a markdown table. Each row says what was expected and what
//! happened; the process exits non-zero if any expectation failed.
//!
//! Usage: probe CERTDIR [--no-legacy-provider] [--filter TEXT]
//!
//! The probe trusts only CERTDIR/ca.pem, through SSL_CERT_FILE, which
//! `rustls-native-certs` (used by the platform verifier on Linux) honours.
//! The run script sets it; on Windows and macOS the OS store is used instead.

use legacy_tls_spike::cert::CertSummary;
use legacy_tls_spike::failure::Suggestion;
#[cfg(feature = "legacy-tls")]
use legacy_tls_spike::legacy::LegacyKnobs;
use legacy_tls_spike::{
    Backends, Fingerprint, SecurityProfile, TlsFailure, TlsFailureKind, Transport, Trust, Wrapping, connect,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[derive(Clone, Copy)]
enum Exchange {
    /// openssl s_server -rev: send a line, get it back reversed.
    Rev,
    /// fake-imapd implicit TLS: greeting then NOOP.
    ImapGreeting,
    /// After STARTTLS: no greeting, ask CAPABILITY again.
    ImapAfterStartTls,
}

#[derive(Clone, Copy)]
enum P {
    Strict,
    Legacy,
    Pin(&'static str),
    LegacyPin(&'static str),
    Plain,
}

#[derive(Clone, Copy)]
enum Knobs {
    Profile,
    #[cfg_attr(not(feature = "legacy-tls"), allow(dead_code))]
    NoSeclevel0,
    #[cfg_attr(not(feature = "legacy-tls"), allow(dead_code))]
    MinTls12,
    #[cfg_attr(not(feature = "legacy-tls"), allow(dead_code))]
    NoLegacyServerConnect,
}

struct Case {
    id: &'static str,
    port: u16,
    wrap: Wrapping,
    p: P,
    knobs: Knobs,
    ex: Exchange,
    expect: &'static str,
}

const fn c(id: &'static str, port: u16, p: P, ex: Exchange, expect: &'static str) -> Case {
    Case {
        id,
        port,
        wrap: Wrapping::Implicit,
        p,
        knobs: Knobs::Profile,
        ex,
        expect,
    }
}

const fn st(id: &'static str, port: u16, p: P, expect: &'static str) -> Case {
    Case {
        id,
        port,
        wrap: Wrapping::StartTls,
        p,
        knobs: Knobs::Profile,
        ex: Exchange::ImapAfterStartTls,
        expect,
    }
}

use Exchange::{ImapGreeting as G, Rev as R};

fn cases() -> Vec<Case> {
    vec![
        // Strict (rustls) against everything.
        c("S1 modern", 19001, P::Strict, R, "ok"),
        c("S2 tls1.0", 19002, P::Strict, R, "ProtocolTooOld"),
        c("S3 tls1.1", 19003, P::Strict, R, "ProtocolTooOld"),
        c("S4 tls1.2 RSA-kx AES-CBC-SHA1", 19004, P::Strict, R, "NoSharedCipher"),
        c("S5 tls1.2 DHE-1024", 19005, P::Strict, R, "NoSharedCipher"),
        c("S6 tls1.0 3DES", 19020, P::Strict, G, "ProtocolTooOld"),
        c("S7 self-signed", 19007, P::Strict, R, "Cert[SelfSigned]"),
        c("S8 expired", 19008, P::Strict, R, "Cert[Expired]"),
        c("S9 wrong name", 19009, P::Strict, R, "Cert[WrongHostName]"),
        c("S10 unknown issuer", 19010, P::Strict, R, "Cert[UnknownIssuer]"),
        // Legacy (OpenSSL) handshakes.
        c("L1 tls1.0", 19002, P::Legacy, R, "ok"),
        c("L2 tls1.1", 19003, P::Legacy, R, "ok"),
        c("L3 tls1.2 RSA-kx AES-CBC-SHA1", 19004, P::Legacy, R, "ok"),
        c("L4 tls1.2 DHE-1024", 19005, P::Legacy, R, "ok"),
        c("L5 tls1.0 DHE-512", 19006, P::Legacy, G, "?"),
        c("L6 tls1.0 3DES", 19020, P::Legacy, G, "ok"),
        c("L7 tls1.0 RC4", 19021, P::Legacy, G, "ok"),
        c("L8 modern server via legacy backend", 19001, P::Legacy, R, "ok"),
        c("L9 tls1.0 RSA-1024 SHA-1 cert, OS trust", 19011, P::Legacy, R, "?"),
        c(
            "L10 tls1.0 RSA-1024 SHA-1 cert, pinned",
            19011,
            P::LegacyPin("old1024sha1"),
            R,
            "ok",
        ),
        c("L11 self-signed, OS trust", 19007, P::Legacy, R, "Cert[SelfSigned]"),
        c("L12 expired, OS trust", 19008, P::Legacy, R, "Cert[Expired]"),
        c("L13 wrong name, OS trust", 19009, P::Legacy, R, "Cert[WrongHostName]"),
        c(
            "L14 unknown issuer, OS trust",
            19010,
            P::Legacy,
            R,
            "Cert[UnknownIssuer]",
        ),
        // Which legacy knobs matter.
        Case {
            knobs: Knobs::NoSeclevel0,
            ..c("K1 tls1.0 without SECLEVEL=0", 19002, P::Legacy, R, "?")
        },
        Case {
            knobs: Knobs::MinTls12,
            ..c("K2 tls1.0 with min TLS 1.2", 19002, P::Legacy, R, "ProtocolTooOld")
        },
        Case {
            knobs: Knobs::NoSeclevel0,
            ..c("K3 DHE-1024 without SECLEVEL=0", 19005, P::Legacy, R, "?")
        },
        Case {
            knobs: Knobs::NoSeclevel0,
            ..c("K4 3DES without SECLEVEL=0", 19020, P::Legacy, G, "?")
        },
        // A server without RFC 5746 (tlslite-ng fixture, see no-ri-server.py).
        c("R1 no-RFC5746 server, strict", 19030, P::Strict, R, "?"),
        c("R2 no-RFC5746 server, legacy profile", 19030, P::Legacy, R, "ok"),
        Case {
            knobs: Knobs::NoLegacyServerConnect,
            ..c(
                "R3 no-RFC5746 server, legacy without LEGACY_SERVER_CONNECT",
                19030,
                P::Legacy,
                R,
                "InsecureRenegotiation",
            )
        },
        // Pinning, both backends.
        c("P1 rustls pin self-signed", 19007, P::Pin("selfsigned"), R, "ok"),
        c("P2 rustls pin expired", 19008, P::Pin("expired"), R, "ok"),
        c("P3 rustls pin wrong name", 19009, P::Pin("wrongname"), R, "ok"),
        c("P4 rustls pin unknown issuer", 19010, P::Pin("unknownissuer"), R, "ok"),
        c("P5 rustls wrong pin", 19007, P::Pin("good"), R, "PinMismatch"),
        c("P6 openssl pin self-signed", 19007, P::LegacyPin("selfsigned"), R, "ok"),
        c("P7 openssl pin expired", 19008, P::LegacyPin("expired"), R, "ok"),
        c("P8 openssl pin wrong name", 19009, P::LegacyPin("wrongname"), R, "ok"),
        c("P9 openssl wrong pin", 19007, P::LegacyPin("good"), R, "PinMismatch"),
        c("P10 openssl pin on tls1.0 server", 19002, P::LegacyPin("good"), R, "ok"),
        // Impostor: right certificate, wrong private key. Pinning must still
        // fail because the handshake signature is checked.
        c(
            "P11 rustls pin, impostor key",
            19031,
            P::Pin("good"),
            R,
            "BadHandshakeSignature",
        ),
        c(
            "P12 openssl pin, impostor key",
            19031,
            P::LegacyPin("good"),
            R,
            "BadHandshakeSignature",
        ),
        // STARTTLS.
        st("T1 STARTTLS modern, rustls", 19022, P::Strict, "ok"),
        st("T2 no STARTTLS offered, rustls", 19023, P::Strict, "StartTlsNotOffered"),
        st(
            "T3 no STARTTLS offered, openssl",
            19023,
            P::Legacy,
            "StartTlsNotOffered",
        ),
        st("T4 STARTTLS to tls1.0, rustls", 19024, P::Strict, "ProtocolTooOld"),
        st("T5 STARTTLS to tls1.0, openssl", 19024, P::Legacy, "ok"),
        st("T6 STARTTLS injection, rustls", 19025, P::Strict, "StartTlsInjection"),
        st("T7 STARTTLS injection, openssl", 19025, P::Legacy, "StartTlsInjection"),
        st("T8 STARTTLS self-signed, rustls pin", 19026, P::Pin("selfsigned"), "ok"),
        st(
            "T9 STARTTLS self-signed, openssl pin",
            19026,
            P::LegacyPin("selfsigned"),
            "ok",
        ),
        st("T10 STARTTLS self-signed, strict", 19026, P::Strict, "Cert[SelfSigned]"),
        // Plaintext.
        Case {
            wrap: Wrapping::Implicit,
            ex: G,
            ..st("X1 plaintext", 19023, P::Plain, "ok")
        },
    ]
}

fn pin(dir: &str, name: &str) -> Fingerprint {
    std::fs::read_to_string(format!("{dir}/{name}.sha256"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(Fingerprint([0; 32]))
}

fn short(kind: &TlsFailureKind) -> String {
    match kind {
        TlsFailureKind::Certificate(p) => format!("Cert{p:?}"),
        TlsFailureKind::PinMismatch { .. } => "PinMismatch".into(),
        k => format!("{k:?}"),
    }
}

fn suggestion(s: Suggestion) -> &'static str {
    match s {
        Suggestion::LegacyTls => "Legacy TLS",
        Suggestion::PinCertificate => "Pin certificate",
        Suggestion::LegacyTlsAndPin => "Legacy TLS + pin",
        Suggestion::ReviewNewCertificate => "Review new certificate",
        Suggestion::NoProfileHelps => "none",
    }
}

async fn exchange(stream: &mut Box<dyn legacy_tls_spike::connect::MailStream>, ex: Exchange) -> Result<String, String> {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    let io = |e: std::io::Error| e.to_string();
    match ex {
        Exchange::Rev => {
            r.get_mut().write_all(b"mailsave-ping\n").await.map_err(io)?;
            r.read_line(&mut line).await.map_err(io)?;
            let ok = line.trim_end() == "gnip-evasliam";
            if ok {
                Ok("ping reversed".into())
            } else {
                Err(format!("got {line:?}"))
            }
        }
        Exchange::ImapGreeting => {
            r.read_line(&mut line).await.map_err(io)?;
            if !line.starts_with("* OK") {
                return Err(format!("greeting {line:?}"));
            }
            r.get_mut().write_all(b"a1 NOOP\r\n").await.map_err(io)?;
            line.clear();
            r.read_line(&mut line).await.map_err(io)?;
            if line.starts_with("a1 OK") {
                Ok("greeting+NOOP".into())
            } else {
                Err(format!("got {line:?}"))
            }
        }
        Exchange::ImapAfterStartTls => {
            r.get_mut().write_all(b"a1 CAPABILITY\r\n").await.map_err(io)?;
            loop {
                line.clear();
                if r.read_line(&mut line).await.map_err(io)? == 0 {
                    return Err("eof".into());
                }
                if line.starts_with("a1 OK") {
                    return Ok("CAPABILITY after TLS".into());
                }
            }
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(dir) = args.get(1).cloned() else {
        eprintln!("usage: probe CERTDIR [--no-legacy-provider] [--filter TEXT]");
        std::process::exit(2);
    };
    let no_legacy_provider = args.iter().any(|a| a == "--no-legacy-provider");
    let filter = args
        .iter()
        .position(|a| a == "--filter")
        .and_then(|i| args.get(i + 1))
        .cloned();
    // SPIKE_EXTRA_ROOT=path/ca.pem: trust the spike CA as an extra anchor
    // through the OS verifier instead of via SSL_CERT_FILE (Windows, macOS).
    let built = match std::env::var("SPIKE_EXTRA_ROOT") {
        Ok(path) => {
            use rustls::pki_types::{CertificateDer, pem::PemObject};
            match CertificateDer::from_pem_file(&path) {
                Ok(root) => {
                    legacy_tls_spike::strict::StrictBackend::with_extra_roots(vec![root]).map(Backends::from_strict)
                }
                Err(e) => {
                    eprintln!("cannot read {path}: {e:?}");
                    std::process::exit(2);
                }
            }
        }
        Err(_) => Backends::new(),
    };
    let backends = match built {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot build backends: {e}");
            std::process::exit(2);
        }
    };
    // --os-store-check HOST:PORT: one Strict handshake against a server with
    // a publicly trusted certificate, to prove the OS trust store itself is
    // used (CI only; the spike never contacts external hosts by default).
    if let Some(target) = args
        .iter()
        .position(|a| a == "--os-store-check")
        .and_then(|i| args.get(i + 1))
    {
        let host = target.rsplit_once(':').map_or(target.as_str(), |(h, _)| h);
        let result = match TcpStream::connect(target.as_str()).await {
            Ok(tcp) => connect(&backends, tcp, host, Wrapping::Implicit, SecurityProfile::STRICT)
                .await
                .map(|c| c.negotiated),
            Err(e) => {
                println!("OS store check {target}: TCP error {e}");
                std::process::exit(1);
            }
        };
        match result {
            Ok(n) => {
                println!("OS store check {target}: ok, {} {}", n.protocol, n.cipher);
                if let Some(p) = &n.peer {
                    print_cert(p);
                }
                return;
            }
            Err(f) => {
                println!("OS store check {target}: FAIL {:?}: {}", f.kind, f.detail);
                std::process::exit(1);
            }
        }
    }
    #[cfg(feature = "legacy-tls")]
    println!("Linked OpenSSL: {}\n", legacy_tls_spike::legacy::openssl_version());
    println!("| Case | Profile | Expected | Observed | Protocol | Cipher | Suggested profile | Bytes | ms | Check |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    let mut failures = 0;
    let mut details: Vec<(String, TlsFailure)> = Vec::new();
    for case in cases() {
        if filter.as_ref().is_some_and(|f| !case.id.contains(f.as_str())) {
            continue;
        }
        let profile = match case.p {
            P::Strict => SecurityProfile::STRICT,
            P::Legacy => SecurityProfile::Tls {
                transport: Transport::Legacy,
                trust: Trust::System,
            },
            P::Pin(n) => SecurityProfile::Tls {
                transport: Transport::Modern,
                trust: Trust::Pinned(pin(&dir, n)),
            },
            P::LegacyPin(n) => SecurityProfile::Tls {
                transport: Transport::Legacy,
                trust: Trust::Pinned(pin(&dir, n)),
            },
            P::Plain => SecurityProfile::Plaintext,
        };
        let started = Instant::now();
        let tcp = match TcpStream::connect(("127.0.0.1", case.port)).await {
            Ok(t) => t,
            Err(e) => {
                let check = if case.expect == "?" { "recorded" } else { "FAIL" };
                println!(
                    "| {} | {} | {} | TCP error: {e} | | | | | | {check} |",
                    case.id,
                    profile.label(),
                    case.expect
                );
                if case.expect != "?" {
                    failures += 1;
                }
                continue;
            }
        };
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            run(&backends, tcp, &case, profile, no_legacy_provider),
        )
        .await;
        let ms = started.elapsed().as_millis();
        let (observed, proto, cipher, sugg, bytes) = match result {
            Err(_) => (
                "timeout".to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ),
            Ok(Ok((neg, mut conn))) => {
                let b = exchange(&mut conn, case.ex)
                    .await
                    .unwrap_or_else(|e| format!("exchange failed: {e}"));
                ("ok".into(), neg.protocol, neg.cipher, String::new(), b)
            }
            Ok(Err(f)) => {
                let s = short(&f.kind);
                let sg = suggestion(f.suggestion()).to_string();
                details.push((case.id.to_string(), f));
                (s, String::new(), String::new(), sg, String::new())
            }
        };
        // Without the legacy provider RC4 is expected to be unavailable.
        let expect = if no_legacy_provider && case.id.starts_with("L7 ") {
            "NoSharedCipher"
        } else {
            case.expect
        };
        let pass = expect == "?" || observed == expect;
        if !pass {
            failures += 1;
        }
        let check = if expect == "?" {
            "recorded"
        } else if pass {
            "pass"
        } else {
            "FAIL"
        };
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            case.id,
            profile.label(),
            expect,
            observed,
            proto,
            cipher,
            sugg,
            bytes,
            ms,
            check
        );
    }
    println!("\nFailure details (what the SEC-4 dialog and the diagnostic log would get):\n");
    for (id, f) in &details {
        println!(
            "- {id}: {:?} via {:?}; library said: {}",
            f.kind,
            f.backend,
            f.detail.replace('|', "/")
        );
        if let Some(p) = &f.peer {
            print_cert(p);
        }
    }
    if failures > 0 {
        println!("\n{failures} expectation(s) failed");
        std::process::exit(1);
    }
    println!("\nall expectations met");
}

fn print_cert(p: &CertSummary) {
    println!(
        "  - subject `{}`, issuer `{}`, valid {} to {}, names {:?}, {} {}-bit, self-signed {}, SHA-256 {}",
        p.subject,
        p.issuer,
        p.not_before,
        p.not_after,
        p.names,
        p.signature_algorithm,
        p.key_bits.unwrap_or(0),
        p.self_signed,
        p.fingerprint
    );
}

async fn run(
    backends: &Backends,
    tcp: TcpStream,
    case: &Case,
    profile: SecurityProfile,
    no_legacy_provider: bool,
) -> Result<
    (
        legacy_tls_spike::Negotiated,
        Box<dyn legacy_tls_spike::connect::MailStream>,
    ),
    TlsFailure,
> {
    let custom = !matches!(case.knobs, Knobs::Profile) || no_legacy_provider;
    #[cfg(feature = "legacy-tls")]
    if custom
        && let SecurityProfile::Tls {
            transport: Transport::Legacy,
            trust,
        } = profile
    {
        let mut tcp = tcp;
        if case.wrap == Wrapping::StartTls {
            legacy_tls_spike::starttls::negotiate(&mut tcp).await?;
        }
        let mut k = LegacyKnobs::PROFILE;
        match case.knobs {
            Knobs::Profile => {}
            Knobs::NoSeclevel0 => k.seclevel0 = false,
            Knobs::MinTls12 => k.min_tls10 = false,
            Knobs::NoLegacyServerConnect => k.legacy_server_connect = false,
        }
        if no_legacy_provider {
            k.legacy_provider = false;
        }
        let (s, n) = backends.legacy.connect_with(tcp, "localhost", trust, k).await?;
        return Ok((n, Box::new(s)));
    }
    let _ = custom;
    let c = connect(backends, tcp, "localhost", case.wrap, profile).await?;
    Ok((c.negotiated, c.stream))
}
