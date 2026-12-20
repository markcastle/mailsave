//! What kind of failure this is, whether to try again, and how long to wait.
//!
//! A backup reads over a network that drops, from servers that stall and
//! throttle. Three small things live here, all pure so they can be tested
//! without a clock or a server:
//!
//! - [`FailureClass`] sorts every failure into the classes of specification
//!   RL-7. Only network and throttling failures are worth trying again by
//!   themselves; a wrong password or a changed certificate needs a person.
//! - [`RetryPolicy`] says how many times and how long to wait: up to three
//!   retries with exponential backoff and jitter (RL-6).
//! - [`Pace`] is the delay between commands. A throttling answer raises it
//!   instead of failing the message (IM-13, MS-6); steady success lowers it
//!   again.
//!
//! Waiting itself goes through [`TimeSource`], the engine's only view of
//! time passing, so tests replace it and never really sleep.

use std::future::Future;
use std::time::{Duration, Instant};

use crate::imap::ImapError;

/// The class of a failure (specification RL-7), plus `Storage` for failures
/// of the archive's own disk, which no server is to blame for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureClass {
    /// The server refused the sign-in, or no password is available.
    Auth,
    /// The server's certificate was not accepted or has changed.
    Certificate,
    /// The server only offers TLS versions or ciphers the account's
    /// security profile does not allow.
    TlsVersion,
    /// The mailbox or server is over a quota.
    Quota,
    /// The server refused access to a folder or message.
    Permission,
    /// The server answered with something that could not be used.
    Protocol,
    /// The server asked the client to slow down.
    Throttling,
    /// The connection could not be made, was lost, or went quiet.
    Network,
    /// The archive could not be written or read.
    Storage,
}

impl FailureClass {
    /// The stable identifier used in reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Certificate => "certificate",
            Self::TlsVersion => "tls_version",
            Self::Quota => "quota",
            Self::Permission => "permission",
            Self::Protocol => "protocol",
            Self::Throttling => "throttling",
            Self::Network => "network",
            Self::Storage => "storage",
        }
    }

    /// True for the failures that may pass by themselves: a lost connection
    /// and a request to slow down. Everything else is tried once.
    #[must_use]
    pub fn is_transient(self) -> bool {
        matches!(self, Self::Network | Self::Throttling)
    }
}

/// Words servers use when they want a client to slow down or come back
/// later. Matched without regard to case anywhere in the server's text.
const THROTTLING_WORDS: &[&str] = &[
    "[throttled]",
    "[unavailable]",
    "[inuse]",
    "[limit]",
    "throttl",
    "too many",
    "rate limit",
    "try again later",
    "temporarily unavailable",
    "backoff",
    "server busy",
];

const QUOTA_WORDS: &[&str] = &["[overquota]", "quota"];

const PERMISSION_WORDS: &[&str] = &["[noperm]", "permission denied", "not permitted", "access denied"];

fn mentions(text: &str, words: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    words.iter().any(|word| lower.contains(word))
}

/// Sorts a server's refusal text into a class.
#[must_use]
pub fn classify_server_text(text: &str) -> FailureClass {
    if mentions(text, THROTTLING_WORDS) {
        FailureClass::Throttling
    } else if mentions(text, QUOTA_WORDS) {
        FailureClass::Quota
    } else if mentions(text, PERMISSION_WORDS) {
        FailureClass::Permission
    } else {
        FailureClass::Protocol
    }
}

/// Sorts an IMAP failure into a class.
#[must_use]
pub fn classify_imap(error: &ImapError) -> FailureClass {
    match error {
        ImapError::Io { .. }
        | ImapError::ConnectionClosed { .. }
        | ImapError::Timeout { .. }
        | ImapError::SessionUnusable => FailureClass::Network,
        // A server that says goodbye mid-session is either shutting down or
        // shedding load. Both are worth another connection.
        ImapError::ServerBye { text, .. } => match classify_server_text(text) {
            FailureClass::Throttling => FailureClass::Throttling,
            _ => FailureClass::Network,
        },
        ImapError::LoginDisabled | ImapError::NoUsableMechanism { .. } | ImapError::AuthenticationFailed { .. } => {
            FailureClass::Auth
        }
        ImapError::CommandRefused { text, .. }
        | ImapError::FolderUnavailable { text, .. }
        | ImapError::MessageRefused { text, .. }
        | ImapError::ServerRefused { text } => classify_server_text(text),
        ImapError::GreetingUnreadable { .. }
        | ImapError::InvalidParameter { .. }
        | ImapError::NotAuthenticated
        | ImapError::NoFolderExamined
        | ImapError::ForbiddenOnSource { .. }
        | ImapError::ForbiddenOnDestination { .. }
        | ImapError::MessageUnavailable { .. }
        | ImapError::MessageTooLarge { .. }
        | ImapError::Protocol { .. } => FailureClass::Protocol,
    }
}

