//! Throwaway TLS servers and certificates for the `tls` integration tests.
//!
//! Everything is made at test time, in memory: a test CA, an untrusted CA,
//! leaf certificates with each problem the connection test must explain, and
//! servers on 127.0.0.1 that speak exactly one dialect each. Modern servers
//! use rustls; old ones (TLS 1.0, 1.1, obsolete cipher suites) use the same
//! vendored OpenSSL the legacy backend links, so the tests need no system
//! `openssl` binary or Python. No key or certificate is ever written to disk.
//!
//! This ports the server matrix of the M0 spike (`spikes/legacy-tls`,
//! ADR 0002) into the test suite.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mailsave_core::accounts::Host;
use mailsave_core::clock::Timestamp;
use mailsave_core::security::{
    CertificateCheck, LegacyTlsAcknowledgement, PlaintextAcknowledgement, SecurityProfile, Sha256Fingerprint,
    TlsWrapping,
};
use mailsave_core::tls::{Connected, TlsBackends, TlsError, connect};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    date_time_ymd,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// The greeting every test server sends once the connection is secured.
pub const GREETING: &str = "* OK [CAPABILITY IMAP4rev1] test server ready";

/// A leaf certificate with its chain and private key.
#[derive(Clone)]
pub struct Leaf {
    /// Leaf first, then any intermediates, DER.
    pub chain: Vec<Vec<u8>>,
    /// PKCS#8 DER private key, matching the leaf unless built as an impostor.
    pub key: Vec<u8>,
}

impl Leaf {
    /// The pin a user would store after accepting this certificate.
    pub fn fingerprint(&self) -> Sha256Fingerprint {
        Sha256Fingerprint::of_certificate_der(&self.chain[0])
    }

    /// The same certificate presented with somebody else's key: what an
    /// attacker who copied the public certificate can do.
    pub fn with_key_of(&self, other: &Leaf) -> Leaf {
        Leaf {
            chain: self.chain.clone(),
            key: other.key.clone(),
        }
    }
}

/// A certificate authority made for the tests.
pub struct TestCa {
    params: CertificateParams,
    key: KeyPair,
    /// The CA certificate, DER.
    pub der: Vec<u8>,
}

impl TestCa {
    fn new(name: &str) -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params
            .distinguished_name
            .push(DnType::OrganizationName, "MailSave tests");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2099, 1, 1);
        let key = KeyPair::generate().unwrap();
        let der = params.self_signed(&key).unwrap().der().to_vec();
        Self { params, key, der }
    }

    /// An intermediate CA signed by this one.
    fn intermediate(&self, name: &str) -> TestCa {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2099, 1, 1);
        let key = KeyPair::generate().unwrap();
        let der = params
            .signed_by(&key, &Issuer::from_params(&self.params, &self.key))
            .unwrap()
            .der()
            .to_vec();
        TestCa { params, key, der }
    }

    /// A server certificate for `names`, valid between the two years.
    fn issue(&self, names: &[&str], key: KeyPair, from: i32, until: i32) -> Leaf {
        let params = leaf_params(names, from, until);
        let der = params
            .signed_by(&key, &Issuer::from_params(&self.params, &self.key))
            .unwrap()
            .der()
            .to_vec();
        Leaf {
            chain: vec![der],
            key: key.serialize_der(),
        }
    }
}

fn leaf_params(names: &[&str], from: i32, until: i32) -> CertificateParams {
    let mut params = CertificateParams::new(names.iter().map(|n| (*n).to_string()).collect::<Vec<_>>()).unwrap();
    params.distinguished_name.push(DnType::CommonName, names[0]);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    if (from, until) == (2020, 2099) {
        // "Valid" test certificates are short-lived on purpose. macOS refuses
        // a server certificate that is valid for more than 825 days, even
        // under a root the caller trusts, and reports it only as a generic
        // failure. A window around today passes on every platform.
        let now = std::time::SystemTime::now();
        params.not_before = (now - std::time::Duration::from_secs(24 * 60 * 60)).into();
        params.not_after = (now + std::time::Duration::from_secs(90 * 24 * 60 * 60)).into();
    } else {
        params.not_before = date_time_ymd(from, 1, 1);
        params.not_after = date_time_ymd(until, 1, 1);
    }
    params
}

