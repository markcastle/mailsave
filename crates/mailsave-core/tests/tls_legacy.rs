//! Old servers: what Strict says about them, and how the Legacy TLS profile
//! (vendored OpenSSL) reaches them. Real handshakes with throwaway local
//! servers on the same vendored OpenSSL (acceptance test A25 at the
//! transport level, ADR 0002 cases S2 to S6, L1 to L4, L6 to L14, P6 to P10,
//! P12, T4, T5, T7 to T9).

#![cfg(feature = "legacy-tls")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod tls_support;

use mailsave_core::accounts::Host;
use mailsave_core::security::{
    CertificateCheck, CertificateProblem, ProfileSuggestion, SecurityProfileKind, TlsWrapping, Transport,
};
use mailsave_core::tls::{TlsBackendKind, TlsFailureKind, TlsVersion, diagnose_with_legacy_tls};
use openssl::ssl::SslVersion;
use tls_support::openssl_servers::{Old, openssl_server, rsa_pki};
use tls_support::*;

const IMPLICIT: TlsWrapping = TlsWrapping::Implicit;
const STARTTLS: TlsWrapping = TlsWrapping::StartTls;
const TRUST_STORE: CertificateCheck = CertificateCheck::TrustStore;

/// One old server from the spike's matrix.
struct OldCase {
    name: &'static str,
    old: Old,
    /// What Strict reports.
    strict: TlsFailureKind,
    /// What Legacy TLS negotiates.
    version: TlsVersion,
    cipher: &'static str,
}

fn old_cases() -> Vec<OldCase> {
    vec![
        OldCase {
            name: "TLS 1.0 only (S2, L1)",
            old: Old {
                only: Some(SslVersion::TLS1),
                ..Old::default()
            },
            strict: TlsFailureKind::ProtocolTooOld,
            version: TlsVersion::Tls10,
            cipher: "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
        },
        OldCase {
            name: "TLS 1.1 only (S3, L2)",
            old: Old {
                only: Some(SslVersion::TLS1_1),
                ..Old::default()
            },
            strict: TlsFailureKind::ProtocolTooOld,
            version: TlsVersion::Tls11,
            cipher: "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
        },
        OldCase {
            name: "TLS 1.2 with RSA key exchange only (S4, L3)",
            old: Old {
                only: Some(SslVersion::TLS1_2),
                ciphers: Some("AES128-SHA"),
                ..Old::default()
            },
            strict: TlsFailureKind::NoSharedCipher,
            version: TlsVersion::Tls12,
            cipher: "TLS_RSA_WITH_AES_128_CBC_SHA",
        },
        OldCase {
            name: "TLS 1.2 with 1024-bit DHE only (S5, L4)",
            old: Old {
                only: Some(SslVersion::TLS1_2),
                ciphers: Some("DHE-RSA-AES128-SHA"),
                dhe_1024: true,
            },
            strict: TlsFailureKind::NoSharedCipher,
            version: TlsVersion::Tls12,
            cipher: "TLS_DHE_RSA_WITH_AES_128_CBC_SHA",
        },
        OldCase {
            name: "TLS 1.0 with 3DES only (S6, L6)",
            old: Old {
                only: Some(SslVersion::TLS1),
                ciphers: Some("DES-CBC3-SHA"),
                ..Old::default()
            },
            strict: TlsFailureKind::ProtocolTooOld,
            version: TlsVersion::Tls10,
            cipher: "TLS_RSA_WITH_3DES_EDE_CBC_SHA",
        },
        OldCase {
            name: "TLS 1.0 with RC4 only (L7)",
            old: Old {
                only: Some(SslVersion::TLS1),
                ciphers: Some("RC4-SHA"),
                ..Old::default()
            },
            strict: TlsFailureKind::ProtocolTooOld,
            version: TlsVersion::Tls10,
            cipher: "TLS_RSA_WITH_RC4_128_SHA",
        },
    ]
}

