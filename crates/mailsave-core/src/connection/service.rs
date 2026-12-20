//! The use cases built on the pipeline: test a connection, list folders,
//! take an inventory, look at a certificate, diagnose an old server.
//!
//! [`ConnectionService`] is what the desktop's account screens and the
//! `mailsave accounts test` and `mailsave folders` commands call. Each use
//! case opens its own connection, does its reading, says goodbye and
//! returns a report from [`super::report`].
//!
//! # The source rule is checked, not assumed
//!
//! Every session here is a source session: it may only read (AC-4, IM-11).
//! The IMAP adapter already refuses to send anything else. On top of that,
//! each use case ends by reading the session's command audit and fails
//! loudly with [`ConnectionCause::SourceRuleBroken`] if a command outside
//! the allow-list was recorded. That can only happen through a bug in
//! MailSave, and a bug of that kind must be seen, never hidden. The report
//! lists the commands that were sent, by name, so the check can be seen to
//! have run (acceptance test A22).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::accounts::{
    Account, AccountService, AccountServiceError, ConnectionPhase, ConnectionTestOutcome, ConnectionTestResult,
};
use crate::clock::Clock;
use crate::credentials::Secret;
use crate::ids::AccountId;
use crate::imap::session::{Greeting, SignIn};
use crate::imap::{
    Capabilities, FailureScope, ImapError, MailboxReader, ReadOnlySession, RemoteFolder, SessionOptions,
};
use crate::security::Transport;
use crate::tls::Negotiated;

use super::connect::{Connector, SignedIn};
use super::failure::{ConnectionCause, ConnectionFailure};
use super::network::Network;
use super::report::{
    AccountRef, CertificateInspection, CertificateReport, CommandReport, ConnectionTestReport, FailureReport,
    FolderInventoryReport, FolderListReport, FolderReport, InventoryProgress, InventoryTotals, LegacyDiagnosisReport,
    PhaseReport, SecurityReport, count_quirks,
};

/// The capabilities a connection test reports when the server has them:
/// the ones that change what MailSave can do or how it does it.
const CAPABILITIES_OF_INTEREST: &[&str] = &[
    "IMAP4REV1",
    "IMAP4REV2",
    "UIDPLUS",
    "NAMESPACE",
    "SPECIAL-USE",
    "XLIST",
    "LITERAL+",
    "LITERAL-",
    "ID",
    "QUOTA",
    "MOVE",
    "CONDSTORE",
    "QRESYNC",
    "ENABLE",
    "UTF8=ACCEPT",
    "IDLE",
    "LOGINDISABLED",
    "X-GM-EXT-1",
];

/// Where the pipeline gets an account's password when it reaches the
/// sign-in phase.
///
/// [`AccountService`] is the usual source (the operating system's
/// credential store, or the session's memory). A front end wraps it when it
/// can also ask the person, as the command line does.
pub trait SecretSource {
    /// The password to sign in to `account` with.
    ///
    /// # Errors
    ///
    /// Why there is none. [`AccountServiceError::SecretMissing`] means the
    /// person has to enter it.
    fn secret_for(&self, account: &Account) -> Result<Secret, AccountServiceError>;
}

impl SecretSource for AccountService<'_> {
    fn secret_for(&self, account: &Account) -> Result<Secret, AccountServiceError> {
        self.secret_for_connection(account.id())
    }
}

/// A request to stop, shared between whoever asks and the work in progress.
///
/// An inventory looks at it before each folder. A folder that is being
/// scanned is finished first, so a report never holds half a folder.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// A flag that has not been raised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the work to stop at its next folder.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether a stop was asked for.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// How an inventory is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryOptions {
    /// How many messages are described per command (RL-3, default 100).
    pub batch_size: usize,
}

impl Default for InventoryOptions {
    fn default() -> Self {
        Self {
            batch_size: SessionOptions::DEFAULT_INVENTORY_BATCH,
        }
    }
}