/// Every certificate the tests use, made once per test binary.
pub struct Pki {
    /// The CA the backends are told to trust.
    pub ca: TestCa,
    /// Valid for `localhost` and `127.0.0.1`, issued by `ca`.
    pub good: Leaf,
    /// Another valid certificate for the same names: a "renewal".
    pub renewed: Leaf,
    /// Issued by an intermediate of `ca`; the chain carries the intermediate.
    pub via_intermediate: Leaf,
    /// Signed by itself.
    pub self_signed: Leaf,
    /// Valid 2020 to 2021.
    pub expired: Leaf,
    /// Valid from 2090.
    pub not_yet_valid: Leaf,
    /// For `mail.wrong.example`.
    pub wrong_name: Leaf,
    /// From a CA nobody trusts.
    pub unknown_issuer: Leaf,
}

/// The shared certificates.
pub fn pki() -> &'static Pki {
    static PKI: OnceLock<Pki> = OnceLock::new();
    PKI.get_or_init(|| {
        let ca = TestCa::new("MailSave Test Root");
        let rogue = TestCa::new("MailSave Untrusted Root");
        let intermediate = ca.intermediate("MailSave Test Intermediate");
        let names = ["localhost", "127.0.0.1"];
        let mut via_intermediate = intermediate.issue(&names, KeyPair::generate().unwrap(), 2020, 2099);
        via_intermediate.chain.push(intermediate.der.clone());
        let self_signed = {
            let key = KeyPair::generate().unwrap();
            let der = leaf_params(&names, 2020, 2099)
                .self_signed(&key)
                .unwrap()
                .der()
                .to_vec();
            Leaf {
                chain: vec![der],
                key: key.serialize_der(),
            }
        };
        Pki {
            good: ca.issue(&names, KeyPair::generate().unwrap(), 2020, 2099),
            renewed: ca.issue(&names, KeyPair::generate().unwrap(), 2020, 2099),
            via_intermediate,
            self_signed,
            expired: ca.issue(&names, KeyPair::generate().unwrap(), 2020, 2021),
            not_yet_valid: ca.issue(&names, KeyPair::generate().unwrap(), 2090, 2099),
            wrong_name: ca.issue(&["mail.wrong.example"], KeyPair::generate().unwrap(), 2020, 2099),
            unknown_issuer: rogue.issue(&names, KeyPair::generate().unwrap(), 2020, 2099),
            ca,
        }
    })
}

/// Backends that trust the test CA as well as the system's roots.
pub fn backends() -> TlsBackends {
    TlsBackends::with_additional_trust_anchors([pki().ca.der.clone()]).unwrap()
}

/// What a test server does before TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prelude {
    /// TLS from the first byte.
    Implicit,
    /// Greeting, CAPABILITY with STARTTLS, then `OK` to STARTTLS.
    StartTls,
    /// Greeting and CAPABILITY without STARTTLS.
    StartTlsNotOffered,
    /// `OK` to STARTTLS immediately followed by a plaintext response.
    StartTlsInjection,
    /// No TLS at all: greeting and IMAP over plain TCP.
    Plain,
}

/// How a test server encrypts.
#[derive(Clone)]
pub enum ServerTls {
    /// rustls with this configuration.
    Rustls(Arc<rustls::ServerConfig>),
    /// The vendored OpenSSL with this acceptor.
    #[cfg(feature = "legacy-tls")]
    OpenSsl(Arc<openssl::ssl::SslAcceptor>),
    /// No TLS (with [`Prelude::Plain`], [`Prelude::StartTlsNotOffered`]).
    None,
}

/// A running test server.
pub struct TestServer {
    /// Where it listens.
    pub addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    finished: Arc<AtomicUsize>,
    log: ServerLog,
}

/// What a server received where it expected IMAP, over all its connections.
#[derive(Clone, Default)]
struct ServerLog {
    /// The IMAP command lines, tags removed.
    commands: Arc<Mutex<Vec<String>>>,
    /// The raw bytes of each connection that opened with a TLS handshake
    /// instead of a command. See [`TestServer::stray_handshakes`].
    stray_handshakes: Arc<Mutex<Vec<Vec<u8>>>>,
}

/// The first byte of every TLS handshake record (RFC 8446, section 5.1). It
/// is a control character, so no IMAP command can start with it.
const TLS_HANDSHAKE_RECORD: u8 = 0x16;

impl TestServer {
    /// Starts a server that serves every connection the same way.
    pub async fn start(prelude: Prelude, tls: ServerTls) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let counter = accepted.clone();
        let finished = Arc::new(AtomicUsize::new(0));
        let done = finished.clone();
        let log = ServerLog::default();
        let shared = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let tls = tls.clone();
                let log = shared.clone();
                let done = done.clone();
                tokio::spawn(async move {
                    let _ = serve(tcp, prelude, tls, log).await;
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            addr,
            accepted,
            finished,
            log,
        }
    }

