//! What the connection use cases hand to a front end: plain values that
//! serialise to JSON with stable names.
//!
//! The desktop app and the `mailsave` command show the same reports, so the
//! shapes live here and not in either of them. Field names are camelCase and
//! enumerated values are stable lower-case identifiers (specification
//! section 12). No report has a field that could hold a password or a token,
//! and text that came from a server has already been shortened and stripped
//! of control characters by the IMAP adapter.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::accounts::{Account, ConnectionPhase};
use crate::imap::{CommandAudit, NameEncoding, NamespaceKind, QuirkReport, RemoteFolder, RoleSource};
use crate::security::{CertificateProblem, SecurityProfile, Transport};
use crate::tls::{CertSummary, LegacyDiagnosis, Negotiated, TlsFailureKind};

use super::connect::endpoint;
use super::failure::{ConnectionCause, ConnectionFailure, suggestion_code, suggestion_text};

/// The stable identifier of a transport.
pub(crate) fn transport_code(transport: Transport) -> &'static str {
    match transport {
        Transport::ImplicitTls => "implicit_tls",
        Transport::StartTls => "starttls",
        Transport::Plaintext => "plaintext",
    }
}

/// The stable identifier of a certificate problem.
#[must_use]
pub fn certificate_problem_code(problem: CertificateProblem) -> &'static str {
    match problem {
        CertificateProblem::SelfSigned => "self_signed",
        CertificateProblem::UnknownIssuer => "unknown_issuer",
        CertificateProblem::Expired => "expired",
        CertificateProblem::NotYetValid => "not_yet_valid",
        CertificateProblem::HostNameMismatch => "host_name_mismatch",
        CertificateProblem::ObsoleteAlgorithm => "obsolete_algorithm",
        CertificateProblem::ValidityTooLong => "validity_too_long",
        CertificateProblem::Other => "other",
    }
}

/// Which account a report is about, and the security profile it was run
/// with (SEC-5: every report records the profile used).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountRef {
    /// The account's UUID.
    pub id: String,
    /// The account's display name.
    pub name: String,
    /// The host and port, as `host:port`.
    pub server: String,
    /// `strict`, `pinned`, `legacy_tls`, `legacy_tls_pinned` or `plaintext`.
    pub security_profile: &'static str,
    /// The profile's name as people read it, for example "Legacy TLS".
    pub security_profile_name: String,
    /// True for Legacy TLS and Plaintext: show the badge.
    pub weak_security: bool,
    /// What the weak profile exposes, in plain words; absent for Strict and
    /// Pinned.
    pub exposure: Option<&'static str>,
}

impl From<&Account> for AccountRef {
    fn from(account: &Account) -> Self {
        let security: &SecurityProfile = account.security();
        Self {
            id: account.id().to_string(),
            name: account.display_name().to_owned(),
            server: endpoint(account),
            security_profile: security.kind().as_str(),
            security_profile_name: security.kind().to_string(),
            weak_security: security.is_weak(),
            exposure: security.exposure().map(crate::security::Exposure::statement),
        }
    }
}

/// A server certificate's details, as the pinning step shows them (SEC-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CertificateReport {
    /// Who the certificate says it is for.
    pub subject: String,
    /// Who issued it.
    pub issuer: String,
    /// Start of validity, RFC 3339.
    pub not_before: String,
    /// End of validity, RFC 3339.
    pub not_after: String,
    /// The DNS names and IP addresses it covers.
    pub names: Vec<String>,
    /// The algorithm it was signed with.
    pub signature_algorithm: String,
    /// The kind of public key.
    pub key_algorithm: String,
    /// The key size in bits, when known.
    pub key_bits: Option<usize>,
    /// True if it is signed by itself.
    pub self_signed: bool,
    /// The SHA-256 fingerprint, colon-separated: the value a pin stores.
    pub sha256_fingerprint: String,
}

