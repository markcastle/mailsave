//! The network as the connection pipeline sees it: look up a name, open a
//! connection.
//!
//! [`Network`] is a real I/O boundary (specification AR-3). Production code
//! uses [`SystemNetwork`], which asks the operating system. Tests supply
//! their own, so every phase of a connection can be made to fail without a
//! network, and a made-up host name can lead to a test server on this
//! machine.

use std::future::Future;
use std::io;
use std::net::SocketAddr;

use tokio::net::TcpStream;

use crate::accounts::Host;
use crate::tls::MailStream;

/// Name lookup and TCP connections.
///
/// Neither method has a timeout of its own: the pipeline wraps both
/// (specification RL-5). An implementation must not retry and must not
/// substitute another host or port.
pub trait Network: Send + Sync {
    /// The addresses of `host`, each with `port` filled in, in the order
    /// they should be tried. Called only for names: an IP address typed as
    /// the host is used directly.
    ///
    /// # Errors
    ///
    /// The lookup's error. An empty list is a valid answer and means the
    /// name exists but has no address.
    fn resolve(&self, host: &Host, port: u16) -> impl Future<Output = io::Result<Vec<SocketAddr>>> + Send;

    /// Opens a TCP connection to one address.
    ///
    /// # Errors
    ///
    /// The operating system's error (refused, unreachable, and so on).
    fn connect(&self, address: SocketAddr) -> impl Future<Output = io::Result<Box<dyn MailStream>>> + Send;
}

/// The real network: the operating system's resolver and TCP stack.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemNetwork;

impl Network for SystemNetwork {
    async fn resolve(&self, host: &Host, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host.as_str(), port)).await?.collect())
    }

    async fn connect(&self, address: SocketAddr) -> io::Result<Box<dyn MailStream>> {
        let stream = TcpStream::connect(address).await?;
        // IMAP is a conversation of short lines; waiting to batch them only
        // adds delay. Failing to set the option is not worth failing for.
        let _ = stream.set_nodelay(true);
        Ok(Box::new(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn the_system_network_resolves_and_connects_on_this_machine() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await.unwrap();
            peer.write_all(b"hello").await.unwrap();
        });

        let addresses = SystemNetwork
            .resolve(&Host::parse("localhost").unwrap(), port)
            .await
            .unwrap();
        assert!(!addresses.is_empty());
        assert!(addresses.iter().all(|address| address.port() == port));
        assert!(addresses.iter().all(|address| address.ip().is_loopback()));

        let mut stream = SystemNetwork
            .connect(SocketAddr::from(([127, 0, 0, 1], port)))
            .await
            .unwrap();
        let mut greeting = [0u8; 5];
        stream.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"hello");
    }

    #[tokio::test]
    async fn a_closed_port_is_reported_as_refused() {
        // Bind and drop, so the port is known to be closed.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let Err(error) = SystemNetwork.connect(SocketAddr::from(([127, 0, 0, 1], port))).await else {
            panic!("a closed port accepted a connection");
        };
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
    }
}