/// A25: Strict fails with a cause that names Legacy TLS, in one attempt;
/// Legacy TLS then connects, exchanges data and reports what it used.
#[tokio::test]
async fn old_servers_are_named_by_strict_and_reached_by_legacy_tls() {
    let backends = backends();
    for case in old_cases() {
        let server = TestServer::start(Prelude::Implicit, openssl_server(&rsa_pki().good, case.old)).await;

        let error = expect_failure(server.connect(&backends, "localhost", strict(IMPLICIT)).await);
        assert_eq!(error.kind(), &case.strict, "{}: {}", case.name, error.detail());
        assert_eq!(error.backend(), Some(TlsBackendKind::Rustls));
        assert_eq!(
            error.suggestion(&strict(IMPLICIT)),
            ProfileSuggestion::LegacyTls,
            "{}",
            case.name
        );
        assert!(error.to_string().contains("Legacy TLS"), "{error}");
        assert_eq!(server.connections(), 1, "{}: no retry", case.name);

        let connected = server
            .connect(&backends, "localhost", legacy(IMPLICIT, TRUST_STORE))
            .await
            .unwrap_or_else(|error| panic!("{}: {error} ({})", case.name, error.detail()));
        assert_eq!(connected.negotiated.profile, SecurityProfileKind::LegacyTls);
        let tls = connected.negotiated.tls.clone().unwrap();
        assert_eq!(tls.backend, TlsBackendKind::OpenSsl);
        assert_eq!(tls.version, case.version, "{}", case.name);
        assert_eq!(tls.cipher_suite, case.cipher, "{}", case.name);
        assert_eq!(tls.peer.unwrap().fingerprint, rsa_pki().good.fingerprint());
        exchange(connected).await;
    }
}

/// L11 to L14 and P6 to P8: the legacy backend gives the same certificate
/// verdicts as rustls, through the same verifier, and pinning works.
#[tokio::test]
async fn legacy_tls_explains_bad_certificates_and_accepts_them_pinned() {
    let rsa = rsa_pki();
    let cases = [
        (&rsa.self_signed, CertificateProblem::SelfSigned),
        (&rsa.expired, CertificateProblem::Expired),
        (&rsa.wrong_name, CertificateProblem::HostNameMismatch),
        (&rsa.unknown_issuer, CertificateProblem::UnknownIssuer),
    ];
    let tls10 = Old {
        only: Some(SslVersion::TLS1),
        ..Old::default()
    };
    let backends = backends();
    for (leaf, problem) in cases {
        let server = TestServer::start(Prelude::Implicit, openssl_server(leaf, tls10)).await;
        let profile = legacy(IMPLICIT, TRUST_STORE);
        let error = expect_failure(server.connect(&backends, "localhost", profile).await);
        let TlsFailureKind::CertificateRejected { problems, presented } = error.kind().clone() else {
            panic!("{problem:?}: {:?} ({})", error.kind(), error.detail());
        };
        assert_eq!(problems[0], problem, "{problems:?}");
        assert_eq!(presented, leaf.fingerprint());
        assert_eq!(error.backend(), Some(TlsBackendKind::OpenSsl));
        assert_eq!(error.peer().unwrap().fingerprint, leaf.fingerprint());
        assert_eq!(
            error.suggestion(&profile),
            ProfileSuggestion::PinCertificate {
                presented: leaf.fingerprint(),
                problem
            }
        );

        let pinned_profile = profile.with_pinned_certificate(leaf.fingerprint()).unwrap();
        let connected = server.connect(&backends, "localhost", pinned_profile).await.unwrap();
        assert_eq!(connected.negotiated.profile, SecurityProfileKind::LegacyTlsPinned);
        assert_eq!(connected.negotiated.tls.as_ref().unwrap().version, TlsVersion::Tls10);
        exchange(connected).await;
    }
}

