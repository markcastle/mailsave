//! The Strict and Pinned certificate profiles against modern servers, the
//! Plaintext profile, and required STARTTLS, over real handshakes with
//! throwaway local servers (acceptance tests A26 and A27 at the transport
//! level, ADR 0002 cases S1, S7 to S10, P1 to P5, P11, T1 to T3, T6, X1).
//!
//! These run in every build, with or without the `legacy-tls` feature.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod tls_support;

use mailsave_core::security::{
    CertificateCheck, CertificateProblem, ProfileSuggestion, SecurityProfileKind, TlsWrapping, Transport,
};
use mailsave_core::tls::{TlsBackendKind, TlsFailureKind, TlsVersion};
use tls_support::*;

const IMPLICIT: TlsWrapping = TlsWrapping::Implicit;
const STARTTLS: TlsWrapping = TlsWrapping::StartTls;

#[tokio::test]
async fn strict_connects_to_a_modern_server_and_reports_what_it_negotiated() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().good)).await;
    let connected = server
        .connect(&backends(), "localhost", strict(IMPLICIT))
        .await
        .unwrap();
    let negotiated = connected.negotiated.clone();
    assert_eq!(negotiated.profile, SecurityProfileKind::Strict);
    assert_eq!(negotiated.transport, Transport::ImplicitTls);
    let tls = negotiated.tls.unwrap();
    assert_eq!(tls.backend, TlsBackendKind::Rustls);
    assert_eq!(tls.version, TlsVersion::Tls13);
    assert!(tls.cipher_suite.starts_with("TLS_"), "{}", tls.cipher_suite);
    let peer = tls.peer.unwrap();
    assert_eq!(peer.fingerprint, pki().good.fingerprint());
    assert!(peer.subject.contains("localhost"), "{}", peer.subject);
    assert!(peer.issuer.contains("MailSave Test Root"), "{}", peer.issuer);
    assert_eq!(peer.names, ["localhost", "127.0.0.1"]);
    assert_eq!(peer.key_algorithm, "EC");
    assert!(!peer.self_signed);
    assert!(format!("{connected:?}").contains("Connected"));
    exchange(connected).await;
}

#[tokio::test]
async fn strict_uses_tls_1_2_when_that_is_the_best_the_server_has() {
    let server = TestServer::start(
        Prelude::Implicit,
        rustls_server(&pki().good, &[&rustls::version::TLS12]),
    )
    .await;
    let connected = server
        .connect(&backends(), "localhost", strict(IMPLICIT))
        .await
        .unwrap();
    let tls = connected.negotiated.tls.clone().unwrap();
    assert_eq!(tls.version, TlsVersion::Tls12);
    assert!(
        tls.cipher_suite.starts_with("TLS_ECDHE_ECDSA_WITH_"),
        "{}",
        tls.cipher_suite
    );
    exchange(connected).await;
}

#[tokio::test]
async fn strict_follows_a_chain_through_an_intermediate_and_accepts_an_ip_address() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().via_intermediate)).await;
    let connected = server
        .connect(&backends(), "localhost", strict(IMPLICIT))
        .await
        .unwrap();
    exchange(connected).await;
    let server = TestServer::start(Prelude::Implicit, modern(&pki().good)).await;
    let connected = server
        .connect(&backends(), "127.0.0.1", strict(IMPLICIT))
        .await
        .unwrap();
    exchange(connected).await;
}

/// A27: each certificate problem is named, the certificate's details come
/// with the failure, the suggestion is to pin exactly that certificate, and
/// pinning it then works.
#[tokio::test]
async fn bad_certificates_are_explained_and_work_once_pinned() {
    let pki = pki();
    let cases = [
        (&pki.self_signed, CertificateProblem::SelfSigned),
        (&pki.expired, CertificateProblem::Expired),
        (&pki.not_yet_valid, CertificateProblem::NotYetValid),
        (&pki.wrong_name, CertificateProblem::HostNameMismatch),
        (&pki.unknown_issuer, CertificateProblem::UnknownIssuer),
    ];
    let backends = backends();
    for (leaf, problem) in cases {
        let server = TestServer::start(Prelude::Implicit, modern(leaf)).await;
        let error = expect_failure(server.connect(&backends, "localhost", strict(IMPLICIT)).await);
        let TlsFailureKind::CertificateRejected { problems, presented } = error.kind().clone() else {
            panic!("{problem:?}: {:?}", error.kind());
        };
        assert_eq!(problems[0], problem, "{problems:?}");
        assert_eq!(presented, leaf.fingerprint());
        assert_eq!(error.backend(), Some(TlsBackendKind::Rustls));
        let peer = error.peer().unwrap();
        assert_eq!(peer.fingerprint, leaf.fingerprint());
        assert!(!peer.subject.is_empty() && !peer.issuer.is_empty());
        assert!(peer.not_before < peer.not_after);
        assert!(!error.detail().is_empty());
        assert!(error.to_string().contains("pin"), "{error}");
        assert_eq!(
            error.suggestion(&strict(IMPLICIT)),
            ProfileSuggestion::PinCertificate {
                presented: leaf.fingerprint(),
                problem
            }
        );

        let profile = strict(IMPLICIT).with_pinned_certificate(peer.fingerprint).unwrap();
        let connected = server.connect(&backends, "localhost", profile).await.unwrap();
        assert_eq!(connected.negotiated.profile, SecurityProfileKind::Pinned);
        exchange(connected).await;
    }
}