/// Why a connection use case could not produce its report.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// The account does not exist, or the application database failed.
    #[error(transparent)]
    Account(#[from] AccountServiceError),
    /// The connection stopped at one of its phases.
    #[error(transparent)]
    Failed(#[from] ConnectionFailure),
}

/// The connection use cases. See the module documentation.
///
/// The futures these methods return are not `Send`, because the account
/// repository behind [`AccountService`] is tied to one thread. Run them on
/// one thread: `block_on` of a current-thread runtime, or a `LocalSet`.
pub struct ConnectionService<'a, N> {
    accounts: AccountService<'a>,
    secrets: &'a dyn SecretSource,
    connector: Connector<'a, N>,
    clock: &'a dyn Clock,
}

impl<N> std::fmt::Debug for ConnectionService<'_, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionService").finish_non_exhaustive()
    }
}

impl<'a, N: Network> ConnectionService<'a, N> {
    /// Puts the parts together.
    ///
    /// `secrets` is usually the same [`AccountService`] passed as
    /// `accounts`; pass something else to ask the person when nothing is
    /// saved.
    #[must_use]
    pub fn new(
        accounts: AccountService<'a>,
        secrets: &'a dyn SecretSource,
        connector: Connector<'a, N>,
        clock: &'a dyn Clock,
    ) -> Self {
        Self {
            accounts,
            secrets,
            connector,
            clock,
        }
    }

    /// Tests an account's connection (AC-3, AC-4): every phase from finding
    /// the server to listing its folders, with read-only commands only.
    ///
    /// The outcome is remembered on the account, so the account list can
    /// show it. A failed test is a report, not an error: it says which
    /// phase failed, why, what to do, and for a security failure which
    /// profile would work. It never switches profile or tries again.
    ///
    /// # Errors
    ///
    /// Only when there is no such account or the outcome cannot be saved.
    pub async fn test_connection(&self, id: AccountId) -> Result<ConnectionTestReport, AccountServiceError> {
        let account = self.accounts.account(id)?;
        let mut report = self.run_test(&account).await;
        let tested_at = self.clock.now();
        report.tested_at = tested_at.to_rfc3339();
        let failed_phase = report
            .failure
            .as_ref()
            .and_then(|failure| ConnectionPhase::parse(failure.phase));
        let outcome = match failed_phase {
            Some(phase) => ConnectionTestOutcome::Failed(phase),
            None => ConnectionTestOutcome::Succeeded,
        };
        self.accounts
            .record_connection_test(id, &ConnectionTestResult { tested_at, outcome })?;
        Ok(report)
    }

    async fn run_test(&self, account: &Account) -> ConnectionTestReport {
        let mut trail = Trail::default();
        let mut report = ConnectionTestReport {
            account: AccountRef::from(account),
            tested_at: String::new(),
            succeeded: false,
            phases: Vec::new(),
            failure: None,
            security: None,
            address: None,
            sign_in: None,
            capabilities: Vec::new(),
            sign_in_methods: Vec::new(),
            folder_count: None,
            quirks: Vec::new(),
            commands: None,
        };
        let failure = match self.sign_in(account).await {
            Err(failure) => {
                trail.negotiated = failure.negotiated().cloned();
                Some(failure)
            }
            Ok(SignedIn {
                mut session,
                negotiated,
                address,
                greeting,
                sign_in,
                offered_mechanisms,
            }) => {
                let listing = session.list_folders().await;
                let capabilities = session.capabilities().clone();
                let (quirks, commands) = finish(&mut session).await;
                report.address = Some(address.to_string());
                report.sign_in = Some(sign_in_name(sign_in).to_owned());
                report.capabilities = capabilities_of_interest(&capabilities);
                report.sign_in_methods = offered_mechanisms;
                report.quirks = quirks;
                trail.address = Some(address.to_string());
                trail.greeting = Some(greeting);
                trail.sign_in = Some(sign_in);
                trail.capability_count = Some(capabilities.iter().count());
                let failure = match (source_rule(&commands), listing) {
                    (Err(cause), _) => Some(ConnectionFailure::new(ConnectionPhase::FolderListing, cause)),
                    (Ok(()), Err(error)) => Some(ConnectionFailure::imap(ConnectionPhase::FolderListing, error)),
                    (Ok(()), Ok(listing)) => {
                        report.folder_count = Some(listing.folders.len());
                        trail.folder_count = Some(listing.folders.len());
                        None
                    }
                };
                report.commands = Some(commands);
                trail.negotiated = Some(negotiated);
                failure
            }
        };
        report.security = trail.negotiated.as_ref().map(SecurityReport::from);
        report.succeeded = failure.is_none();
        report.phases = phase_reports(account, &trail, failure.as_ref());
        report.failure = failure.as_ref().map(FailureReport::from);
        report
    }