impl From<&CertSummary> for CertificateReport {
    fn from(certificate: &CertSummary) -> Self {
        Self {
            subject: certificate.subject.clone(),
            issuer: certificate.issuer.clone(),
            not_before: certificate.not_before.to_rfc3339(),
            not_after: certificate.not_after.to_rfc3339(),
            names: certificate.names.clone(),
            signature_algorithm: certificate.signature_algorithm.clone(),
            key_algorithm: certificate.key_algorithm.clone(),
            key_bits: certificate.key_bits,
            self_signed: certificate.self_signed,
            sha256_fingerprint: certificate.fingerprint.to_string(),
        }
    }
}

/// The security a connection actually used (SEC-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SecurityReport {
    /// The profile the connection was made with.
    pub profile: &'static str,
    /// `implicit_tls`, `starttls` or `plaintext`.
    pub transport: &'static str,
    /// False only on a Plaintext connection.
    pub encrypted: bool,
    /// For example "TLS 1.3"; absent without encryption.
    pub tls_version: Option<String>,
    /// The cipher suite's IANA name; absent without encryption.
    pub cipher_suite: Option<String>,
    /// `rustls` or `OpenSSL`; absent without encryption.
    pub tls_library: Option<String>,
    /// The server's certificate, when it could be read.
    pub certificate: Option<CertificateReport>,
}

impl From<&Negotiated> for SecurityReport {
    fn from(negotiated: &Negotiated) -> Self {
        let tls = negotiated.tls.as_ref();
        Self {
            profile: negotiated.profile.as_str(),
            transport: transport_code(negotiated.transport),
            encrypted: tls.is_some(),
            tls_version: tls.map(|session| session.version.to_string()),
            cipher_suite: tls.map(|session| session.cipher_suite.clone()),
            tls_library: tls.map(|session| session.backend.to_string()),
            certificate: tls
                .and_then(|session| session.peer.as_ref())
                .map(CertificateReport::from),
        }
    }
}

/// Advice about the security profile that would get past a failure. Never
/// applied automatically (SEC-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SuggestionReport {
    /// `legacy_tls`, `pin_certificate`, `review_changed_certificate`,
    /// `plaintext` or `local_tls_bridge`.
    pub code: &'static str,
    /// What it means for the person.
    pub text: &'static str,
}

/// A connection attempt that stopped, ready to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FailureReport {
    /// The phase that failed: `dns`, `tcp`, `tls`, `greeting`,
    /// `capabilities`, `authentication` or `folder_listing`.
    pub phase: &'static str,
    /// A stable identifier of the cause, for example `certificate_rejected`.
    pub code: &'static str,
    /// What happened, as a sentence.
    pub message: String,
    /// What the person can do next.
    pub remedy: String,
    /// The profile that would work, when the failure is about security.
    pub suggestion: Option<SuggestionReport>,
    /// The certificate the server presented, when the failure is about it.
    pub certificate: Option<CertificateReport>,
    /// Why the certificate failed its check; empty for other failures.
    pub certificate_problems: Vec<&'static str>,
    /// The fingerprint pinned on the account, when the server presented a
    /// different certificate.
    pub pinned_fingerprint: Option<String>,
}

impl From<&ConnectionFailure> for FailureReport {
    fn from(failure: &ConnectionFailure) -> Self {
        let suggestion = failure.suggestion();
        let (certificate_problems, pinned_fingerprint) = match failure.cause() {
            ConnectionCause::Tls(error) => match error.kind() {
                TlsFailureKind::CertificateRejected { problems, .. } => {
                    (problems.iter().copied().map(certificate_problem_code).collect(), None)
                }
                TlsFailureKind::PinMismatch { expected, .. } => (Vec::new(), Some(expected.to_string())),
                _ => (Vec::new(), None),
            },
            _ => (Vec::new(), None),
        };
        Self {
            phase: failure.phase().as_str(),
            code: failure.cause().code(),
            message: sentence(&failure.to_string()),
            remedy: failure.remedy(),
            suggestion: suggestion_code(&suggestion)
                .zip(suggestion_text(&suggestion))
                .map(|(code, text)| SuggestionReport { code, text }),
            certificate: failure.certificate().map(CertificateReport::from),
            certificate_problems,
            pinned_fingerprint,
        }
    }
}