#[tokio::test]
async fn a_self_signed_certificate_reports_only_that_not_an_unknown_issuer_as_well() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().self_signed)).await;
    let error = expect_failure(server.connect(&backends(), "localhost", strict(IMPLICIT)).await);
    assert_eq!(
        error.kind(),
        &TlsFailureKind::CertificateRejected {
            problems: vec![CertificateProblem::SelfSigned],
            presented: pki().self_signed.fingerprint(),
        }
    );
    assert!(error.peer().unwrap().self_signed);
}

/// A27, second half: the certificate changes, the connection stops, and the
/// new certificate is offered for review, never accepted.
#[tokio::test]
async fn a_changed_certificate_stops_a_pinned_connection() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().renewed)).await;
    let profile = pinned(IMPLICIT, &pki().good);
    let error = expect_failure(server.connect(&backends(), "localhost", profile).await);
    assert_eq!(
        error.kind(),
        &TlsFailureKind::PinMismatch {
            expected: pki().good.fingerprint(),
            presented: pki().renewed.fingerprint(),
        }
    );
    assert_eq!(error.peer().unwrap().fingerprint, pki().renewed.fingerprint());
    assert_eq!(
        error.suggestion(&profile),
        ProfileSuggestion::ReviewChangedCertificate {
            presented: pki().renewed.fingerprint()
        }
    );
    assert!(error.to_string().contains("not the one you accepted"), "{error}");
}

/// P11: a server that copied the pinned certificate but not its key cannot
/// finish the handshake, pinned or Strict.
#[tokio::test]
async fn the_pinned_certificate_without_its_key_is_rejected() {
    let impostor = pki().good.with_key_of(&pki().renewed);
    let server = TestServer::start(Prelude::Implicit, modern(&impostor)).await;
    for profile in [pinned(IMPLICIT, &pki().good), strict(IMPLICIT)] {
        let error = expect_failure(server.connect(&backends(), "localhost", profile).await);
        assert_eq!(error.kind(), &TlsFailureKind::BadSignature, "{profile:?}");
        assert_eq!(error.suggestion(&profile), ProfileSuggestion::NoProfileHelps);
    }
}

#[tokio::test]
async fn required_starttls_upgrades_and_reports_the_transport() {
    let server = TestServer::start(Prelude::StartTls, modern(&pki().good)).await;
    let connected = server
        .connect(&backends(), "localhost", strict(STARTTLS))
        .await
        .unwrap();
    assert_eq!(connected.negotiated.transport, Transport::StartTls);
    assert_eq!(connected.negotiated.tls.as_ref().unwrap().version, TlsVersion::Tls13);
    exchange(connected).await;

    let server = TestServer::start(Prelude::StartTls, modern(&pki().self_signed)).await;
    let error = expect_failure(server.connect(&backends(), "localhost", strict(STARTTLS)).await);
    assert!(matches!(error.kind(), TlsFailureKind::CertificateRejected { .. }));
    let connected = server
        .connect(&backends(), "localhost", pinned(STARTTLS, &pki().self_signed))
        .await
        .unwrap();
    exchange(connected).await;
}

#[tokio::test]
async fn starttls_that_is_not_offered_fails_before_any_tls() {
    let server = TestServer::start(Prelude::StartTlsNotOffered, ServerTls::None).await;
    let error = expect_failure(server.connect(&backends(), "localhost", strict(STARTTLS)).await);
    assert_eq!(error.kind(), &TlsFailureKind::StartTlsNotOffered);
    assert_eq!(error.backend(), None);
    assert_eq!(error.suggestion(&strict(STARTTLS)), ProfileSuggestion::Plaintext);
}

#[tokio::test]
async fn data_injected_after_the_starttls_ok_stops_the_connection() {
    let server = TestServer::start(Prelude::StartTlsInjection, modern(&pki().good)).await;
    let error = expect_failure(server.connect(&backends(), "localhost", strict(STARTTLS)).await);
    assert_eq!(error.kind(), &TlsFailureKind::StartTlsInjection);
    assert_eq!(error.suggestion(&strict(STARTTLS)), ProfileSuggestion::NoProfileHelps);
}

