//! Mail server host names: validation, one normal form, and comparison.
//!
//! A host is typed in by a person and later used to open a connection and to
//! decide whether two accounts point at the same server (AC-7). Both need one
//! canonical spelling, so [`Host::parse`] lowercases, trims, strips a trailing
//! dot and removes the brackets of an IPv6 literal.
//!
//! Comparison here is by name only and never touches the network. Two
//! different names can still be the same server (an alias). Finding that out
//! needs DNS, which belongs to the connection layer; it reports what it found
//! through the `shares_address` argument of [`crate::accounts::same_mailbox`].

use std::fmt;
use std::net::IpAddr;

use super::AccountError;

/// Longest DNS name allowed, in characters.
const MAX_HOST_LENGTH: usize = 253;
/// Longest single DNS label allowed.
const MAX_LABEL_LENGTH: usize = 63;

/// A validated, normalised server host: a DNS name or an IP address.
///
/// Invariant: the text is lowercase ASCII, has no whitespace, no trailing dot
/// and no brackets, and is either a syntactically valid DNS name or the
/// standard text form of an IP address.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Host {
    normalized: String,
    address: Option<IpAddr>,
}

impl Host {
    /// Validates and normalises what the user typed.
    ///
    /// Accepts DNS names (`Mail.Example.com.`), IPv4 addresses and IPv6
    /// addresses with or without brackets. Surrounding whitespace is ignored.
    ///
    /// # Errors
    ///
    /// [`AccountError::InvalidHost`] with a reason the user can act on. Names
    /// with non-ASCII letters are rejected with a hint to use the `xn--`
    /// form, because converting them needs an IDNA table this crate does not
    /// carry.
    pub fn parse(text: &str) -> Result<Self, AccountError> {
        let invalid = |reason: &'static str| AccountError::InvalidHost { reason };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(invalid("enter the server's host name, for example imap.example.com"));
        }
        let unbracketed = trimmed.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'));
        if let Ok(address) = unbracketed.unwrap_or(trimmed).parse::<IpAddr>() {
            return Ok(Self {
                normalized: address.to_string(),
                address: Some(address),
            });
        }
        if unbracketed.is_some() {
            return Err(invalid(
                "square brackets are only for IPv6 addresses such as [2001:db8::1]",
            ));
        }
        if !trimmed.is_ascii() {
            return Err(invalid(
                "host names with non-English letters must be entered in their xn-- form (ask your provider for it)",
            ));
        }
        let name = trimmed.strip_suffix('.').unwrap_or(trimmed).to_ascii_lowercase();
        if name.len() > MAX_HOST_LENGTH {
            return Err(invalid("the host name is too long (253 characters is the limit)"));
        }
        if !name.split('.').all(is_valid_label) {
            return Err(invalid(
                "a host name may contain only letters, digits, hyphens and dots, for example imap.example.com \
                 (leave out imap:// and any port or path)",
            ));
        }
        // "999.1.2.3" or "1.2.3" did not parse as an address, and no real
        // domain ends in a number, so this is a mistyped IP address.
        if name
            .rsplit('.')
            .next()
            .is_some_and(|last| last.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(invalid("this looks like an IP address but is not a valid one"));
        }
        Ok(Self {
            normalized: name,
            address: None,
        })
    }

    /// The normalised text: what to store, show and connect to.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    /// The address, when the host was given as an IP address literal.
    #[must_use]
    pub fn ip_address(&self) -> Option<IpAddr> {
        self.address
    }

    /// True for `localhost`, names under `.localhost`, and loopback addresses.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        match self.address {
            Some(address) => address.is_loopback(),
            None => self.normalized == "localhost" || self.normalized.ends_with(".localhost"),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.normalized)
    }
}

fn is_valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    // Underscores are not legal in host names but exist in real DNS records
    // for old mail servers, so they are let through.
    !bytes.is_empty()
        && bytes.len() <= MAX_LABEL_LENGTH
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
}

/// The result of comparing two hosts by name alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMatch {
    /// The same name or address, or both refer to this machine.
    Same,
    /// Different names or addresses. They may still be aliases of one server;
    /// only a DNS lookup can say more.
    DifferentNames,
}