/// Ends a message with a full stop unless it already ends a sentence.
fn sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// One phase of a connection test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PhaseReport {
    /// `dns`, `tcp`, `tls`, `greeting`, `capabilities`, `authentication` or
    /// `folder_listing`.
    pub phase: &'static str,
    /// The phase as a person would call it, for example "signing in".
    pub description: String,
    /// `passed`, `failed` or `not_reached`.
    pub outcome: &'static str,
    /// What the phase found, when there is something to say.
    pub detail: Option<String>,
}

impl PhaseReport {
    pub(crate) fn new(phase: ConnectionPhase, outcome: &'static str, detail: Option<String>) -> Self {
        Self {
            phase: phase.as_str(),
            description: phase.to_string(),
            outcome,
            detail,
        }
    }
}

/// How many times a server oddity of one kind was worked around.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct QuirkCount {
    /// The kind of oddity, for example `size_mismatch`.
    pub kind: &'static str,
    /// How often it happened.
    pub count: u64,
}

/// Counts a session's quirks by kind, sorted by kind. Quirks that were
/// counted but not stored (the log is bounded) are reported as
/// `not_recorded`, so the numbers never claim to be complete when they are
/// not.
pub(crate) fn count_quirks(report: &QuirkReport) -> Vec<QuirkCount> {
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    for quirk in &report.quirks {
        *counts.entry(quirk.kind()).or_default() += 1;
    }
    if report.dropped > 0 {
        *counts.entry("not_recorded").or_default() += report.dropped;
    }
    counts
        .into_iter()
        .map(|(kind, count)| QuirkCount { kind, count })
        .collect()
}

/// The commands a session sent, and whether it kept the rule for source
/// mailboxes (IM-11, acceptance test A22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandReport {
    /// Each command name that was sent with how often, in the order of
    /// first use. `UID FETCH` and `FETCH` are separate entries. Names only:
    /// never arguments.
    pub sent: Vec<CommandCount>,
    /// True if every command was one a source mailbox allows.
    pub read_only: bool,
    /// The commands that broke the rule. Always empty unless MailSave has a
    /// bug; a non-empty list fails the use case.
    pub violations: Vec<String>,
}

/// One command name and how often it was sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandCount {
    /// The command, for example `UID FETCH`.
    pub command: String,
    /// How often it was sent.
    pub count: u64,
}

impl From<&CommandAudit> for CommandReport {
    fn from(audit: &CommandAudit) -> Self {
        let mut sent: Vec<CommandCount> = Vec::new();
        for command in audit.verbs() {
            match sent.iter_mut().find(|entry| entry.command == command) {
                Some(entry) => entry.count += 1,
                None => sent.push(CommandCount { command, count: 1 }),
            }
        }
        let violations: Vec<String> = audit.source_violations().iter().map(ToString::to_string).collect();
        Self {
            sent,
            read_only: violations.is_empty(),
            violations,
        }
    }
}