/// A26: a server with no encryption is refused by a TLS profile, and the
/// suggestion is Plaintext; with Plaintext chosen it works.
#[tokio::test]
async fn a_server_without_encryption_needs_the_plaintext_profile() {
    let server = TestServer::start(Prelude::Plain, ServerTls::None).await;
    let error = expect_failure(server.connect(&backends(), "localhost", strict(IMPLICIT)).await);
    assert_eq!(error.kind(), &TlsFailureKind::NotTls, "{}", error.detail());
    assert_eq!(error.suggestion(&strict(IMPLICIT)), ProfileSuggestion::Plaintext);

    let connected = server.connect(&backends(), "localhost", plaintext()).await.unwrap();
    assert_eq!(connected.negotiated.profile, SecurityProfileKind::Plaintext);
    assert_eq!(connected.negotiated.transport, Transport::Plaintext);
    assert!(connected.negotiated.tls.is_none());
    exchange(connected).await;
}

/// SEC-1: a failed Strict attempt is exactly one connection. Nothing tries
/// again with weaker settings.
#[tokio::test]
async fn a_failed_strict_attempt_is_never_retried() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().expired)).await;
    let _ = expect_failure(server.connect(&backends(), "localhost", strict(IMPLICIT)).await);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(server.connections(), 1);
}

/// The play server itself: a TLS handshake sent to a server without TLS is
/// binary, and must not be mistaken for an IMAP command when its random
/// bytes happen to hold a line break. These are the first bytes of a real
/// handshake that once was (the eleven-byte header, then `S` and a line
/// feed where the random number starts).
#[tokio::test]
async fn the_plain_test_server_keeps_a_tls_handshake_out_of_its_command_log() {
    use tokio::io::AsyncWriteExt;

    let server = TestServer::start(Prelude::Plain, ServerTls::None).await;
    let hello = [
        0x16, 0x03, 0x01, 0x01, 0x16, 0x01, 0x00, 0x01, 0x12, 0x03, 0x03, b'S', b'\n', 0xfe, b'x', b'\n',
    ];
    let mut client = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    client.write_all(&hello).await.unwrap();
    client.shutdown().await.unwrap();
    server.settled_after(1).await;
    assert!(server.commands().is_empty());
    assert_eq!(server.stray_handshakes(), [hello.to_vec()]);

    // A client that does speak IMAP is logged as before.
    let connected = server.connect(&backends(), "localhost", plaintext()).await.unwrap();
    exchange(connected).await;
    server.settled_after(2).await;
    assert_eq!(server.commands(), ["NOOP"]);
}

#[tokio::test]
async fn a_closed_connection_is_a_network_failure() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        drop(tcp);
    });
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let host = mailsave_core::accounts::Host::parse("localhost").unwrap();
    let error = mailsave_core::tls::connect(&backends(), tcp, &host, &strict(IMPLICIT))
        .await
        .unwrap_err();
    assert!(matches!(error.kind(), TlsFailureKind::Io(_)), "{:?}", error.kind());
}

#[cfg(not(feature = "legacy-tls"))]
#[tokio::test]
async fn a_build_without_legacy_tls_refuses_a_legacy_profile_before_sending_anything() {
    let server = TestServer::start(Prelude::StartTls, modern(&pki().good)).await;
    let backends = backends();
    assert!(!backends.has_legacy_backend());
    assert_eq!(backends.legacy_backend_version(), None);
    for check in [
        CertificateCheck::TrustStore,
        CertificateCheck::Pinned(pki().good.fingerprint()),
    ] {
        let error = expect_failure(server.connect(&backends, "localhost", legacy(STARTTLS, check)).await);
        assert_eq!(error.kind(), &TlsFailureKind::LegacyBackendMissing);
        assert_eq!(error.backend(), None);
        assert!(error.to_string().contains("without Legacy TLS support"), "{error}");
    }
    let tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let host = mailsave_core::accounts::Host::parse("localhost").unwrap();
    let error = mailsave_core::tls::diagnose_with_legacy_tls(&backends, tcp, &host, STARTTLS)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), &TlsFailureKind::LegacyBackendMissing);
}

#[cfg(feature = "legacy-tls")]
#[tokio::test]
async fn the_legacy_backend_also_serves_modern_servers_with_the_same_trust() {
    let server = TestServer::start(Prelude::Implicit, modern(&pki().via_intermediate)).await;
    let connected = server
        .connect(&backends(), "localhost", legacy(IMPLICIT, CertificateCheck::TrustStore))
        .await
        .unwrap();
    let tls = connected.negotiated.tls.clone().unwrap();
    assert_eq!(tls.backend, TlsBackendKind::OpenSsl);
    assert_eq!(tls.version, TlsVersion::Tls13);
    assert_eq!(connected.negotiated.profile, SecurityProfileKind::LegacyTls);
    exchange(connected).await;
}
