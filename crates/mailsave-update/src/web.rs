//! The network, behind a two-method trait.
//!
//! [`Web`] is all the updater needs from the internet, so every rule above
//! it is tested with a pretend GitHub. [`GitHub`] is the real thing over
//! HTTPS; its own tests use a one-request server on this machine, never
//! the internet.
//!
//! No token is sent. MailSave's releases are public, and the command line
//! takes no secrets from arguments or environment variables (spec CLI-1).
//! The request carries nothing but a User-Agent naming the program, which
//! GitHub requires (spec SE-8: no identifiers).

use crate::error::UpdateError;
use std::time::Duration;

/// No MailSave build is anywhere near this; a larger download is refused
/// rather than filling the disk.
pub const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;

/// The two things the updater asks of the internet.
pub trait Web {
    /// A small JSON or text document, such as GitHub's description of the
    /// latest release.
    ///
    /// # Errors
    ///
    /// Any [`UpdateError`] describing why it could not be fetched.
    fn text(&self, url: &str) -> Result<String, UpdateError>;

    /// A release file, by its API address.
    ///
    /// # Errors
    ///
    /// Any [`UpdateError`] describing why it could not be fetched.
    fn bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError>;
}

/// GitHub over HTTPS.
pub struct GitHub {
    agent: ureq::Agent,
}

impl GitHub {
    /// A client that trusts what the operating system trusts, not a list
    /// baked into the program. Offices and schools often inspect traffic
    /// through a proxy whose certificate they install on their computers; a
    /// built-in list would reject it and the update would fail.
    pub fn new() -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            // Long enough for a slow line to bring down a whole program.
            .timeout_global(Some(Duration::from_secs(15 * 60)))
            .tls_config(tls)
            .build()
            .into();
        Self { agent }
    }

    fn get(&self, url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>, UpdateError> {
        self.agent
            .get(url)
            .header("User-Agent", "mailsave-update")
            .header("Accept", accept)
            .call()
            .map_err(|e| match e {
                ureq::Error::StatusCode(404) => UpdateError::NotFound,
                ureq::Error::StatusCode(401 | 403 | 429) => UpdateError::Refused,
                ureq::Error::StatusCode(code) => UpdateError::Unexpected(format!("status {code}")),
                other => UpdateError::Network(other.to_string()),
            })
    }
}

impl Default for GitHub {
    fn default() -> Self {
        Self::new()
    }
}

impl Web for GitHub {
    fn text(&self, url: &str) -> Result<String, UpdateError> {
        self.get(url, "application/vnd.github+json")?
            .body_mut()
            .read_to_string()
            .map_err(|e| UpdateError::Network(e.to_string()))
    }

    fn bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        self.get(url, "application/octet-stream")?
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD)
            .read_to_vec()
            .map_err(|e| UpdateError::Network(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A one-request web server on this machine, standing in for GitHub so
    /// the real HTTP code is exercised. Returns its address and, once
    /// joined, what it was sent.
    fn serve_once(status: &str, body: &'static [u8]) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            String::from_utf8_lossy(&request).to_lowercase()
        });
        (address, handle)
    }

    #[test]
    fn requests_ask_for_the_right_thing_and_carry_no_identifiers() {
        let (address, sent) = serve_once("200 OK", b"{\"tag_name\":\"v0.3.0\"}");
        let web = GitHub::default();
        assert_eq!(
            web.text(&format!("{address}/latest")).unwrap(),
            "{\"tag_name\":\"v0.3.0\"}"
        );
        let request = sent.join().unwrap();
        assert!(request.contains("accept: application/vnd.github+json"), "{request}");
        assert!(request.contains("user-agent: mailsave-update"), "{request}");
        assert!(!request.contains("authorization"), "{request}");
        assert!(!request.contains("cookie"), "{request}");

        let (address, sent) = serve_once("200 OK", b"program bytes");
        assert_eq!(web.bytes(&format!("{address}/asset")).unwrap(), b"program bytes");
        assert!(sent.join().unwrap().contains("accept: application/octet-stream"));
    }

    #[test]
    fn githubs_refusals_are_explained() {
        let web = GitHub::new();
        for (status, expected) in [
            ("404 Not Found", "Couldn't find a published MailSave release"),
            ("403 Forbidden", "Wait an hour"),
            ("429 Too Many Requests", "Wait an hour"),
            ("500 Internal Server Error", "something unexpected (status 500)"),
        ] {
            let (address, sent) = serve_once(status, b"{}");
            let err = web.text(&format!("{address}/latest")).unwrap_err().to_string();
            assert!(err.contains(expected), "{status}: {err}");
            sent.join().unwrap();
        }
    }

    #[test]
    fn an_address_that_is_not_listening_is_a_network_problem() {
        let web = GitHub::new();
        // Bind and drop, so the port is very likely closed.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}/nothing");
        assert!(matches!(web.text(&url), Err(UpdateError::Network(_))));
        assert!(matches!(web.bytes(&url), Err(UpdateError::Network(_))));
    }

    #[test]
    fn a_reply_that_is_cut_short_is_a_network_problem() {
        // Says 1000 bytes are coming, sends a handful, then hangs up.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nshort")
                    .unwrap();
            }
        });
        let web = GitHub::new();
        assert!(matches!(
            web.text(&format!("{address}/a")),
            Err(UpdateError::Network(_))
        ));
        assert!(matches!(
            web.bytes(&format!("{address}/b")),
            Err(UpdateError::Network(_))
        ));
        server.join().unwrap();
    }
}
