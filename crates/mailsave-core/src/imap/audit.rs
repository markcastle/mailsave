//! A record of every command a session sent, by name only.
//!
//! MailSave promises never to change a source mailbox (specification IM-11).
//! The audit is how that promise is checked rather than assumed: the driver
//! adds an entry for each command at the moment it is handed to the wire,
//! taking the name from the command itself, not from what the caller says it
//! is doing. Tests, and acceptance test A22, then assert that a source
//! session sent nothing outside [`SOURCE_SAFE_VERBS`].
//!
//! Entries hold the command name and whether it was the `UID` form. They
//! never hold arguments, so no user name, password, folder name or message
//! content can reach the audit.

/// The commands a source session may send.
///
/// This is an allow-list, so a command added to the adapter later is
/// forbidden on a source until someone decides otherwise. Everything here
/// only reads: `EXAMINE` opens a folder read-only, `FETCH` is only ever sent
/// with `BODY.PEEK[]`, and none of the others touch mailbox state.
///
/// Not on the list, and therefore refused on a source: `SELECT`, `STORE`,
/// `EXPUNGE`, `CLOSE`, `DELETE`, `MOVE`, `COPY`, `APPEND`, `CREATE`,
/// `RENAME` and every other command.
pub const SOURCE_SAFE_VERBS: &[&str] = &[
    "CAPABILITY",
    "NOOP",
    "LOGOUT",
    "LOGIN",
    "AUTHENTICATE",
    "NAMESPACE",
    "LIST",
    "XLIST",
    "EXAMINE",
    "STATUS",
    "FETCH",
];

/// True if a source session may send this command (see
/// [`SOURCE_SAFE_VERBS`]). The comparison ignores ASCII case.
#[must_use]
pub fn is_source_safe(verb: &str) -> bool {
    SOURCE_SAFE_VERBS.iter().any(|safe| safe.eq_ignore_ascii_case(verb))
}

/// The two commands a destination session may send on top of the reading
/// ones: `CREATE` makes a folder that is missing, `APPEND` adds a message.
///
/// Both only ever add. Still not on any list, and therefore refused on a
/// destination too: `SELECT`, `STORE`, `EXPUNGE`, `CLOSE`, `DELETE`,
/// `RENAME`, `MOVE`, `COPY` (specification IM-11: no delete or expunge at
/// a destination, ever, and no change to a message that is already there).
/// A destination folder is opened with `EXAMINE` like a source folder,
/// because checking what is there needs no write access.
pub const DESTINATION_WRITE_VERBS: &[&str] = &["CREATE", "APPEND"];

/// True if a destination session may send this command: a reading command
/// or one of [`DESTINATION_WRITE_VERBS`]. The comparison ignores ASCII
/// case.
#[must_use]
pub fn is_destination_safe(verb: &str) -> bool {
    is_source_safe(verb)
        || DESTINATION_WRITE_VERBS
            .iter()
            .any(|safe| safe.eq_ignore_ascii_case(verb))
}

/// The two commands flag sync needs at a destination (specification
/// 9.6): `SELECT` opens a folder for writing and `STORE` changes flags.
///
/// They are kept off [`DESTINATION_WRITE_VERBS`] on purpose. A restore
/// that was not asked to sync flags must not send them, and
/// [`CommandAudit::destination_violations`] reports them if it does.
/// Only a run that was asked to sync flags takes these two out of that
/// list before it judges its own record. The driver also
/// refuses every `STORE` that is not a `UID STORE` adding or removing
/// flags, and any that names `\Deleted`, so even a flag sync cannot mark
/// a message for deletion or replace its flags wholesale (FS-3).
pub const DESTINATION_FLAG_VERBS: &[&str] = &["SELECT", "STORE"];

/// True for the commands of [`DESTINATION_FLAG_VERBS`]. The comparison
/// ignores ASCII case.
#[must_use]
pub fn is_flag_sync_verb(verb: &str) -> bool {
    DESTINATION_FLAG_VERBS
        .iter()
        .any(|safe| safe.eq_ignore_ascii_case(verb))
}

/// One command that was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuditEntry {
    verb: &'static str,
    uid: bool,
}

impl AuditEntry {
    pub(crate) fn new(verb: &'static str, uid: bool) -> Self {
        Self { verb, uid }
    }

    /// The command name in upper case, for example `FETCH`.
    #[must_use]
    pub fn verb(&self) -> &'static str {
        self.verb
    }

    /// True if the command was sent in its `UID` form (`UID FETCH`).
    #[must_use]
    pub fn is_uid(&self) -> bool {
        self.uid
    }

    /// True if a source session may send this command.
    #[must_use]
    pub fn is_source_safe(&self) -> bool {
        is_source_safe(self.verb)
    }

    /// True if a destination session may send this command.
    #[must_use]
    pub fn is_destination_safe(&self) -> bool {
        is_destination_safe(self.verb)
    }
}

impl std::fmt::Display for AuditEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.uid {
            write!(f, "UID {}", self.verb)
        } else {
            f.write_str(self.verb)
        }
    }
}

