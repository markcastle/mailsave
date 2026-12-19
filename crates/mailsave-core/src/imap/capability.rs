//! What the server says it can do.
//!
//! An IMAP server advertises capabilities such as `UIDPLUS` or `AUTH=PLAIN`,
//! once before sign-in and again after it, when the list is usually longer.
//! The specification (IM-1) requires both readings and forbids using an
//! extension the server did not advertise. [`Capabilities`] is the set as
//! last read; the session replaces it whenever the server sends a new one.
//!
//! Names are compared without regard to case and stored in upper case, which
//! is how RFC 3501 treats them.

use std::collections::BTreeSet;
use std::fmt;

/// The capabilities a server advertised, as last read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    names: BTreeSet<String>,
}

impl Capabilities {
    /// Builds the set from capability names. Case is ignored and duplicates
    /// collapse.
    pub fn from_names<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            names: names
                .into_iter()
                .map(|name| name.as_ref().to_ascii_uppercase())
                .collect(),
        }
    }

    /// True if the server advertised `name` (case-insensitive), for example
    /// `has("UIDPLUS")` or `has("AUTH=PLAIN")`.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.names.contains(&name.to_ascii_uppercase())
    }

    /// True if the server offers the SASL mechanism `mechanism`, that is, it
    /// advertised `AUTH=<mechanism>`.
    #[must_use]
    pub fn has_auth(&self, mechanism: &str) -> bool {
        self.has(&format!("AUTH={mechanism}"))
    }

    /// True if the server forbids the `LOGIN` command on this connection
    /// (`LOGINDISABLED`, RFC 3501 section 6.2.3). Typical before `STARTTLS`
    /// on a plaintext port. Reported to the user as such (SEC-8).
    #[must_use]
    pub fn login_disabled(&self) -> bool {
        self.has("LOGINDISABLED")
    }

    /// The SASL mechanisms the server offers, in upper case, sorted.
    #[must_use]
    pub fn auth_mechanisms(&self) -> Vec<&str> {
        self.names
            .iter()
            .filter_map(|name| name.strip_prefix("AUTH="))
            .collect()
    }

    /// Every advertised name, in upper case, sorted.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    /// True if nothing has been advertised (or read) yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

impl fmt::Display for Capabilities {
    /// The names separated by single spaces, as in a `CAPABILITY` response.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for name in &self.names {
            if !first {
                f.write_str(" ")?;
            }
            f.write_str(name)?;
            first = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_case_insensitive_and_deduplicated() {
        let caps = Capabilities::from_names(["IMAP4rev1", "uidplus", "UIDPLUS", "AUTH=PLAIN", "auth=cram-md5"]);
        assert!(caps.has("imap4REV1"));
        assert!(caps.has("UIDPLUS"));
        assert!(!caps.has("NAMESPACE"));
        assert!(caps.has_auth("plain"));
        assert!(caps.has_auth("CRAM-MD5"));
        assert!(!caps.has_auth("XOAUTH2"));
        assert_eq!(caps.auth_mechanisms(), ["CRAM-MD5", "PLAIN"]);
        assert_eq!(caps.iter().count(), 4);
        assert_eq!(caps.to_string(), "AUTH=CRAM-MD5 AUTH=PLAIN IMAP4REV1 UIDPLUS");
        assert!(!caps.is_empty());
        assert!(!caps.login_disabled());
    }

    #[test]
    fn logindisabled_is_reported() {
        let caps = Capabilities::from_names(["IMAP4rev1", "STARTTLS", "LOGINDISABLED"]);
        assert!(caps.login_disabled());
        assert!(caps.auth_mechanisms().is_empty());
        assert!(Capabilities::default().is_empty());
        assert_eq!(Capabilities::default().to_string(), "");
    }
}
