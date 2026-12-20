//! What can go wrong while talking to a mail server.
//!
//! One enum, [`ImapError`], covers the whole adapter. Two things matter to
//! the code that receives one:
//!
//! - **How much is lost.** [`ImapError::scope`] says whether the failure
//!   concerns one message, one folder or the whole session. The transfer
//!   engine uses it to keep going with the rest of a job when a single
//!   message or folder is bad (specification LG-2).
//! - **What to tell the person.** Every message says what happened and, where
//!   there is something they can do, what that is.
//!
//! No variant ever holds a password, a token or message content. Text that
//! came from the server is cut to a bounded length and stripped of control
//! characters by `server_text` before it is stored.

use std::fmt;

use crate::ids::SourceUid;

/// The longest piece of server-supplied text kept in an error or a quirk.
pub(crate) const MAX_SERVER_TEXT: usize = 300;

/// The step name carried by errors that happen while the adapter waits for
/// the server's greeting. See [`ImapError::is_greeting_failure`].
pub(crate) const GREETING_STEP: &str = "the greeting";

/// How much of the work a failure affects (specification LG-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureScope {
    /// One message could not be read. The session is still usable and the
    /// rest of the folder can be processed.
    Message,
    /// One folder could not be opened or listed. The session is still usable
    /// and other folders can be processed.
    Folder,
    /// The caller asked for something that cannot be sent (a bad parameter,
    /// or an operation in the wrong state). Nothing was sent; the session is
    /// still usable.
    Request,
    /// The connection or the sign-in failed. This session cannot be used any
    /// more; a new one may work.
    Session,
}

/// Why a single message could not be fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageProblem {
    /// The server answered the fetch without any data for this UID. The
    /// message was probably removed by another client in the meantime.
    NotReturned,
    /// The server said the message body is `NIL`: it knows the message but
    /// cannot read it.
    BodyNil,
    /// The server's answer for this message could not be understood, even by
    /// the tolerant parser.
    Unreadable,
}

impl fmt::Display for MessageProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotReturned => "the server returned nothing for it (it may have been deleted meanwhile)",
            Self::BodyNil => "the server reported that it cannot read the message (BODY[] NIL)",
            Self::Unreadable => "the server's answer could not be understood",
        })
    }
}

/// Whether a timeout counted the whole command or only the silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeoutKind {
    /// The command as a whole took longer than allowed.
    Total,
    /// The server sent nothing at all for longer than allowed.
    Idle,
}