/// Every command one session sent, in order.
///
/// The log grows by one small entry per command. A session that inventories
/// a million messages in batches of 100 adds about ten thousand entries, so
/// it is not capped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandAudit {
    entries: Vec<AuditEntry>,
}

impl CommandAudit {
    pub(crate) fn record(&mut self, verb: &'static str, uid: bool) {
        self.entries.push(AuditEntry::new(verb, uid));
    }

    /// The commands sent so far, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// The command names sent so far, oldest first, with `UID ` in front of
    /// UID commands. Convenient in test assertions.
    #[must_use]
    pub fn verbs(&self) -> Vec<String> {
        self.entries.iter().map(ToString::to_string).collect()
    }

    /// The commands that a source session must never send. Empty for a
    /// session that kept the rule.
    #[must_use]
    pub fn source_violations(&self) -> Vec<AuditEntry> {
        self.entries
            .iter()
            .copied()
            .filter(|entry| !entry.is_source_safe())
            .collect()
    }

    /// The commands that a destination session must never send. Empty for
    /// a session that only read, created folders and appended messages.
    #[must_use]
    pub fn destination_violations(&self) -> Vec<AuditEntry> {
        self.entries
            .iter()
            .copied()
            .filter(|entry| !entry.is_destination_safe())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_destructive_or_flag_changing_command_is_refused_on_a_source() {
        for verb in [
            "STORE",
            "EXPUNGE",
            "DELETE",
            "MOVE",
            "COPY",
            "APPEND",
            "SELECT",
            "CLOSE",
            "CREATE",
            "RENAME",
            "SUBSCRIBE",
            "SETQUOTA",
            "IDLE",
            "UNKNOWN",
        ] {
            assert!(!is_source_safe(verb), "{verb} must not be allowed on a source");
        }
        for verb in SOURCE_SAFE_VERBS {
            assert!(is_source_safe(verb));
            assert!(is_source_safe(&verb.to_ascii_lowercase()));
        }
    }

    #[test]
    fn the_log_keeps_order_and_reports_violations() {
        let mut audit = CommandAudit::default();
        audit.record("LOGIN", false);
        audit.record("EXAMINE", false);
        audit.record("FETCH", true);
        assert_eq!(audit.verbs(), ["LOGIN", "EXAMINE", "UID FETCH"]);
        assert!(audit.source_violations().is_empty());
        assert!(audit.entries()[2].is_uid());
        assert_eq!(audit.entries()[1].verb(), "EXAMINE");

        audit.record("STORE", true);
        let violations = audit.source_violations();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].to_string(), "UID STORE");
        assert!(!violations[0].is_source_safe());
    }

    #[test]
    fn a_destination_may_create_and_append_and_nothing_else_that_writes() {
        for verb in DESTINATION_WRITE_VERBS.iter().chain(SOURCE_SAFE_VERBS) {
            assert!(is_destination_safe(verb));
            assert!(is_destination_safe(&verb.to_ascii_lowercase()));
        }
        for verb in [
            "STORE", "EXPUNGE", "DELETE", "MOVE", "COPY", "SELECT", "CLOSE", "RENAME", "UNKNOWN",
        ] {
            assert!(
                !is_destination_safe(verb),
                "{verb} must not be allowed on a destination"
            );
        }
        let mut audit = CommandAudit::default();
        audit.record("CREATE", false);
        audit.record("APPEND", false);
        audit.record("FETCH", true);
        assert!(audit.destination_violations().is_empty());
        assert!(audit.entries()[1].is_destination_safe());
        // The same session would have broken the rule for a source.
        assert_eq!(audit.source_violations().len(), 2);
        audit.record("EXPUNGE", false);
        assert_eq!(audit.destination_violations()[0].verb(), "EXPUNGE");
    }

    #[test]
    fn the_flag_sync_commands_are_violations_unless_a_run_was_asked_to_sync_flags() {
        for verb in DESTINATION_FLAG_VERBS {
            assert!(is_flag_sync_verb(verb) && is_flag_sync_verb(&verb.to_ascii_lowercase()));
            assert!(!is_destination_safe(verb), "{verb} is not part of a plain restore");
        }
        for verb in ["EXPUNGE", "DELETE", "MOVE", "COPY", "CLOSE", "RENAME", "APPEND"] {
            assert!(!is_flag_sync_verb(verb), "{verb} is not a flag sync command");
        }
        let mut audit = CommandAudit::default();
        audit.record("SELECT", false);
        audit.record("STORE", true);
        audit.record("EXPUNGE", false);
        let strict: Vec<&str> = audit.destination_violations().iter().map(AuditEntry::verb).collect();
        assert_eq!(strict, ["SELECT", "STORE", "EXPUNGE"]);
        let with_flag_sync: Vec<&str> = strict.into_iter().filter(|verb| !is_flag_sync_verb(verb)).collect();
        assert_eq!(with_flag_sync, ["EXPUNGE"]);
    }
}