/// The result of a connection test (AC-3, AC-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ConnectionTestReport {
    /// The account and the security profile the test ran with.
    pub account: AccountRef,
    /// When the test finished, RFC 3339.
    pub tested_at: String,
    /// True if every phase passed.
    pub succeeded: bool,
    /// The seven phases in order, each passed, failed or not reached.
    pub phases: Vec<PhaseReport>,
    /// Why it stopped, when it did.
    pub failure: Option<FailureReport>,
    /// The security negotiated, when the connection got that far.
    pub security: Option<SecurityReport>,
    /// The address that accepted the connection, when one did.
    pub address: Option<String>,
    /// How the session was signed in: a mechanism name such as `PLAIN`, or
    /// `preauthenticated`.
    pub sign_in: Option<String>,
    /// The capabilities that matter to MailSave, of those the server
    /// advertised after sign-in.
    pub capabilities: Vec<String>,
    /// The sign-in mechanisms the server offered before sign-in.
    pub sign_in_methods: Vec<String>,
    /// How many folders the account has, when the listing worked.
    pub folder_count: Option<usize>,
    /// Server oddities that were worked around.
    pub quirks: Vec<QuirkCount>,
    /// The commands sent after the connection was secured. Absent when no
    /// IMAP session was opened.
    pub commands: Option<CommandReport>,
}

/// One folder of an account (IM-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderReport {
    /// The name for people.
    pub display_name: String,
    /// The exact bytes of the name as the server sent it, in hexadecimal.
    /// This, not the display name, identifies the folder.
    pub wire_name_hex: String,
    /// How the display name was obtained: `modified_utf7`, `raw_utf8` or
    /// `undecodable` (the display name is then a lossy reading).
    pub name_encoding: &'static str,
    /// The hierarchy delimiter, if the server reported one.
    pub delimiter: Option<String>,
    /// How deep the folder sits: 0 for a top-level folder.
    pub depth: usize,
    /// The name attributes as sent, such as `\HasChildren`.
    pub attributes: Vec<String>,
    /// False for a folder that only groups others and cannot be opened.
    pub selectable: bool,
    /// The special-use role: `sent`, `drafts`, `trash`, `junk`, `archive`,
    /// `all` or `flagged`.
    pub role: Option<&'static str>,
    /// Where the role came from: `special_use` and `xlist` are the server's
    /// word; `name_heuristic` is a guess from the name, a suggestion only.
    pub role_source: Option<&'static str>,
    /// `personal`, `other_users` or `shared`.
    pub namespace: &'static str,
    /// The folder's inventory, when one was asked for.
    pub inventory: Option<FolderInventoryReport>,
}

impl From<&RemoteFolder> for FolderReport {
    fn from(folder: &RemoteFolder) -> Self {
        let wire = folder.wire_name.as_bytes();
        let depth = folder.delimiter.map_or(0, |delimiter| {
            let mut buffer = [0u8; 4];
            let needle = delimiter.encode_utf8(&mut buffer).as_bytes();
            wire.windows(needle.len()).filter(|window| *window == needle).count()
        });
        Self {
            display_name: folder.display_name.clone(),
            wire_name_hex: crate::hex::encode(wire),
            name_encoding: match folder.name_encoding {
                NameEncoding::ModifiedUtf7 => "modified_utf7",
                NameEncoding::RawUtf8 => "raw_utf8",
                NameEncoding::Undecodable => "undecodable",
            },
            delimiter: folder.delimiter.map(String::from),
            depth,
            attributes: folder.attributes.iter().map(str::to_owned).collect(),
            selectable: folder.selectable,
            role: folder.role.map(|role| role.role.as_str()),
            role_source: folder.role.map(|role| match role.source {
                RoleSource::SpecialUse => "special_use",
                RoleSource::Xlist => "xlist",
                RoleSource::NameHeuristic => "name_heuristic",
            }),
            namespace: match folder.namespace {
                NamespaceKind::Personal => "personal",
                NamespaceKind::OtherUsers => "other_users",
                NamespaceKind::Shared => "shared",
            },
            inventory: None,
        }
    }
}