/// Sorts the stable code of a connection failure
/// ([`crate::connection::ConnectionCause::code`]) into a class.
#[must_use]
pub fn classify_connection_code(code: &str) -> FailureClass {
    match code {
        "host_not_found"
        | "no_address"
        | "lookup_timed_out"
        | "connection_refused"
        | "connect_timed_out"
        | "connect_failed"
        | "tls_network"
        | "tls_timed_out"
        | "connection_lost"
        | "server_timed_out"
        | "server_ended_session" => FailureClass::Network,
        "tls_version_too_old" | "tls_no_shared_cipher" | "tls_weak_key_exchange" | "tls_insecure_renegotiation" => {
            FailureClass::TlsVersion
        }
        "certificate_rejected" | "certificate_changed" | "certificate_key_mismatch" => FailureClass::Certificate,
        "authentication_failed"
        | "login_disabled"
        | "no_sign_in_method"
        | "secret_unavailable"
        | "microsoft_sign_in_not_available" => FailureClass::Auth,
        _ => FailureClass::Protocol,
    }
}

/// How often a failed read is tried again and how long to wait in between
/// (RL-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// How many times a read is tried again after its first failure
    /// (default 3).
    pub max_retries: u32,
    /// The wait before the first retry (default 1 s). Each further retry
    /// doubles it.
    pub base_delay: Duration,
    /// The longest wait (default 30 s).
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    /// The wait before retry number `retry` (1 is the first retry), or
    /// `None` when the retries are used up.
    ///
    /// The wait doubles each time up to [`RetryPolicy::max_delay`], and
    /// `jitter` (a number from 0 up to but not including 1) then picks a
    /// point between half of it and all of it, so that many clients that
    /// lost one server at the same moment do not all come back together.
    #[must_use]
    pub fn delay(&self, retry: u32, jitter: f64) -> Option<Duration> {
        if retry == 0 || retry > self.max_retries {
            return None;
        }
        let doubled = self
            .base_delay
            .saturating_mul(1u32.checked_shl(retry - 1).unwrap_or(u32::MAX));
        let capped = doubled.min(self.max_delay);
        let share = 0.5 + 0.5 * jitter.clamp(0.0, 1.0);
        Some(capped.mul_f64(share))
    }
}

/// The delay kept between two commands, raised when the server throttles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    delay: Duration,
    successes: u32,
}

impl Pace {
    /// The first delay after a throttling answer.
    pub const FIRST_DELAY: Duration = Duration::from_secs(1);
    /// The longest delay between two commands.
    pub const MAX_DELAY: Duration = Duration::from_secs(60);
    /// How many commands must succeed in a row before the delay is halved.
    pub const SUCCESSES_TO_SPEED_UP: u32 = 20;

    /// No delay: the pace of a server that has not complained.
    #[must_use]
    pub fn full_speed() -> Self {
        Self {
            delay: Duration::ZERO,
            successes: 0,
        }
    }

    /// The delay to keep before the next command.
    #[must_use]
    pub fn delay(&self) -> Duration {
        self.delay
    }

    /// The server asked for less: start at one second, then double, up to
    /// one minute.
    pub fn throttled(&mut self) {
        self.successes = 0;
        self.delay = if self.delay.is_zero() {
            Self::FIRST_DELAY
        } else {
            self.delay.saturating_mul(2).min(Self::MAX_DELAY)
        };
    }

    /// A command succeeded. After enough of them in a row the delay is
    /// halved, and dropped altogether once it is under a quarter second.
    pub fn succeeded(&mut self) {
        if self.delay.is_zero() {
            return;
        }
        self.successes += 1;
        if self.successes >= Self::SUCCESSES_TO_SPEED_UP {
            self.successes = 0;
            self.delay /= 2;
            if self.delay < Duration::from_millis(250) {
                self.delay = Duration::ZERO;
            }
        }
    }
}

/// Time as the backup engine sees it: how much has passed, a way to wait,
/// and a random number for jitter.
///
/// This is the injectable clock of RL-6. The real one is [`SystemTime`];
/// tests use one that returns from `sleep` at once and records the request.
pub trait TimeSource: Send {
    /// Time since this source was made. Never goes backwards.
    fn elapsed(&self) -> Duration;