/// Compares two hosts without using the network.
///
/// Because [`Host`] is already normalised, `Mail.Example.COM.` and
/// `mail.example.com` compare as the same. All loopback spellings
/// (`localhost`, `127.0.0.1`, `::1`) are treated as one host.
#[must_use]
pub fn compare_hosts(a: &Host, b: &Host) -> HostMatch {
    if a.normalized == b.normalized || (a.is_loopback() && b.is_loopback()) {
        HostMatch::Same
    } else {
        HostMatch::DifferentNames
    }
}

/// True when two sets of resolved addresses have an address in common.
///
/// The connection layer resolves both hosts and passes the answers here; the
/// result feeds the `shares_address` argument of
/// [`crate::accounts::same_mailbox`]. A shared address means the names are
/// probably aliases, which is a reason to ask the user, not proof.
#[must_use]
pub fn addresses_overlap(a: &[IpAddr], b: &[IpAddr]) -> bool {
    a.iter().any(|address| b.contains(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(text: &str) -> Host {
        Host::parse(text).unwrap()
    }

    #[test]
    fn normalises_names() {
        assert_eq!(host("  Mail.Example.COM. ").as_str(), "mail.example.com");
        assert_eq!(host("imap_old.example.org").to_string(), "imap_old.example.org");
        assert_eq!(host("xn--mnchen-3ya.de").as_str(), "xn--mnchen-3ya.de");
        assert_eq!(host("server").ip_address(), None);
    }

    #[test]
    fn accepts_ip_literals() {
        assert_eq!(host("192.0.2.10").as_str(), "192.0.2.10");
        assert_eq!(host("[2001:DB8::1]").as_str(), "2001:db8::1");
        assert_eq!(host("2001:db8::1").ip_address(), Some("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn rejects_bad_hosts_with_a_reason() {
        let long_label = format!("{}.example.com", "a".repeat(64));
        let long_name = format!("{}.com", "a.".repeat(130));
        for bad in [
            "",
            "   ",
            "imap://mail.example.com",
            "mail.example.com:993",
            "mail.example.com/inbox",
            "user@mail.example.com",
            "mail..example.com",
            "-mail.example.com",
            "mail-.example.com",
            "mail example.com",
            "münchen.de",
            "[mail.example.com]",
            "999.1.2.3",
            "1.2.3",
            "mail\r\n.example.com",
            long_label.as_str(),
            long_name.as_str(),
        ] {
            let error = Host::parse(bad).unwrap_err();
            assert!(matches!(error, AccountError::InvalidHost { .. }), "{bad:?}");
            assert!(error.to_string().len() > 20);
        }
    }

    #[test]
    fn loopback_spellings_are_one_host() {
        assert!(host("localhost").is_loopback());
        assert!(host("mail.localhost").is_loopback());
        assert!(host("127.0.0.1").is_loopback());
        assert!(host("::1").is_loopback());
        assert!(!host("192.0.2.1").is_loopback());
        assert!(!host("localhost.example.com").is_loopback());
        assert_eq!(compare_hosts(&host("localhost"), &host("[::1]")), HostMatch::Same);
    }

    #[test]
    fn compares_by_normalised_name() {
        assert_eq!(
            compare_hosts(&host("MAIL.example.com."), &host("mail.example.com")),
            HostMatch::Same
        );
        assert_eq!(
            compare_hosts(&host("mail.example.com"), &host("imap.example.com")),
            HostMatch::DifferentNames
        );
        assert_eq!(
            compare_hosts(&host("192.0.2.1"), &host("192.0.2.2")),
            HostMatch::DifferentNames
        );
    }

    #[test]
    fn address_overlap_needs_a_common_address() {
        let a: Vec<IpAddr> = vec!["192.0.2.1".parse().unwrap(), "2001:db8::1".parse().unwrap()];
        let b: Vec<IpAddr> = vec!["2001:db8::1".parse().unwrap()];
        let c: Vec<IpAddr> = vec!["192.0.2.9".parse().unwrap()];
        assert!(addresses_overlap(&a, &b));
        assert!(!addresses_overlap(&a, &c));
        assert!(!addresses_overlap(&a, &[]));
    }
}