/// What the inventory of one folder found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderInventoryReport {
    /// `scanned`, `failed`, `not_selectable`, `cancelled` or `not_reached`
    /// (an earlier failure ended the session).
    pub state: &'static str,
    /// The number of messages the server described.
    pub messages: u64,
    /// The sum of the sizes the server announced (`RFC822.SIZE`). The bytes
    /// actually fetched later are authoritative (LG-4).
    pub announced_bytes: u64,
    /// Messages for which the server announced no size; they are not in
    /// `announced_bytes`.
    pub messages_without_size: u64,
    /// Messages the server listed but then gave no usable description of.
    pub undescribed: u64,
    /// The folder's UIDVALIDITY, if the server sent one (IM-3).
    pub uid_validity: Option<u32>,
    /// The UID the next new message will get, if the server said.
    pub uid_next: Option<u32>,
    /// Whether the server confirmed that the folder was opened read-only.
    /// It is opened with `EXAMINE` either way, which cannot change it.
    pub read_only_confirmed: Option<bool>,
    /// Server oddities worked around while scanning this folder.
    pub quirks: Vec<QuirkCount>,
    /// Why the folder could not be scanned, when it could not.
    pub error: Option<String>,
}

impl FolderInventoryReport {
    /// A folder that was not scanned, for the reason `state` names.
    pub(crate) fn unscanned(state: &'static str, error: Option<String>) -> Self {
        Self {
            state,
            messages: 0,
            announced_bytes: 0,
            messages_without_size: 0,
            undescribed: 0,
            uid_validity: None,
            uid_next: None,
            read_only_confirmed: None,
            quirks: Vec::new(),
            error,
        }
    }
}

/// Where a running inventory is: one folder, when its counting starts and
/// when it is done. Sent to a front end while the work runs; the final
/// [`FolderListReport`] is the one to trust (specification section 12:
/// events are hints, snapshots are authoritative).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InventoryProgress {
    /// The folder's place in the listing, from 1.
    pub position: usize,
    /// How many folders the listing has.
    pub total: usize,
    /// `counting` when the folder is opened, `counted` once its inventory
    /// is known (scanned, failed, not selectable, cancelled or not reached).
    pub stage: &'static str,
    /// The folder. Its `inventory` is set at the `counted` stage.
    pub folder: FolderReport,
}

impl InventoryProgress {
    pub(crate) fn new(position: usize, total: usize, stage: &'static str, folder: &FolderReport) -> Self {
        Self {
            position,
            total,
            stage,
            folder: folder.clone(),
        }
    }
}

/// The totals of an inventory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InventoryTotals {
    /// Folders that were scanned completely.
    pub folders_scanned: u64,
    /// Folders that could not be scanned.
    pub folders_failed: u64,
    /// Folders not scanned because the work was stopped or the session
    /// ended.
    pub folders_not_scanned: u64,
    /// Messages described, over all scanned folders.
    pub messages: u64,
    /// Announced bytes, over all scanned folders.
    pub announced_bytes: u64,
}

/// An account's folders, optionally with their inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderListReport {
    /// The account and the security profile used.
    pub account: AccountRef,
    /// The security negotiated.
    pub security: SecurityReport,
    /// The folders, in the order the server listed them.
    pub folders: Vec<FolderReport>,
    /// The totals, when an inventory was asked for.
    pub totals: Option<InventoryTotals>,
    /// False if an inventory was asked for and any folder is missing from
    /// it: one failed, the work was cancelled, or the session ended early.
    /// Always true for a plain listing.
    pub complete: bool,
    /// True if the work was stopped at the person's request.
    pub cancelled: bool,
    /// Server oddities worked around while listing (not while scanning a
    /// folder: those are on the folder).
    pub quirks: Vec<QuirkCount>,
    /// The commands sent, and the read-only check.
    pub commands: CommandReport,
}

/// What a look at the server's certificate found (SEC-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CertificateInspection {
    /// The account and its current security profile.
    pub account: AccountRef,
    /// True if the account's profile accepts the connection as it is, so
    /// there is nothing to pin.
    pub accepted: bool,
    /// The certificate the server presented, when one was received.
    pub certificate: Option<CertificateReport>,
    /// Why the connection was not accepted, when it was not.
    pub failure: Option<FailureReport>,
    /// The fingerprint that may be pinned: present only when the server's
    /// certificate failed its check or differs from the pinned one, which
    /// are the cases pinning is for.
    pub pinnable_fingerprint: Option<String>,
}