    /// The IMAP commands received after the connection was secured, without
    /// their tags, over all connections so far.
    pub fn commands(&self) -> Vec<String> {
        self.log.commands.lock().unwrap().clone()
    }

    /// Everything each client sent that opened with a TLS handshake where
    /// this server expected an IMAP command, one entry per connection.
    ///
    /// That is what a client that insists on encryption sends to a server
    /// that has none: it cannot know yet that nobody will answer. These
    /// bytes crossed the network unencrypted, so a test can search them for
    /// anything that should not have. They are kept apart from
    /// [`commands`](Self::commands) because a handshake is binary: about one
    /// in a hundred happens to contain a line break after a run of bytes
    /// that reads as text, and would otherwise be logged as a "command".
    pub fn stray_handshakes(&self) -> Vec<Vec<u8>> {
        self.log.stray_handshakes.lock().unwrap().clone()
    }

    /// How many TCP connections the server has accepted so far.
    pub fn connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// Waits until the server has accepted at least `connections`
    /// connections and finished with every one it accepted, so the logs
    /// hold all that those clients sent. Accepting happens on the server's
    /// own task, a moment after a client connects, which is why the caller
    /// says how many to wait for. Call it once the clients have gone: it
    /// does not return while one is still connected.
    pub async fn settled_after(&self, connections: usize) {
        loop {
            let accepted = self.accepted.load(Ordering::SeqCst);
            if accepted >= connections && self.finished.load(Ordering::SeqCst) == accepted {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Opens a TCP connection and secures it with `profile`.
    pub async fn connect(
        &self,
        backends: &TlsBackends,
        host: &str,
        profile: SecurityProfile,
    ) -> Result<Connected, TlsError> {
        let tcp = TcpStream::connect(self.addr).await.unwrap();
        connect(backends, tcp, &Host::parse(host).unwrap(), &profile).await
    }
}

type Io = Box<dyn IoStream>;
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

async fn serve(mut tcp: TcpStream, prelude: Prelude, tls: ServerTls, log: ServerLog) -> std::io::Result<()> {
    match prelude {
        Prelude::Implicit => {}
        Prelude::Plain => return imap(Box::new(tcp), log).await,
        Prelude::StartTls | Prelude::StartTlsNotOffered | Prelude::StartTlsInjection => {
            if !starttls_prelude(&mut tcp, prelude).await? {
                return Ok(());
            }
        }
    }
    let stream: Io = match tls {
        ServerTls::Rustls(config) => Box::new(tokio_rustls::TlsAcceptor::from(config).accept(tcp).await?),
        #[cfg(feature = "legacy-tls")]
        ServerTls::OpenSsl(acceptor) => {
            let ssl = openssl::ssl::Ssl::new(acceptor.context()).map_err(std::io::Error::other)?;
            let mut stream = tokio_openssl::SslStream::new(ssl, tcp).map_err(std::io::Error::other)?;
            std::pin::Pin::new(&mut stream)
                .accept()
                .await
                .map_err(std::io::Error::other)?;
            Box::new(stream)
        }
        ServerTls::None => return Ok(()),
    };
    imap(stream, log).await
}

/// The plaintext part of a STARTTLS server. Returns whether to go on to TLS.
async fn starttls_prelude(tcp: &mut TcpStream, prelude: Prelude) -> std::io::Result<bool> {
    let (read, mut write) = tcp.split();
    let mut read = BufReader::new(read);
    write.write_all(b"* OK test server, plaintext\r\n").await?;
    let mut line = String::new();
    loop {
        line.clear();
        if read.read_line(&mut line).await? == 0 {
            return Ok(false);
        }
        let tag = line.split_whitespace().next().unwrap_or("*").to_string();
        let command = line.split_whitespace().nth(1).unwrap_or("").to_ascii_uppercase();
        match command.as_str() {
            "CAPABILITY" if prelude == Prelude::StartTlsNotOffered => {
                write
                    .write_all(format!("* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n{tag} OK done\r\n").as_bytes())
                    .await?;
            }
            "CAPABILITY" => {
                write
                    .write_all(format!("* CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED\r\n{tag} OK done\r\n").as_bytes())
                    .await?;
            }
            "STARTTLS" if prelude == Prelude::StartTlsInjection => {
                write
                    .write_all(format!("{tag} OK begin TLS\r\n* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n").as_bytes())
                    .await?;
                return Ok(false);
            }
            "STARTTLS" => {
                write.write_all(format!("{tag} OK begin TLS\r\n").as_bytes()).await?;
                // Nothing may be buffered past this line: the reader only
                // ever holds what the client sent before its handshake.
                return Ok(read.buffer().is_empty());
            }
            _ => {
                write.write_all(format!("{tag} BAD unexpected\r\n").as_bytes()).await?;
            }
        }
    }
}

/// The secured part: greeting, then a very small IMAP server until the
/// client closes or logs out. It has one empty folder, `INBOX`, accepts any
/// `LOGIN` whose line does not contain the word `wrong`, and answers `OK`
/// to everything it does not know.
///
/// A client that opens with a TLS handshake instead of a command is not
/// speaking IMAP. Its bytes go to the stray handshake log, whole, and it
/// gets no answer beyond the greeting.
async fn imap(stream: Io, log: ServerLog) -> std::io::Result<()> {
    let (read, mut write) = tokio::io::split(stream);
    let mut read = BufReader::new(read);
    write.write_all(format!("{GREETING}\r\n").as_bytes()).await?;
    if read.fill_buf().await?.first() == Some(&TLS_HANDSHAKE_RECORD) {
        let mut sent = Vec::new();
        // The client may drop the connection rather than close it. What
        // arrived before that still counts.
        let _ = read.read_to_end(&mut sent).await;
        log.stray_handshakes.lock().unwrap().push(sent);
        return Ok(());
    }
    let mut line = String::new();
    loop {
        line.clear();
        if read.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let (tag, command) = line.trim_end().split_once(' ').unwrap_or(("*", ""));
        log.commands.lock().unwrap().push(command.to_owned());
        let upper = command.to_ascii_uppercase();
        let reply = if upper.starts_with("CAPABILITY") {
            format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n")
        } else if upper.starts_with("LOGIN") && command.contains("wrong") {
            format!("{tag} NO [AUTHENTICATIONFAILED] invalid credentials\r\n")
        } else if upper.starts_with("LIST") {
            format!("* LIST (\\HasNoChildren) \"/\" INBOX\r\n{tag} OK done\r\n")
        } else if upper.starts_with("EXAMINE") {
            format!("* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n{tag} OK [READ-ONLY] done\r\n")
        } else if upper.starts_with("LOGOUT") {
            write
                .write_all(format!("* BYE closing\r\n{tag} OK done\r\n").as_bytes())
                .await?;
            return write.shutdown().await;
        } else {
            format!("{tag} OK done\r\n")
        };
        write.write_all(reply.as_bytes()).await?;
    }
}

/// Proves bytes flow both ways over a connection: reads the greeting, sends
/// `NOOP`, reads the tagged `OK`.
pub async fn exchange(connected: Connected) {
    let (read, mut write) = tokio::io::split(connected.stream);
    let mut read = BufReader::new(read);
    let mut line = String::new();
    read.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim_end(), GREETING);
    write.write_all(b"a1 NOOP\r\n").await.unwrap();
    line.clear();
    read.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim_end(), "a1 OK done");
}

/// A rustls server configuration presenting `leaf` with its key, with the
/// given protocol versions.
pub fn rustls_server(leaf: &Leaf, versions: &[&'static rustls::SupportedProtocolVersion]) -> ServerTls {
    ServerTls::Rustls(Arc::new(rustls_config(leaf, versions)))
}

fn rustls_config(leaf: &Leaf, versions: &[&'static rustls::SupportedProtocolVersion]) -> rustls::ServerConfig {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let chain: Vec<CertificateDer<'static>> = leaf.chain.iter().cloned().map(CertificateDer::from).collect();
    let key = provider
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.key.clone())))
        .unwrap();
    // A resolver rather than `with_single_cert`, which would refuse a key
    // that does not match the certificate; the impostor tests need exactly
    // that mismatch.
    let certified = Arc::new(rustls::sign::CertifiedKey::new(chain, key));
    rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Fixed(certified)))
}