/// L9, L10: a 2008-style certificate (1024-bit RSA, SHA-1) from a trusted CA
/// is refused by the platform verifier as obsolete, and works pinned.
#[tokio::test]
async fn an_obsolete_certificate_is_named_and_works_pinned() {
    let leaf = &rsa_pki().old_1024_sha1;
    let tls10 = Old {
        only: Some(SslVersion::TLS1),
        ciphers: Some("AES128-SHA"),
        ..Old::default()
    };
    let server = TestServer::start(Prelude::Implicit, openssl_server(leaf, tls10)).await;
    let profile = legacy(IMPLICIT, TRUST_STORE);
    // The trust decision belongs to the operating system. Linux and macOS
    // refuse a 1024-bit, SHA-1 certificate even under a trusted root.
    // Windows still accepts one, so there the connection simply succeeds.
    let outcome = server.connect(&backends(), "localhost", profile).await;
    if !(cfg!(windows) && outcome.is_ok()) {
        let error = expect_failure(outcome);
        let TlsFailureKind::CertificateRejected { problems, .. } = error.kind().clone() else {
            panic!("{:?} ({})", error.kind(), error.detail());
        };
        assert!(
            problems.contains(&CertificateProblem::ObsoleteAlgorithm),
            "{problems:?}"
        );
        let peer = error.peer().unwrap();
        assert_eq!(peer.key_algorithm, "RSA");
        assert_eq!(peer.key_bits, Some(1024));
        assert!(
            peer.signature_algorithm.to_ascii_lowercase().contains("sha1"),
            "{}",
            peer.signature_algorithm
        );
    }

    let connected = server
        .connect(
            &backends(),
            "localhost",
            legacy(IMPLICIT, CertificateCheck::Pinned(leaf.fingerprint())),
        )
        .await
        .unwrap();
    exchange(connected).await;
}

/// P9 and P12 on the legacy backend: a different certificate is a pin
/// mismatch, and the pinned certificate without its key does not get in.
#[tokio::test]
async fn legacy_tls_pins_are_exact_and_still_check_the_key() {
    let rsa = rsa_pki();
    let tls10 = Old {
        only: Some(SslVersion::TLS1),
        ..Old::default()
    };
    let server = TestServer::start(Prelude::Implicit, openssl_server(&rsa.expired, tls10)).await;
    let profile = legacy(IMPLICIT, CertificateCheck::Pinned(rsa.good.fingerprint()));
    let error = expect_failure(server.connect(&backends(), "localhost", profile).await);
    assert_eq!(
        error.kind(),
        &TlsFailureKind::PinMismatch {
            expected: rsa.good.fingerprint(),
            presented: rsa.expired.fingerprint(),
        }
    );
    assert_eq!(
        error.suggestion(&profile),
        ProfileSuggestion::ReviewChangedCertificate {
            presented: rsa.expired.fingerprint()
        }
    );

    // rustls refuses a key that does not match, so the impostor is a rustls
    // server: the legacy backend also speaks to modern servers.
    let impostor = pki().good.with_key_of(&pki().renewed);
    let server = TestServer::start(Prelude::Implicit, modern(&impostor)).await;
    let profile = legacy(IMPLICIT, CertificateCheck::Pinned(pki().good.fingerprint()));
    let error = expect_failure(server.connect(&backends(), "localhost", profile).await);
    assert_eq!(error.kind(), &TlsFailureKind::BadSignature, "{}", error.detail());
    assert_eq!(error.suggestion(&profile), ProfileSuggestion::NoProfileHelps);
}