/// Any failure of the IMAP adapter.
#[derive(Debug, thiserror::Error)]
pub enum ImapError {
    /// Reading from or writing to the connection failed.
    #[error("The connection to the mail server failed during {during}: {source}. Check the network and try again.")]
    Io {
        /// The command that was running, by name.
        during: &'static str,
        /// The operating system's error.
        #[source]
        source: std::io::Error,
    },
    /// The server closed the connection without saying why.
    #[error(
        "The mail server closed the connection during {during}. Try again; if it keeps happening the server may be limiting connections."
    )]
    ConnectionClosed {
        /// The command that was running, by name.
        during: &'static str,
    },
    /// The server announced that it is closing the connection (`BYE`).
    #[error("The mail server ended the session during {during}: {text}")]
    ServerBye {
        /// The command that was running, by name.
        during: &'static str,
        /// What the server said, shortened.
        text: String,
    },
    /// The server did not answer in time (specification RL-5).
    #[error(
        "The mail server did not answer {during} within {seconds} seconds. It may be overloaded or unreachable; try again."
    )]
    Timeout {
        /// The command that was running, by name.
        during: &'static str,
        /// The limit that was exceeded.
        seconds: u64,
        /// Whether the limit was on the whole command or on silence.
        kind: TimeoutKind,
    },
    /// An earlier failure left the connection in an unknown state, so nothing
    /// more is sent on it.
    #[error("This connection can no longer be used because an earlier command failed. Connect again.")]
    SessionUnusable,
    /// The first line the server sent was not an IMAP greeting.
    #[error(
        "The server did not greet like an IMAP server. Check the host, port and security setting. It sent: {excerpt}"
    )]
    GreetingUnreadable {
        /// The start of what the server sent, with literals removed.
        excerpt: String,
    },
    /// The server greeted with `BYE`: it refuses this connection.
    #[error("The mail server refused the connection: {text}")]
    ServerRefused {
        /// What the server said, shortened.
        text: String,
    },
    /// The server forbids password sign-in on this connection
    /// (`LOGINDISABLED`) and offers no other mechanism this app supports.
    #[error(
        "The mail server does not allow password sign-in on this connection (LOGINDISABLED). Use an encrypted connection (TLS or STARTTLS) for this account."
    )]
    LoginDisabled,
    /// None of the sign-in mechanisms the server offers can be used with the
    /// credentials supplied.
    #[error("The mail server offers no sign-in method this app can use for this account. It offers: {offered}")]
    NoUsableMechanism {
        /// The mechanisms the server advertised.
        offered: String,
    },
    /// The server rejected the credentials.
    #[error(
        "The mail server rejected the sign-in ({mechanism}): {response}. Check the user name and password, or whether the account needs an app password."
    )]
    AuthenticationFailed {
        /// The mechanism that was tried.
        mechanism: &'static str,
        /// What the server said, shortened. Never the credentials.
        response: String,
    },
    /// A value that would be sent to the server contains a byte that is not
    /// allowed there (specification IM-5), or is otherwise unusable.
    #[error("The {what} cannot be sent to a mail server: {reason}.")]
    InvalidParameter {
        /// Which value, in plain words.
        what: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The operation needs a signed-in session.
    #[error("The session is not signed in yet.")]
    NotAuthenticated,
    /// The operation needs an opened folder and none is open.
    #[error("No folder is open on this session. Open one with EXAMINE first.")]
    NoFolderExamined,
    /// A command that could change the mailbox was about to be sent on a
    /// session that is read-only by rule (specification IM-11). It was not
    /// sent.
    #[error("{verb} is not allowed on a source mailbox and was not sent.")]
    ForbiddenOnSource {
        /// The command name.
        verb: &'static str,
    },
    /// A command that could delete or change mail that is already there
    /// was about to be sent on a destination session (specification
    /// IM-11). It was not sent.
    #[error("{verb} is not allowed on a destination mailbox and was not sent.")]
    ForbiddenOnDestination {
        /// The command name.
        verb: &'static str,
    },
    /// The server answered a command with `NO` or `BAD`.
    #[error("The mail server refused {verb}: {text}")]
    CommandRefused {
        /// The command name.
        verb: &'static str,
        /// What the server said, shortened.
        text: String,
    },
    /// The server would not open or describe a folder.
    #[error("The folder \"{folder}\" could not be opened: {text}")]
    FolderUnavailable {
        /// The folder's display name.
        folder: String,
        /// What the server said, shortened.
        text: String,
    },
    /// One message could not be fetched.
    #[error("Message UID {uid} could not be fetched: {problem}.")]
    MessageUnavailable {
        /// The message's UID in the open folder.
        uid: SourceUid,
        /// What went wrong.
        problem: MessageProblem,
    },
    /// The server answered the fetch of one message with `NO` or `BAD`.
    #[error("The mail server refused to send message UID {uid}: {text}")]
    MessageRefused {
        /// The message's UID in the open folder.
        uid: SourceUid,
        /// What the server said, shortened.
        text: String,
    },
    /// One message is larger than the configured ceiling (specification RL-4).
    #[error(
        "Message UID {uid} is larger than the limit of {limit_bytes} bytes and was not fetched. Raise the per-message limit to include it."
    )]
    MessageTooLarge {
        /// The message's UID in the open folder.
        uid: SourceUid,
        /// The ceiling that was exceeded.
        limit_bytes: u64,
    },
    /// The server's answer to a command was unusable as a whole.
    #[error("The mail server's answer to {verb} could not be used: {detail}")]
    Protocol {
        /// The command name.
        verb: &'static str,
        /// What was wrong, in plain words.
        detail: String,
    },
}

impl ImapError {
    /// How much of the work this failure affects.
    ///
    /// The transfer engine continues with the next message after a
    /// [`FailureScope::Message`] failure and with the next folder after a
    /// [`FailureScope::Folder`] one. After [`FailureScope::Session`] the
    /// connection must be replaced.
    #[must_use]
    pub fn scope(&self) -> FailureScope {
        match self {
            Self::MessageUnavailable { .. } | Self::MessageRefused { .. } | Self::MessageTooLarge { .. } => {
                FailureScope::Message
            }
            Self::FolderUnavailable { .. } | Self::CommandRefused { .. } | Self::Protocol { .. } => {
                FailureScope::Folder
            }
            Self::InvalidParameter { .. }
            | Self::NotAuthenticated
            | Self::NoFolderExamined
            | Self::ForbiddenOnSource { .. }
            | Self::ForbiddenOnDestination { .. } => FailureScope::Request,
            Self::Io { .. }
            | Self::ConnectionClosed { .. }
            | Self::ServerBye { .. }
            | Self::Timeout { .. }
            | Self::SessionUnusable
            | Self::GreetingUnreadable { .. }
            | Self::ServerRefused { .. }
            | Self::LoginDisabled
            | Self::NoUsableMechanism { .. }
            | Self::AuthenticationFailed { .. } => FailureScope::Session,
        }
    }
}

impl ImapError {
    /// True if the failure happened before or while the server's greeting
    /// was read, as opposed to during a command.
    ///
    /// [`ImapConnection::open`](crate::imap::ImapConnection::open) reads the
    /// greeting and then the capabilities; the connection test uses this to
    /// say which of the two steps failed (specification AC-3).
    #[must_use]
    pub fn is_greeting_failure(&self) -> bool {
        match self {
            Self::GreetingUnreadable { .. } | Self::ServerRefused { .. } => true,
            Self::Io { during, .. }
            | Self::ConnectionClosed { during }
            | Self::ServerBye { during, .. }
            | Self::Timeout { during, .. } => *during == GREETING_STEP,
            _ => false,
        }
    }
}