#[derive(Debug)]
struct Fixed(Arc<rustls::sign::CertifiedKey>);

impl rustls::server::ResolvesServerCert for Fixed {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// A modern server: TLS 1.2 and 1.3.
pub fn modern(leaf: &Leaf) -> ServerTls {
    rustls_server(leaf, &[&rustls::version::TLS13, &rustls::version::TLS12])
}

// Profiles, as the user would have chosen them.

pub fn strict(wrapping: TlsWrapping) -> SecurityProfile {
    SecurityProfile::Strict { wrapping }
}

pub fn pinned(wrapping: TlsWrapping, leaf: &Leaf) -> SecurityProfile {
    SecurityProfile::Pinned {
        wrapping,
        fingerprint: leaf.fingerprint(),
    }
}

pub fn legacy(wrapping: TlsWrapping, certificate: CertificateCheck) -> SecurityProfile {
    SecurityProfile::LegacyTls {
        wrapping,
        certificate,
        acknowledgement: LegacyTlsAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
    }
}

pub fn plaintext() -> SecurityProfile {
    SecurityProfile::Plaintext {
        acknowledgement: PlaintextAcknowledgement::given_by_user(Timestamp::UNIX_EPOCH),
    }
}

/// The error of a connection that was expected to fail.
pub fn expect_failure(result: Result<Connected, TlsError>) -> TlsError {
    match result {
        Ok(connected) => panic!("expected a failure, connected with {:?}", connected.negotiated),
        Err(error) => error,
    }
}

#[cfg(feature = "legacy-tls")]
pub mod openssl_servers {
    //! Old servers on the vendored OpenSSL, and certificates only OpenSSL
    //! can make (RSA keys, a 1024-bit RSA key with a SHA-1 signature).