    /// Lists an account's folders: wire name, display name, delimiter,
    /// attributes, whether it can be opened, and its role with where the
    /// role came from (IM-4).
    ///
    /// # Errors
    ///
    /// [`ConnectionError::Failed`] with the phase that stopped the
    /// connection, including a broken source rule, or
    /// [`ConnectionError::Account`].
    pub async fn list_folders(&self, id: AccountId) -> Result<FolderListReport, ConnectionError> {
        self.folders(id, None, &CancelFlag::new(), &mut |_| {}).await
    }

    /// Lists an account's folders and takes the inventory of each one that
    /// can be opened: message count, announced bytes, UIDVALIDITY and the
    /// server oddities met (IM-2, IM-3).
    ///
    /// Folders are opened with `EXAMINE` and scanned one at a time, in
    /// batches of [`InventoryOptions::batch_size`] messages that are only
    /// added up, so memory is bounded by one batch plus the folder's list
    /// of UIDs. `cancel` is looked at before
    /// each folder. A folder that fails is recorded with its error and the
    /// next one is scanned (LG-2); if the session itself is lost, the
    /// remaining folders are marked as not reached. Either way
    /// [`FolderListReport::complete`] is false: nothing is hidden.
    ///
    /// # Errors
    ///
    /// As [`ConnectionService::list_folders`].
    pub async fn inventory(
        &self,
        id: AccountId,
        options: InventoryOptions,
        cancel: &CancelFlag,
    ) -> Result<FolderListReport, ConnectionError> {
        self.folders(id, Some(options), cancel, &mut |_| {}).await
    }

    /// [`ConnectionService::inventory`], telling `progress` about each
    /// folder as it goes: once when counting starts (stage `counting`) and
    /// once with its result (stage `counted`). A window uses it to show
    /// progress per folder; the final report is still the one to trust.
    ///
    /// `progress` runs on the thread that drives the future, between two
    /// IMAP commands, so it should return quickly.
    ///
    /// # Errors
    ///
    /// As [`ConnectionService::list_folders`].
    pub async fn inventory_with_progress(
        &self,
        id: AccountId,
        options: InventoryOptions,
        cancel: &CancelFlag,
        progress: &mut dyn FnMut(&InventoryProgress),
    ) -> Result<FolderListReport, ConnectionError> {
        self.folders(id, Some(options), cancel, progress).await
    }