    /// Waits for `duration`.
    fn sleep(&mut self, duration: Duration) -> impl Future<Output = ()> + Send;

    /// A number from 0 up to but not including 1, for retry jitter. It only
    /// has to spread retries out; it is not used for anything secret.
    fn jitter(&mut self) -> f64;
}

/// Real time: the machine's monotonic clock and Tokio's timer.
#[derive(Debug, Clone)]
pub struct SystemTime {
    started: Instant,
    state: u64,
}

impl SystemTime {
    /// A source that starts counting now.
    #[must_use]
    pub fn new() -> Self {
        // Seeded from the wall clock: two programs started at different
        // moments draw different jitter, which is all that is needed.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |since| since.as_nanos() as u64);
        Self {
            started: Instant::now(),
            state: nanos | 1,
        }
    }
}

impl Default for SystemTime {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeSource for SystemTime {
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    async fn sleep(&mut self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn jitter(&mut self) -> f64 {
        // xorshift64: small, fast and good enough to spread retries.
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        // The top 53 bits make a fraction in [0, 1).
        (self.state >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SourceUid;
    use crate::imap::{MessageProblem, TimeoutKind};

    #[test]
    fn only_network_and_throttling_failures_are_transient() {
        let all = [
            (FailureClass::Auth, "auth", false),
            (FailureClass::Certificate, "certificate", false),
            (FailureClass::TlsVersion, "tls_version", false),
            (FailureClass::Quota, "quota", false),
            (FailureClass::Permission, "permission", false),
            (FailureClass::Protocol, "protocol", false),
            (FailureClass::Throttling, "throttling", true),
            (FailureClass::Network, "network", true),
            (FailureClass::Storage, "storage", false),
        ];
        for (class, name, transient) in all {
            assert_eq!(class.as_str(), name);
            assert_eq!(class.is_transient(), transient, "{name}");
        }
    }

    #[test]
    fn server_text_is_sorted_by_what_it_says() {
        for text in [
            "[THROTTLED] slow down",
            "Request is throttled. Suggested Backoff Time: 1200 milliseconds",
            "Too many simultaneous connections",
            "[UNAVAILABLE] Temporary problem",
            "[INUSE] mailbox is locked",
            "please try again later",
        ] {
            assert_eq!(classify_server_text(text), FailureClass::Throttling, "{text}");
        }
        assert_eq!(classify_server_text("[OVERQUOTA] full"), FailureClass::Quota);
        assert_eq!(classify_server_text("[NOPERM] no"), FailureClass::Permission);
        assert_eq!(classify_server_text("Permission denied"), FailureClass::Permission);
        assert_eq!(classify_server_text("Unknown command"), FailureClass::Protocol);
    }

    #[test]
    fn imap_failures_are_sorted_into_classes() {
        let uid = SourceUid::new(1).unwrap();
        let network = [
            ImapError::Io {
                during: "FETCH",
                source: std::io::Error::other("reset"),
            },
            ImapError::ConnectionClosed { during: "FETCH" },
            ImapError::Timeout {
                during: "FETCH",
                seconds: 120,
                kind: TimeoutKind::Idle,
            },
            ImapError::SessionUnusable,
            ImapError::ServerBye {
                during: "FETCH",
                text: "shutting down".into(),
            },
        ];
        for error in network {
            assert_eq!(classify_imap(&error), FailureClass::Network, "{error}");
        }
        assert_eq!(
            classify_imap(&ImapError::ServerBye {
                during: "FETCH",
                text: "Too many connections".into()
            }),
            FailureClass::Throttling
        );
        for error in [
            ImapError::LoginDisabled,
            ImapError::NoUsableMechanism { offered: "X".into() },
            ImapError::AuthenticationFailed {
                mechanism: "LOGIN",
                response: "no".into(),
            },
        ] {
            assert_eq!(classify_imap(&error), FailureClass::Auth, "{error}");
        }
        assert_eq!(
            classify_imap(&ImapError::MessageRefused {
                uid,
                text: "[THROTTLED]".into()
            }),
            FailureClass::Throttling
        );
        assert_eq!(
            classify_imap(&ImapError::FolderUnavailable {
                folder: "x".into(),
                text: "[NOPERM] denied".into()
            }),
            FailureClass::Permission
        );
        assert_eq!(
            classify_imap(&ImapError::CommandRefused {
                verb: "FETCH",
                text: "[OVERQUOTA]".into()
            }),
            FailureClass::Quota
        );
        assert_eq!(
            classify_imap(&ImapError::ServerRefused { text: "busy".into() }),
            FailureClass::Protocol
        );
        for error in [
            ImapError::GreetingUnreadable { excerpt: "x".into() },
            ImapError::InvalidParameter {
                what: "name",
                reason: "bad",
            },
            ImapError::NotAuthenticated,
            ImapError::NoFolderExamined,
            ImapError::ForbiddenOnSource { verb: "STORE" },
            ImapError::MessageUnavailable {
                uid,
                problem: MessageProblem::BodyNil,
            },
            ImapError::MessageTooLarge { uid, limit_bytes: 1 },
            ImapError::Protocol {
                verb: "LIST",
                detail: "x".into(),
            },
        ] {
            assert_eq!(classify_imap(&error), FailureClass::Protocol, "{error}");
        }
    }

    #[test]
    fn connection_codes_are_sorted_into_classes() {
        assert_eq!(classify_connection_code("connection_refused"), FailureClass::Network);
        assert_eq!(classify_connection_code("server_timed_out"), FailureClass::Network);
        assert_eq!(
            classify_connection_code("tls_version_too_old"),
            FailureClass::TlsVersion
        );
        assert_eq!(
            classify_connection_code("certificate_changed"),
            FailureClass::Certificate
        );
        assert_eq!(classify_connection_code("authentication_failed"), FailureClass::Auth);
        assert_eq!(classify_connection_code("secret_unavailable"), FailureClass::Auth);
        assert_eq!(classify_connection_code("not_imap"), FailureClass::Protocol);
    }

    #[test]
    fn retries_double_up_to_a_cap_and_stop_after_three() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.delay(0, 0.0), None);
        // No jitter gives half the nominal wait, full jitter all of it.
        assert_eq!(policy.delay(1, 0.0), Some(Duration::from_millis(500)));
        assert_eq!(policy.delay(1, 1.0), Some(Duration::from_secs(1)));
        assert_eq!(policy.delay(2, 1.0), Some(Duration::from_secs(2)));
        assert_eq!(policy.delay(3, 1.0), Some(Duration::from_secs(4)));
        assert_eq!(policy.delay(4, 1.0), None);
        let patient = RetryPolicy {
            max_retries: 40,
            ..RetryPolicy::default()
        };
        assert_eq!(patient.delay(10, 1.0), Some(Duration::from_secs(30)));
        assert_eq!(patient.delay(40, 1.0), Some(Duration::from_secs(30)));
        // Jitter outside its range is clamped, never amplified.
        assert_eq!(policy.delay(1, 7.0), Some(Duration::from_secs(1)));
        assert_eq!(policy.delay(1, -3.0), Some(Duration::from_millis(500)));
    }

    #[test]
    fn the_pace_slows_on_throttling_and_recovers_on_success() {
        let mut pace = Pace::full_speed();
        assert_eq!(pace.delay(), Duration::ZERO);
        pace.succeeded();
        assert_eq!(pace.delay(), Duration::ZERO);
        pace.throttled();
        assert_eq!(pace.delay(), Duration::from_secs(1));
        pace.throttled();
        assert_eq!(pace.delay(), Duration::from_secs(2));
        for _ in 0..10 {
            pace.throttled();
        }
        assert_eq!(pace.delay(), Pace::MAX_DELAY);
        // 60 s halves to 30, 15, 7.5 ... and is dropped under 250 ms.
        let mut halvings = 0;
        while !pace.delay().is_zero() {
            for _ in 0..Pace::SUCCESSES_TO_SPEED_UP {
                pace.succeeded();
            }
            halvings += 1;
            assert!(halvings < 20);
        }
        assert_eq!(halvings, 8);
    }

    #[tokio::test(start_paused = true)]
    async fn the_real_time_source_waits_counts_and_draws_jitter_in_range() {
        let mut time = SystemTime::default();
        let before = tokio::time::Instant::now();
        time.sleep(Duration::from_secs(5)).await;
        assert_eq!(before.elapsed(), Duration::from_secs(5));
        let draws: Vec<f64> = (0..100).map(|_| time.jitter()).collect();
        assert!(draws.iter().all(|draw| (0.0..1.0).contains(draw)));
        assert!(draws.windows(2).any(|pair| pair[0] != pair[1]));
        let _ = time.elapsed();
    }
}