/// T4, T5, T7 to T9: STARTTLS in front of a TLS 1.0 server.
#[tokio::test]
async fn starttls_works_the_same_on_the_legacy_backend() {
    let tls10 = Old {
        only: Some(SslVersion::TLS1),
        ..Old::default()
    };
    let backends = backends();
    let server = TestServer::start(Prelude::StartTls, openssl_server(&rsa_pki().good, tls10)).await;
    let error = expect_failure(server.connect(&backends, "localhost", strict(STARTTLS)).await);
    assert_eq!(error.kind(), &TlsFailureKind::ProtocolTooOld);
    let connected = server
        .connect(&backends, "localhost", legacy(STARTTLS, TRUST_STORE))
        .await
        .unwrap();
    assert_eq!(connected.negotiated.transport, Transport::StartTls);
    assert_eq!(connected.negotiated.tls.as_ref().unwrap().version, TlsVersion::Tls10);
    exchange(connected).await;

    let server = TestServer::start(Prelude::StartTls, openssl_server(&rsa_pki().self_signed, tls10)).await;
    let pin = CertificateCheck::Pinned(rsa_pki().self_signed.fingerprint());
    let connected = server
        .connect(&backends, "localhost", legacy(STARTTLS, pin))
        .await
        .unwrap();
    exchange(connected).await;

    let server = TestServer::start(Prelude::StartTlsInjection, openssl_server(&rsa_pki().good, tls10)).await;
    let error = expect_failure(
        server
            .connect(&backends, "localhost", legacy(STARTTLS, TRUST_STORE))
            .await,
    );
    assert_eq!(error.kind(), &TlsFailureKind::StartTlsInjection);

    let server = TestServer::start(Prelude::StartTlsNotOffered, ServerTls::None).await;
    let error = expect_failure(
        server
            .connect(&backends, "localhost", legacy(STARTTLS, TRUST_STORE))
            .await,
    );
    assert_eq!(error.kind(), &TlsFailureKind::StartTlsNotOffered);
}

#[tokio::test]
async fn legacy_tls_to_a_server_without_encryption_says_so() {
    let server = TestServer::start(Prelude::Plain, ServerTls::None).await;
    let profile = legacy(IMPLICIT, TRUST_STORE);
    let error = expect_failure(server.connect(&backends(), "localhost", profile).await);
    assert_eq!(error.kind(), &TlsFailureKind::NotTls, "{}", error.detail());
    assert_eq!(error.suggestion(&profile), ProfileSuggestion::Plaintext);
}

#[tokio::test]
async fn a_closed_connection_is_a_network_failure_on_the_legacy_backend() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        drop(tcp);
    });
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let host = Host::parse("localhost").unwrap();
    let error = mailsave_core::tls::connect(&backends(), tcp, &host, &legacy(IMPLICIT, TRUST_STORE))
        .await
        .unwrap_err();
    assert!(matches!(error.kind(), TlsFailureKind::Io(_)), "{:?}", error.kind());
}

/// The opt-in diagnostic reports what an old server supports and what is
/// wrong with its certificate, without connecting for real.
#[tokio::test]
async fn the_diagnostic_handshake_reports_what_the_server_supports() {
    let backends = backends();
    let host = Host::parse("localhost").unwrap();
    assert!(backends.legacy_backend_version().unwrap().starts_with("OpenSSL 3.5."));

    let rc4 = Old {
        only: Some(SslVersion::TLS1),
        ciphers: Some("RC4-SHA"),
        ..Old::default()
    };
    let server = TestServer::start(Prelude::Implicit, openssl_server(&rsa_pki().good, rc4)).await;
    let tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let diagnosis = diagnose_with_legacy_tls(&backends, tcp, &host, IMPLICIT).await.unwrap();
    assert_eq!(diagnosis.version, TlsVersion::Tls10);
    assert_eq!(diagnosis.cipher_suite, "TLS_RSA_WITH_RC4_128_SHA");
    assert!(diagnosis.certificate_problems.is_empty());
    assert_eq!(diagnosis.peer.unwrap().fingerprint, rsa_pki().good.fingerprint());

    let tls11 = Old {
        only: Some(SslVersion::TLS1_1),
        ..Old::default()
    };
    let server = TestServer::start(Prelude::StartTls, openssl_server(&rsa_pki().self_signed, tls11)).await;
    let tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let diagnosis = diagnose_with_legacy_tls(&backends, tcp, &host, STARTTLS).await.unwrap();
    assert_eq!(diagnosis.version, TlsVersion::Tls11);
    assert_eq!(diagnosis.certificate_problems, [CertificateProblem::SelfSigned]);

    let server = TestServer::start(Prelude::Plain, ServerTls::None).await;
    let tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let error = diagnose_with_legacy_tls(&backends, tcp, &host, IMPLICIT)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), &TlsFailureKind::NotTls);
}