    async fn folders(
        &self,
        id: AccountId,
        scan: Option<InventoryOptions>,
        cancel: &CancelFlag,
        progress: &mut dyn FnMut(&InventoryProgress),
    ) -> Result<FolderListReport, ConnectionError> {
        let account = self.accounts.account(id)?;
        let SignedIn {
            mut session,
            negotiated,
            ..
        } = self.sign_in(&account).await?;
        let listing = match session.list_folders().await {
            Ok(listing) => listing,
            Err(error) => {
                let (_, commands) = finish(&mut session).await;
                source_rule(&commands)
                    .map_err(|cause| ConnectionFailure::new(ConnectionPhase::FolderListing, cause))?;
                return Err(ConnectionFailure::imap(ConnectionPhase::FolderListing, error)
                    .after(&negotiated)
                    .into());
            }
        };
        let quirks = count_quirks(&session.take_quirks());
        let mut folders: Vec<FolderReport> = listing.folders.iter().map(FolderReport::from).collect();

        let mut totals = None;
        let mut cancelled = false;
        if let Some(options) = scan {
            let mut session_lost = false;
            let mut sum = InventoryTotals::default();
            let total = listing.folders.len();
            for (index, (folder, report)) in listing.folders.iter().zip(&mut folders).enumerate() {
                let position = index + 1;
                let inventory = if !folder.selectable {
                    // A parent that only groups other folders is never
                    // opened (IM-8).
                    FolderInventoryReport::unscanned("not_selectable", None)
                } else if session_lost {
                    sum.folders_not_scanned += 1;
                    FolderInventoryReport::unscanned("not_reached", None)
                } else if cancelled || cancel.is_cancelled() {
                    cancelled = true;
                    sum.folders_not_scanned += 1;
                    FolderInventoryReport::unscanned("cancelled", None)
                } else {
                    progress(&InventoryProgress::new(position, total, "counting", report));
                    match scan_one(&mut session, folder, options.batch_size).await {
                        Ok(scanned) => {
                            sum.folders_scanned += 1;
                            sum.messages += scanned.messages;
                            sum.announced_bytes = sum.announced_bytes.saturating_add(scanned.announced_bytes);
                            scanned
                        }
                        Err(error) => {
                            session_lost = error.scope() == FailureScope::Session;
                            sum.folders_failed += 1;
                            let mut failed = FolderInventoryReport::unscanned("failed", Some(error.to_string()));
                            failed.quirks = count_quirks(&session.take_quirks());
                            failed
                        }
                    }
                };
                report.inventory = Some(inventory);
                progress(&InventoryProgress::new(position, total, "counted", report));
            }
            totals = Some(sum);
        }

        let (late_quirks, commands) = finish(&mut session).await;
        source_rule(&commands).map_err(|cause| ConnectionFailure::new(ConnectionPhase::FolderListing, cause))?;
        let complete = totals.is_none_or(|sum| sum.folders_failed == 0 && sum.folders_not_scanned == 0);
        Ok(FolderListReport {
            account: AccountRef::from(&account),
            security: SecurityReport::from(&negotiated),
            folders,
            totals,
            complete,
            cancelled,
            quirks: merge_quirks(quirks, late_quirks),
            commands,
        })
    }

    /// Connects as far as the TLS phase and reports the certificate the
    /// server presents, so the person can look at it before pinning it
    /// (SEC-4). No credentials are sent and no IMAP command follows.
    ///
    /// The account's own security profile is used, exactly once. When it
    /// accepts the server there is nothing to pin. When the certificate
    /// fails its check, or differs from the pinned one, the report names
    /// the fingerprint that [`AccountService::pin_certificate`] may store
    /// once the person has agreed. Other failures (an old TLS version, no
    /// TLS at all) are reported with their own suggestion and no
    /// fingerprint: pinning would not fix them.
    ///
    /// # Errors
    ///
    /// Only when there is no such account or the database fails.
    pub async fn inspect_certificate(&self, id: AccountId) -> Result<CertificateInspection, AccountServiceError> {
        use crate::security::ProfileSuggestion as S;
        let account = self.accounts.account(id)?;
        let reference = AccountRef::from(&account);
        Ok(match self.connector.secure(&account).await {
            // The stream is dropped here: nothing was sent over it.
            Ok(secured) => CertificateInspection {
                account: reference,
                accepted: true,
                certificate: secured
                    .negotiated
                    .tls
                    .as_ref()
                    .and_then(|session| session.peer.as_ref())
                    .map(CertificateReport::from),
                failure: None,
                pinnable_fingerprint: None,
            },
            Err(failure) => CertificateInspection {
                account: reference,
                accepted: false,
                certificate: failure.certificate().map(CertificateReport::from),
                pinnable_fingerprint: match failure.suggestion() {
                    S::PinCertificate { presented, .. } | S::ReviewChangedCertificate { presented } => {
                        Some(presented.to_string())
                    }
                    S::LegacyTls | S::Plaintext | S::LocalTlsBridge | S::NoProfileHelps => None,
                },
                failure: Some(FailureReport::from(&failure)),
            },
        })
    }