/// What the opt-in Legacy TLS diagnostic learned about a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LegacyDiagnosisReport {
    /// The account. Its profile was not used and not changed.
    pub account: AccountRef,
    /// The best protocol version the server agreed to, for example "TLS 1.0".
    pub tls_version: String,
    /// True if that version is one only Legacy TLS allows.
    pub needs_legacy_tls: bool,
    /// The cipher suite the server chose.
    pub cipher_suite: String,
    /// The server's certificate, when it could be read.
    pub certificate: Option<CertificateReport>,
    /// What the normal certificate check would find wrong; empty if it
    /// would pass.
    pub certificate_problems: Vec<&'static str>,
}

impl LegacyDiagnosisReport {
    pub(crate) fn new(account: &Account, diagnosis: &LegacyDiagnosis) -> Self {
        Self {
            account: AccountRef::from(account),
            tls_version: diagnosis.version.to_string(),
            needs_legacy_tls: diagnosis.version.is_obsolete(),
            cipher_suite: diagnosis.cipher_suite.clone(),
            certificate: diagnosis.peer.as_ref().map(CertificateReport::from),
            certificate_problems: diagnosis
                .certificate_problems
                .iter()
                .copied()
                .map(certificate_problem_code)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::Quirk;

    #[test]
    fn quirks_are_counted_by_kind_and_dropped_ones_are_not_hidden() {
        let report = QuirkReport {
            quirks: vec![
                Quirk::PreAuthenticated,
                Quirk::NamespaceUnavailable,
                Quirk::PreAuthenticated,
            ],
            dropped: 4,
        };
        let counts = count_quirks(&report);
        let pairs: Vec<(&str, u64)> = counts.iter().map(|count| (count.kind, count.count)).collect();
        assert_eq!(
            pairs,
            [
                ("namespace_unavailable", 1),
                ("not_recorded", 4),
                ("pre_authenticated", 2)
            ]
        );
        assert!(count_quirks(&QuirkReport::default()).is_empty());
    }

    #[test]
    fn the_command_report_counts_names_and_flags_anything_a_source_must_not_send() {
        let mut audit = CommandAudit::default();
        for (verb, uid) in [("LOGIN", false), ("LIST", false), ("FETCH", true), ("FETCH", true)] {
            audit.record(verb, uid);
        }
        let clean = CommandReport::from(&audit);
        assert!(clean.read_only);
        assert!(clean.violations.is_empty());
        let sent: Vec<(&str, u64)> = clean.sent.iter().map(|c| (c.command.as_str(), c.count)).collect();
        assert_eq!(sent, [("LOGIN", 1), ("LIST", 1), ("UID FETCH", 2)]);

        audit.record("STORE", true);
        let broken = CommandReport::from(&audit);
        assert!(!broken.read_only);
        assert_eq!(broken.violations, ["UID STORE"]);
    }

    #[test]
    fn every_certificate_problem_has_its_own_code() {
        let all = [
            CertificateProblem::SelfSigned,
            CertificateProblem::UnknownIssuer,
            CertificateProblem::Expired,
            CertificateProblem::NotYetValid,
            CertificateProblem::HostNameMismatch,
            CertificateProblem::ObsoleteAlgorithm,
            CertificateProblem::ValidityTooLong,
            CertificateProblem::Other,
        ];
        let codes: std::collections::BTreeSet<_> = all.into_iter().map(certificate_problem_code).collect();
        assert_eq!(codes.len(), all.len());
    }

    #[test]
    fn messages_end_as_sentences() {
        assert_eq!(sentence("it failed"), "it failed.");
        assert_eq!(sentence("It failed. Try again."), "It failed. Try again.");
    }
}
