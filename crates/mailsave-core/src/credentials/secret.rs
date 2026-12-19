//! The [`Secret`] type: a password or token that cannot leak by accident.
//!
//! A secret passes through very little code: the window or prompt that
//! collects it, the credential store that keeps it, and the IMAP login that
//! sends it. Everywhere else it must be invisible. The type makes the usual
//! ways of leaking impossible rather than merely discouraged:
//!
//! - `Debug` and `Display` print `[redacted]`, so a secret inside an error,
//!   a log line or a `{:?}` of a larger struct shows nothing (A17).
//! - It does not implement `Serialize`, so it cannot end up in a JSON
//!   response, a report or the database by way of `serde`.
//! - Its memory is overwritten with zeros when it is dropped (`zeroize`), so
//!   it does not linger in freed memory for longer than it is needed.
//!
//! The only way to read it is [`Secret::expose`], whose name makes every use
//! easy to find in review.

use std::fmt;

use zeroize::Zeroizing;

/// The text shown wherever a secret would otherwise be printed.
const REDACTED: &str = "[redacted]";

/// A password, app password or OAuth refresh token.
///
/// Invariant: the value is never printed, serialised or left in memory after
/// drop. Cloning is allowed because the session-only store hands out copies;
/// each copy is wiped on drop in the same way.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wraps a secret the person has just typed or a store has returned.
    ///
    /// The `String` is moved, not copied, so no second unwiped copy is made.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// The secret itself, for the one place that must send it (the login).
    ///
    /// Do not format, log or store the returned text.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({REDACTED})")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_prints_its_value() {
        let secret = Secret::new("canary-0d1f2e".to_owned());
        assert_eq!(secret.expose(), "canary-0d1f2e");
        assert_eq!(format!("{secret}"), "[redacted]");
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
        assert_eq!(format!("{secret:#?}"), "Secret([redacted])");
        // Inside a larger value, the usual way secrets leak into logs.
        let wrapped = Some(vec![secret.clone()]);
        assert!(!format!("{wrapped:?}").contains("canary"));
        assert_eq!(secret.clone(), secret);
    }
}