    /// **Opt-in diagnostic**, for an explicit "Diagnose" action only: makes
    /// one handshake with the Legacy TLS settings and reports the TLS
    /// version, cipher suite and certificate the server offers.
    ///
    /// It sends no credentials, keeps no connection and does not change the
    /// account's profile. No other use case calls it. Tell the person that
    /// it contacts the server with weaker settings than the account allows.
    ///
    /// # Errors
    ///
    /// [`ConnectionError::Failed`] when even Legacy TLS cannot complete a
    /// handshake (or the server cannot be reached), or
    /// [`ConnectionError::Account`].
    pub async fn diagnose_legacy_tls(&self, id: AccountId) -> Result<LegacyDiagnosisReport, ConnectionError> {
        let account = self.accounts.account(id)?;
        let diagnosis = self.connector.diagnose_legacy_tls(&account).await?;
        Ok(LegacyDiagnosisReport::new(&account, &diagnosis))
    }

    async fn sign_in(&self, account: &Account) -> Result<SignedIn, ConnectionFailure> {
        self.connector
            .sign_in(account, || self.secrets.secret_for(account))
            .await
    }
}

/// Ends a session: takes its remaining quirks, says goodbye and reads the
/// command audit. A `LOGOUT` that fails is not an error of the use case:
/// the work is already done, and the audit still lists the attempt.
async fn finish(session: &mut ReadOnlySession) -> (Vec<super::report::QuirkCount>, CommandReport) {
    let quirks = count_quirks(&session.take_quirks());
    let _ = session.logout().await;
    (quirks, CommandReport::from(session.audit()))
}

/// The source rule as a result: an error if any command that could change
/// a mailbox was recorded.
fn source_rule(commands: &CommandReport) -> Result<(), ConnectionCause> {
    if commands.read_only {
        Ok(())
    } else {
        Err(ConnectionCause::SourceRuleBroken {
            commands: commands.violations.clone(),
        })
    }
}

/// Adds the counts of `more` to `counts`, keeping them sorted by kind.
fn merge_quirks(
    mut counts: Vec<super::report::QuirkCount>,
    more: Vec<super::report::QuirkCount>,
) -> Vec<super::report::QuirkCount> {
    for extra in more {
        match counts.iter_mut().find(|count| count.kind == extra.kind) {
            Some(count) => count.count += extra.count,
            None => counts.push(extra),
        }
    }
    counts.sort_by_key(|count| count.kind);
    counts
}

/// Opens one folder read-only and sums up its inventory.
///
/// The metadata is asked for one batch at a time and only added up, so
/// the memory needed does not grow with the folder beyond its list of
/// UIDs (four bytes each): a folder of 100,000 messages costs no more
/// than one of 1,000 (RL-3, acceptance test A20).
async fn scan_one(
    session: &mut ReadOnlySession,
    folder: &RemoteFolder,
    batch_size: usize,
) -> Result<FolderInventoryReport, ImapError> {
    let examined = session.examine(&folder.wire_name).await?;
    let uids = session.list_uids().await?;
    let mut report = FolderInventoryReport::unscanned("scanned", None);
    for batch in uids.chunks(batch_size.max(1)) {
        let described = session.fetch_metadata(batch).await?;
        report.messages += described.len() as u64;
        // Listed, but the server then described nothing usable for it:
        // removed meanwhile, or an unreadable response (a quirk says which).
        report.undescribed += batch.len().saturating_sub(described.len()) as u64;
        for message in &described {
            match message.announced_size {
                Some(size) => report.announced_bytes = report.announced_bytes.saturating_add(size),
                None => report.messages_without_size += 1,
            }
        }
    }
    report.uid_validity = examined.uid_validity.map(crate::ids::SourceEpoch::get);
    report.uid_next = examined.uid_next;
    report.read_only_confirmed = Some(examined.read_only);
    report.quirks = count_quirks(&session.take_quirks());
    Ok(report)
}

fn sign_in_name(sign_in: SignIn) -> &'static str {
    match sign_in {
        SignIn::Mechanism(mechanism) => mechanism.name(),
        SignIn::PreAuthenticated => "preauthenticated",
    }
}

fn capabilities_of_interest(capabilities: &Capabilities) -> Vec<String> {
    CAPABILITIES_OF_INTEREST
        .iter()
        .filter(|name| capabilities.has(name))
        .map(|name| (*name).to_owned())
        .collect()
}

/// What each phase of a test found, as far as the test got.
#[derive(Debug, Default)]
struct Trail {
    address: Option<String>,
    negotiated: Option<Negotiated>,
    greeting: Option<Greeting>,
    sign_in: Option<SignIn>,
    capability_count: Option<usize>,
    folder_count: Option<usize>,
}