/// Makes text that came from a server safe to keep and show.
///
/// The result has at most [`MAX_SERVER_TEXT`] characters, and control
/// characters are replaced by spaces, so it cannot break a log line or a
/// report. Longer text ends in an ellipsis.
pub(crate) fn server_text(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(MAX_SERVER_TEXT)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().count() > MAX_SERVER_TEXT {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: u32) -> SourceUid {
        SourceUid::new(n).unwrap()
    }

    #[test]
    fn greeting_failures_are_told_apart_from_command_failures() {
        assert!(ImapError::GreetingUnreadable { excerpt: "x".into() }.is_greeting_failure());
        assert!(ImapError::ServerRefused { text: "x".into() }.is_greeting_failure());
        assert!(ImapError::ConnectionClosed { during: GREETING_STEP }.is_greeting_failure());
        assert!(
            ImapError::Timeout {
                during: GREETING_STEP,
                seconds: 30,
                kind: TimeoutKind::Total
            }
            .is_greeting_failure()
        );
        assert!(!ImapError::ConnectionClosed { during: "CAPABILITY" }.is_greeting_failure());
        assert!(!ImapError::LoginDisabled.is_greeting_failure());
    }

    #[test]
    fn scope_separates_message_folder_request_and_session_failures() {
        let message = ImapError::MessageUnavailable {
            uid: uid(7),
            problem: MessageProblem::BodyNil,
        };
        assert_eq!(message.scope(), FailureScope::Message);
        let large = ImapError::MessageTooLarge {
            uid: uid(7),
            limit_bytes: 10,
        };
        assert_eq!(large.scope(), FailureScope::Message);
        let refused = ImapError::MessageRefused {
            uid: uid(7),
            text: "corrupt".into(),
        };
        assert_eq!(refused.scope(), FailureScope::Message);
        let folder = ImapError::FolderUnavailable {
            folder: "Sent".into(),
            text: "no".into(),
        };
        assert_eq!(folder.scope(), FailureScope::Folder);
        assert_eq!(
            ImapError::CommandRefused {
                verb: "LIST",
                text: "no".into()
            }
            .scope(),
            FailureScope::Folder
        );
        assert_eq!(
            ImapError::Protocol {
                verb: "LIST",
                detail: "x".into()
            }
            .scope(),
            FailureScope::Folder
        );
        assert_eq!(ImapError::NoFolderExamined.scope(), FailureScope::Request);
        assert_eq!(ImapError::NotAuthenticated.scope(), FailureScope::Request);
        assert_eq!(
            ImapError::ForbiddenOnSource { verb: "STORE" }.scope(),
            FailureScope::Request
        );
        let invalid = ImapError::InvalidParameter {
            what: "folder name",
            reason: "it contains a line break",
        };
        assert_eq!(invalid.scope(), FailureScope::Request);
        for session in [
            ImapError::SessionUnusable,
            ImapError::LoginDisabled,
            ImapError::ConnectionClosed { during: "NOOP" },
            ImapError::ServerBye {
                during: "NOOP",
                text: "bye".into(),
            },
            ImapError::Timeout {
                during: "NOOP",
                seconds: 30,
                kind: TimeoutKind::Total,
            },
            ImapError::GreetingUnreadable {
                excerpt: "220 smtp".into(),
            },
            ImapError::ServerRefused { text: "busy".into() },
            ImapError::NoUsableMechanism {
                offered: "GSSAPI".into(),
            },
            ImapError::AuthenticationFailed {
                mechanism: "LOGIN",
                response: "no".into(),
            },
            ImapError::Io {
                during: "NOOP",
                source: std::io::Error::other("reset"),
            },
        ] {
            assert_eq!(session.scope(), FailureScope::Session, "{session}");
        }
    }

    #[test]
    fn messages_say_what_happened_and_name_the_uid() {
        let text = ImapError::MessageUnavailable {
            uid: uid(42),
            problem: MessageProblem::NotReturned,
        }
        .to_string();
        assert!(text.contains("UID 42"), "{text}");
        assert!(text.contains("deleted meanwhile"), "{text}");
        assert!(
            MessageProblem::Unreadable
                .to_string()
                .contains("could not be understood")
        );
        assert!(MessageProblem::BodyNil.to_string().contains("NIL"));
        let large = ImapError::MessageTooLarge {
            uid: uid(3),
            limit_bytes: 1024,
        }
        .to_string();
        assert!(large.contains("1024"), "{large}");
    }

    #[test]
    fn server_text_is_bounded_and_has_no_control_characters() {
        assert_eq!(server_text("fine"), "fine");
        assert_eq!(server_text("a\r\nb\u{7}c"), "a  b c");
        let long = "x".repeat(MAX_SERVER_TEXT + 50);
        let cut = server_text(&long);
        assert_eq!(cut.chars().count(), MAX_SERVER_TEXT + 1);
        assert!(cut.ends_with('…'));
    }
}
