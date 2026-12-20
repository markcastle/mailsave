//! A saved account together with what the app remembers about it.
//!
//! [`Account`] is what the person configured. [`AccountRecord`] adds what
//! the application database keeps alongside: when it was created and last
//! changed, and the outcome of the last connection test (AC-3), so the
//! account list can show "last tested 2 days ago: sign-in failed" without
//! connecting.

use std::fmt;

use super::Account;
use crate::clock::Timestamp;

/// The steps of a connection test, in the order they run (AC-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionPhase {
    /// Looking up the host name.
    Dns,
    /// Opening the network connection.
    Tcp,
    /// The TLS handshake and certificate check (or the STARTTLS upgrade).
    Tls,
    /// Reading the server's greeting.
    Greeting,
    /// Reading the server's capabilities.
    Capabilities,
    /// Signing in.
    Authentication,
    /// Listing folders.
    FolderListing,
}

impl ConnectionPhase {
    /// Every phase, in order.
    pub const ALL: [Self; 7] = [
        Self::Dns,
        Self::Tcp,
        Self::Tls,
        Self::Greeting,
        Self::Capabilities,
        Self::Authentication,
        Self::FolderListing,
    ];

    /// The stable identifier used in storage and reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Tcp => "tcp",
            Self::Tls => "tls",
            Self::Greeting => "greeting",
            Self::Capabilities => "capabilities",
            Self::Authentication => "authentication",
            Self::FolderListing => "folder_listing",
        }
    }

    /// Parses the identifier produced by [`ConnectionPhase::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| phase.as_str() == text)
    }
}

impl fmt::Display for ConnectionPhase {
    /// The phase as the person would call it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dns => "finding the server",
            Self::Tcp => "connecting",
            Self::Tls => "securing the connection",
            Self::Greeting => "reading the server's greeting",
            Self::Capabilities => "reading the server's capabilities",
            Self::Authentication => "signing in",
            Self::FolderListing => "listing folders",
        })
    }
}

/// How a connection test ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionTestOutcome {
    /// Every phase passed.
    Succeeded,
    /// The test stopped at this phase.
    Failed(ConnectionPhase),
}

/// The result of the last connection test, as remembered.
///
/// Only the phase is kept, not the server's words: a greeting or error text
/// from a server is untrusted input and has no place in the account list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionTestResult {
    /// When the test finished.
    pub tested_at: Timestamp,
    /// How it ended.
    pub outcome: ConnectionTestOutcome,
}

/// A saved account as the application database holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    /// The validated account.
    pub account: Account,
    /// When the account was first saved.
    pub created_at: Timestamp,
    /// When the account was last changed (not counting test results).
    pub updated_at: Timestamp,
    /// The last connection test, if one has run since the account's
    /// connection settings last changed.
    pub last_test: Option<ConnectionTestResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_round_trip_and_read_well() {
        for phase in ConnectionPhase::ALL {
            assert_eq!(ConnectionPhase::parse(phase.as_str()), Some(phase));
            assert!(!phase.to_string().is_empty());
        }
        assert_eq!(ConnectionPhase::parse("telnet"), None);
        assert_eq!(ConnectionPhase::Authentication.to_string(), "signing in");
    }
}