/// The seven phases in order: passed up to the failed one, then not reached.
fn phase_reports(account: &Account, trail: &Trail, failure: Option<&ConnectionFailure>) -> Vec<PhaseReport> {
    let failed = failure.map(ConnectionFailure::phase);
    let mut reached = true;
    ConnectionPhase::ALL
        .into_iter()
        .map(|phase| {
            if Some(phase) == failed {
                reached = false;
                PhaseReport::new(phase, "failed", failure.map(|failure| failure.cause().to_string()))
            } else if reached {
                PhaseReport::new(phase, "passed", phase_detail(phase, account, trail))
            } else {
                PhaseReport::new(phase, "not_reached", None)
            }
        })
        .collect()
}

fn phase_detail(phase: ConnectionPhase, account: &Account, trail: &Trail) -> Option<String> {
    match phase {
        ConnectionPhase::Dns => account
            .host()
            .ip_address()
            .map(|_| "an address was given, so there was nothing to look up".to_owned()),
        ConnectionPhase::Tcp => trail.address.as_ref().map(|address| format!("connected to {address}")),
        ConnectionPhase::Tls => trail.negotiated.as_ref().map(|negotiated| match &negotiated.tls {
            Some(session) => format!("{} with {}", session.version, session.cipher_suite),
            None => "no encryption, as the Plaintext profile says".to_owned(),
        }),
        ConnectionPhase::Greeting => {
            let after_starttls = trail
                .negotiated
                .as_ref()
                .is_some_and(|negotiated| negotiated.transport == Transport::StartTls);
            match &trail.greeting {
                _ if after_starttls => Some("read before STARTTLS, while securing the connection".to_owned()),
                Some(greeting) if greeting.preauthenticated => {
                    Some("the server signed the connection in by itself (PREAUTH)".to_owned())
                }
                Some(greeting) if !greeting.text.is_empty() => Some(greeting.text.clone()),
                _ => None,
            }
        }
        ConnectionPhase::Capabilities => trail.capability_count.map(|count| format!("{count} advertised")),
        ConnectionPhase::Authentication => trail.sign_in.map(|sign_in| match sign_in {
            SignIn::Mechanism(mechanism) => format!("signed in with {}", mechanism.name()),
            SignIn::PreAuthenticated => "already signed in by the server; no password was sent".to_owned(),
        }),
        ConnectionPhase::FolderListing => trail.folder_count.map(|count| format!("{count} folders")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::CommandAudit;

    #[test]
    fn a_recorded_write_command_breaks_the_source_rule() {
        let mut audit = CommandAudit::default();
        audit.record("EXAMINE", false);
        assert!(source_rule(&CommandReport::from(&audit)).is_ok());
        audit.record("EXPUNGE", false);
        let Err(ConnectionCause::SourceRuleBroken { commands }) = source_rule(&CommandReport::from(&audit)) else {
            panic!("a recorded EXPUNGE must break the rule");
        };
        assert_eq!(commands, ["EXPUNGE"]);
    }

    #[test]
    fn the_cancel_flag_is_shared_between_its_clones() {
        let flag = CancelFlag::new();
        let other = flag.clone();
        assert!(!other.is_cancelled());
        flag.cancel();
        assert!(other.is_cancelled());
    }

    #[test]
    fn quirk_counts_of_two_stages_are_added_together() {
        use super::super::report::QuirkCount;
        let merged = merge_quirks(
            vec![QuirkCount {
                kind: "size_mismatch",
                count: 2,
            }],
            vec![
                QuirkCount {
                    kind: "size_mismatch",
                    count: 1,
                },
                QuirkCount {
                    kind: "fetch_recovered",
                    count: 5,
                },
            ],
        );
        let pairs: Vec<(&str, u64)> = merged.iter().map(|count| (count.kind, count.count)).collect();
        assert_eq!(pairs, [("fetch_recovered", 5), ("size_mismatch", 3)]);
    }

    #[test]
    fn the_default_inventory_batch_is_the_specification_value() {
        assert_eq!(InventoryOptions::default().batch_size, 100);
    }
}