    use super::*;
    use openssl::asn1::Asn1Time;
    use openssl::bn::{BigNum, MsbOption};
    use openssl::hash::MessageDigest;
    use openssl::pkey::PKey;
    use openssl::rsa::Rsa;
    use openssl::ssl::{SslAcceptor, SslMethod, SslOptions, SslVersion};
    use openssl::x509::extension::{BasicConstraints as Bc, SubjectAlternativeName};
    use openssl::x509::{X509, X509NameBuilder};

    /// RSA certificates: old suites (RSA key exchange, DHE-RSA, 3DES, RC4)
    /// need an RSA key.
    pub struct RsaPki {
        /// 2048-bit RSA leaf from the test CA.
        pub good: Leaf,
        /// 2048-bit RSA, self-signed.
        pub self_signed: Leaf,
        /// 2048-bit RSA from the test CA, expired.
        pub expired: Leaf,
        /// 2048-bit RSA from the test CA, for another name.
        pub wrong_name: Leaf,
        /// 2048-bit RSA from the untrusted CA.
        pub unknown_issuer: Leaf,
        /// What a 2008 server looks like: 1024-bit RSA, signed with SHA-1, by
        /// the trusted test CA.
        pub old_1024_sha1: Leaf,
    }

    pub fn rsa_pki() -> &'static RsaPki {
        // Before any OpenSSL call of our own: see `legacy_providers`.
        super::legacy_providers();
        static RSA: OnceLock<RsaPki> = OnceLock::new();
        RSA.get_or_init(|| {
            let pki = pki();
            let rogue = TestCa::new("MailSave Untrusted RSA Root");
            let names = ["localhost", "127.0.0.1"];
            let self_signed = {
                let key = rsa_key(2048);
                let der = leaf_params(&names, 2020, 2099)
                    .self_signed(&key)
                    .unwrap()
                    .der()
                    .to_vec();
                Leaf {
                    chain: vec![der],
                    key: key.serialize_der(),
                }
            };
            RsaPki {
                good: pki.ca.issue(&names, rsa_key(2048), 2020, 2099),
                self_signed,
                expired: pki.ca.issue(&names, rsa_key(2048), 2020, 2021),
                wrong_name: pki.ca.issue(&["mail.wrong.example"], rsa_key(2048), 2020, 2099),
                unknown_issuer: rogue.issue(&names, rsa_key(2048), 2020, 2099),
                old_1024_sha1: old_leaf(&pki.ca),
            }
        })
    }

    fn rsa_key(bits: u32) -> KeyPair {
        let der = PKey::from_rsa(Rsa::generate(bits).unwrap())
            .unwrap()
            .private_key_to_pkcs8()
            .unwrap();
        KeyPair::from_pkcs8_der_and_sign_algo(&PrivatePkcs8KeyDer::from(der), &rcgen::PKCS_RSA_SHA256).unwrap()
    }

    /// A leaf with a 1024-bit RSA key, signed by `ca` with SHA-1, built with
    /// OpenSSL because rcgen and ring refuse both.
    fn old_leaf(ca: &TestCa) -> Leaf {
        let ca_cert = X509::from_der(&ca.der).unwrap();
        let ca_key = PKey::private_key_from_pkcs8(&ca.key.serialize_der()).unwrap();
        let key = PKey::from_rsa(Rsa::generate(1024).unwrap()).unwrap();
        let mut name = X509NameBuilder::new().unwrap();
        name.append_entry_by_text("CN", "localhost").unwrap();
        let name = name.build();
        let mut builder = X509::builder().unwrap();
        builder.set_version(2).unwrap();
        let mut serial = BigNum::new().unwrap();
        serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
        builder.set_serial_number(&serial.to_asn1_integer().unwrap()).unwrap();
        builder.set_subject_name(&name).unwrap();
        builder.set_issuer_name(ca_cert.subject_name()).unwrap();
        builder.set_pubkey(&key).unwrap();
        builder
            .set_not_before(&Asn1Time::from_str("20200101000000Z").unwrap())
            .unwrap();
        builder
            .set_not_after(&Asn1Time::from_str("20990101000000Z").unwrap())
            .unwrap();
        builder.append_extension(Bc::new().build().unwrap()).unwrap();
        let san = SubjectAlternativeName::new()
            .dns("localhost")
            .ip("127.0.0.1")
            .build(&builder.x509v3_context(Some(&ca_cert), None))
            .unwrap();
        builder.append_extension(san).unwrap();
        builder.sign(&ca_key, MessageDigest::sha1()).unwrap();
        Leaf {
            chain: vec![builder.build().to_der().unwrap()],
            key: key.private_key_to_pkcs8().unwrap(),
        }
    }

    /// An old server's settings.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Old {
        /// Highest (and lowest) version it speaks; `None` for 1.0 to 1.3.
        pub only: Option<SslVersion>,
        /// OpenSSL cipher list for TLS 1.2 and below.
        pub ciphers: Option<&'static str>,
        /// Offer DHE with the 1024-bit RFC 5114 group.
        pub dhe_1024: bool,
    }

    /// An OpenSSL server presenting `leaf` with the given old settings, at
    /// security level 0 so it may use them at all.
    pub fn openssl_server(leaf: &Leaf, old: Old) -> ServerTls {
        super::legacy_providers();
        let mut builder = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).unwrap();
        builder.set_security_level(0);
        builder.clear_options(SslOptions::NO_TLSV1 | SslOptions::NO_TLSV1_1);
        builder
            .set_certificate(&X509::from_der(&leaf.chain[0]).unwrap())
            .unwrap();
        for extra in &leaf.chain[1..] {
            builder.add_extra_chain_cert(X509::from_der(extra).unwrap()).unwrap();
        }
        builder
            .set_private_key(&PKey::private_key_from_pkcs8(&leaf.key).unwrap())
            .unwrap();
        builder
            .set_min_proto_version(old.only.or(Some(SslVersion::TLS1)))
            .unwrap();
        builder.set_max_proto_version(old.only).unwrap();
        if let Some(ciphers) = old.ciphers {
            builder.set_cipher_list(&format!("{ciphers}:@SECLEVEL=0")).unwrap();
        } else {
            builder.set_cipher_list("ALL:@SECLEVEL=0").unwrap();
        }
        if old.dhe_1024 {
            builder.set_tmp_dh(&openssl::dh::Dh::get_1024_160().unwrap()).unwrap();
        }
        ServerTls::OpenSsl(Arc::new(builder.build()))
    }
}

/// Loads OpenSSL's legacy provider (for RC4 servers) the same way the
/// backend does: once, kept for the life of the process.
///
/// Every test helper that calls OpenSSL directly calls this first. While
/// one thread is loading a provider explicitly, OpenSSL stops offering its
/// implicit default provider, so another thread generating a key at that
/// moment fails with "unable to fetch drbg". Waiting here until both
/// providers are loaded closes that window. The product is not exposed to
/// it: it only uses OpenSSL after loading the providers itself.
#[cfg(feature = "legacy-tls")]
pub fn legacy_providers() {
    static PROVIDERS: OnceLock<(openssl::provider::Provider, openssl::provider::Provider)> = OnceLock::new();
    PROVIDERS.get_or_init(|| {
        (
            openssl::provider::Provider::load(None, "default").unwrap(),
            openssl::provider::Provider::load(None, "legacy").unwrap(),
        )
    });
}
