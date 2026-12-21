//! The link to the source: one session at a time, replaced when it breaks.
//!
//! Everything the engine reads from the server goes through
//! [`Link::read`]. That one function is where a backup's resilience lives
//! (RL-6, RL-7, IM-13, IM-14, acceptance test A07):
//!
//! - **No session yet, or the last one broke:** connect, and open the
//!   folder that was open again. If the folder's UIDVALIDITY is no longer
//!   the one the run is working under, the read fails with
//!   [`ReadFailure::EpochChanged`]: UIDs from before mean nothing now.
//! - **The connection drops during the read:** throw the session away,
//!   wait (exponential backoff with jitter), connect again and repeat the
//!   read. Up to three retries per read; a read that succeeds starts the
//!   count afresh, so a flaky line that still makes progress is fine.
//! - **The server asks for less:** raise the delay between commands and
//!   repeat the read. Throttling slows a backup down; it does not fail a
//!   message.
//! - **The session sat idle:** send a `NOOP` first.
//! - **A stop-now request:** drop the read where it stands.
//!
//! - **The connection is lost every time during the same read**, although
//!   connecting works each time: the read is given up as
//!   [`ReadFailure::Unfetchable`]. The engine fails that one message and
//!   goes on; whether the server is really gone shows at the next read.
//!
//! A failure that concerns one message or one folder is handed back to the
//! caller with the session still open ([`ReadFailure::Operation`]); the
//! engine decides what it means. Failures no retry can fix (a refused
//! password, a changed certificate) end the run ([`ReadFailure::Fatal`]).
//!
//! Repeating a read is always safe: reads change nothing. A write is not
//! like that: an `APPEND` whose answer never arrived may or may not have
//! added the message, so it must never be repeated blindly (AP-1). Writes
//! therefore go through [`Link::once`], which makes sure a session is up
//! (connecting is still retried: nothing has been sent yet), sends the
//! command exactly once, and hands every failure back to the caller.

use std::time::Duration;

use crate::archive::FolderWireName;
use crate::connection::{CommandReport, QuirkCount, report::count_quirks};
use crate::ids::SourceEpoch;
use crate::imap::{ExaminedFolder, FailureScope, ImapError, MailboxReader};

use super::control::StopSignal;
use super::plan::SecurityUsed;
use super::retry::{FailureClass, Pace, RetryPolicy, TimeSource, classify_imap};
use super::source::{ConnectProblem, SourceConnector, SourceSession, merge_commands, no_commands};

/// How often one read is repeated because the server asked for less,
/// before the throttling answer is treated as the read's result.
const MAX_THROTTLE_RETRIES: u32 = 6;

/// Why a run cannot continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailure {
    /// The class of the failure (RL-7).
    pub class: FailureClass,
    /// A stable identifier.
    pub code: String,
    /// What happened, as a sentence.
    pub message: String,
    /// What the person can do.
    pub remedy: String,
}

impl From<ConnectProblem> for RunFailure {
    fn from(problem: ConnectProblem) -> Self {
        Self {
            class: problem.class,
            code: problem.code,
            message: problem.message,
            remedy: problem.remedy,
        }
    }
}

/// How a read ended when it did not produce its value.
#[derive(Debug)]
pub(crate) enum ReadFailure {
    /// A stop-now request arrived.
    Stopped,
    /// The server answered, and the answer is a failure of this message or
    /// folder. The session is still good.
    Operation(ImapError),
    /// After reconnecting, the open folder had a different UIDVALIDITY.
    EpochChanged,
    /// The connection was made every time, and lost every time while this
    /// one read was in progress. The server is there; it is this read that
    /// it cannot get through. For a message that means "this message
    /// cannot be fetched", not "the server is down" (LG-2).
    Unfetchable(RunFailure),
    /// The run cannot continue.
    Fatal(RunFailure),
}

/// How a write that was to be sent exactly once failed.
#[derive(Debug)]
pub(crate) enum WriteFailure {
    /// No session could be had, so nothing was sent.
    NotSent(ReadFailure),
    /// The command was handed to the session and failed there. Whether it
    /// reached the server is for the caller to judge from the error.
    Session(ImapError),
}

/// Counters of what the link had to do to keep the run going.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LinkStats {
    /// Connections opened, the first one included.
    pub connections: u64,
    /// Reads repeated after a lost connection or a failed connect.
    pub retries: u64,
    /// Throttling answers received.
    pub throttled: u64,
    /// `NOOP`s sent to keep an idle session alive.
    pub keepalives: u64,
}

struct OpenFolder {
    wire_name: FolderWireName,
    epoch: Option<SourceEpoch>,
}

enum Attempt {
    Stopped,
    EpochChanged,
    Fatal(RunFailure),
    /// Worth repeating after a wait. `in_operation` is true when the
    /// session was up and the failure happened during the read itself.
    Transient {
        failure: RunFailure,
        in_operation: bool,
    },
    Throttled(ImapError),
    Operation(ImapError),
}

/// The link to the source. See the module notes.
pub(crate) struct Link<'a, C: SourceConnector, T: TimeSource> {
    connector: &'a mut C,
    time: &'a mut T,
    stop: &'a StopSignal,
    retry: RetryPolicy,
    keepalive_after: Duration,
    session: Option<C::Session>,
    open: Option<OpenFolder>,
    last_used: Duration,
    pace: Pace,
    stats: LinkStats,
    commands: CommandReport,
    quirks: Vec<QuirkCount>,
    security: Option<SecurityUsed>,
    capabilities: Vec<String>,
}

impl<'a, C: SourceConnector, T: TimeSource> Link<'a, C, T> {
    pub(crate) fn new(
        connector: &'a mut C,
        time: &'a mut T,
        stop: &'a StopSignal,
        retry: RetryPolicy,
        keepalive_after: Duration,
    ) -> Self {
        Self {
            connector,
            time,
            stop,
            retry,
            keepalive_after,
            session: None,
            open: None,
            last_used: Duration::ZERO,
            pace: Pace::full_speed(),
            stats: LinkStats::default(),
            commands: no_commands(),
            quirks: Vec::new(),
            security: None,
            capabilities: Vec::new(),
        }
    }

    /// Time since the run's time source was made.
    pub(crate) fn elapsed(&self) -> Duration {
        self.time.elapsed()
    }

    pub(crate) fn stats(&self) -> LinkStats {
        self.stats
    }

    /// The security of the most recent connection.
    pub(crate) fn security(&self) -> Option<&SecurityUsed> {
        self.security.as_ref()
    }

    /// The capabilities the most recent session announced, upper case.
    pub(crate) fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Quirks collected so far from every session, by kind.
    pub(crate) fn quirks(&mut self) -> Vec<QuirkCount> {
        self.collect_quirks();
        self.quirks.clone()
    }

    /// The commands every session of this link sent, including the one
    /// that is open.
    pub(crate) fn commands(&self) -> CommandReport {
        let mut total = self.commands.clone();
        if let Some(session) = &self.session {
            merge_commands(&mut total, session.commands());
        }
        total
    }

    fn collect_quirks(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        for more in count_quirks(&session.take_quirks()) {
            match self.quirks.iter_mut().find(|known| known.kind == more.kind) {
                Some(known) => known.count += more.count,
                None => self.quirks.push(more),
            }
        }
        self.quirks.sort_by_key(|quirk| quirk.kind);
    }

    /// Drops a session that can no longer be used, keeping its records.
    fn discard_session(&mut self) {
        self.collect_quirks();
        if let Some(session) = self.session.take() {
            merge_commands(&mut self.commands, session.commands());
        }
    }

    /// Says goodbye and closes the link. The command record then includes
    /// the `LOGOUT`.
    pub(crate) async fn close(&mut self) {
        self.collect_quirks();
        if let Some(mut session) = self.session.take() {
            session.logout().await;
            merge_commands(&mut self.commands, session.commands());
        }
        self.open = None;
    }

    /// Forgets which folder is open, so a reconnect does not open it again.
    pub(crate) fn leave_folder(&mut self) {
        self.open = None;
    }

    /// Waits, unless a stop-now request arrives first.
    async fn wait(&mut self, duration: Duration) -> Result<(), ReadFailure> {
        let stop = self.stop;
        tokio::select! {
            () = self.time.sleep(duration) => Ok(()),
            () = stop.stopped_now() => Err(ReadFailure::Stopped),
        }
    }

    /// Waits as long as before a first retry. For the moment after a
    /// write whose answer was lost: the server may still be finishing
    /// what it received, and looking too early would miss it.
    pub(crate) async fn settle(&mut self) -> Result<(), ReadFailure> {
        let jitter = self.time.jitter();
        match self.retry.delay(1, jitter) {
            Some(delay) => self.wait(delay).await,
            None => Ok(()),
        }
    }

    /// Opens `folder` read-only and remembers it, so that it is opened
    /// again after a reconnect. `expected` is the UIDVALIDITY the caller is
    /// working under, if it already has one: a different answer fails with
    /// [`ReadFailure::EpochChanged`].
    pub(crate) async fn open_folder(
        &mut self,
        folder: &FolderWireName,
        expected: Option<SourceEpoch>,
    ) -> Result<ExaminedFolder, ReadFailure> {
        self.open = None;
        let examined = self
            .read(async |session: &mut C::Session| session.examine(folder).await)
            .await?;
        if expected.is_some() && examined.uid_validity != expected {
            return Err(ReadFailure::EpochChanged);
        }
        self.open = Some(OpenFolder {
            wire_name: folder.clone(),
            epoch: examined.uid_validity,
        });
        Ok(examined)
    }

    /// Makes sure a session is connected and has the right folder open.
    async fn ensure_session(&mut self) -> Result<(), Attempt> {
        if self.session.is_some() {
            return Ok(());
        }
        let connection = match self.connector.connect().await {
            Ok(connection) => connection,
            Err(problem) if problem.class.is_transient() => {
                return Err(Attempt::Transient {
                    failure: problem.into(),
                    in_operation: false,
                });
            }
            Err(problem) => return Err(Attempt::Fatal(problem.into())),
        };
        self.stats.connections += 1;
        self.security = Some(connection.security);
        let mut session = connection.session;
        self.capabilities = session.capabilities().iter().map(str::to_owned).collect();
        self.last_used = self.time.elapsed();
        let reopened = match &self.open {
            None => Ok(None),
            Some(open) => session.examine(&open.wire_name).await.map(Some),
        };
        self.session = Some(session);
        match reopened {
            Ok(None) => Ok(()),
            Ok(Some(examined)) => {
                let expected = self.open.as_ref().and_then(|open| open.epoch);
                // A folder without a UIDVALIDITY cannot be shown to be the
                // same after a reconnect, so it is treated as changed too.
                if expected.is_none() || examined.uid_validity != expected {
                    Err(Attempt::EpochChanged)
                } else {
                    Ok(())
                }
            }
            Err(error) => Err(self.classify(error, false)),
        }
    }

    /// Sorts a failed command into what to do next, discarding the session
    /// if it is of no further use.
    fn classify(&mut self, error: ImapError, in_operation: bool) -> Attempt {
        let class = classify_imap(&error);
        if error.scope() == FailureScope::Session {
            self.discard_session();
            return Attempt::Transient {
                failure: RunFailure {
                    class,
                    code: "connection_lost".to_owned(),
                    message: error.to_string(),
                    remedy: "Check the network connection and that the mail server is reachable, then run the \
                             job again. It does not repeat what is already done."
                        .to_owned(),
                },
                in_operation,
            };
        }
        if class == FailureClass::Throttling {
            Attempt::Throttled(error)
        } else {
            Attempt::Operation(error)
        }
    }

    async fn attempt<R>(
        &mut self,
        op: &mut impl AsyncFnMut(&mut C::Session) -> Result<R, ImapError>,
    ) -> Result<R, Attempt> {
        self.ensure_session().await?;
        let stop = self.stop;
        let now = self.time.elapsed();
        let idle = now.saturating_sub(self.last_used);
        let Some(session) = self.session.as_mut() else {
            return Err(Attempt::Transient {
                failure: RunFailure {
                    class: FailureClass::Network,
                    code: "connection_lost".to_owned(),
                    message: "The connection to the mail server was lost.".to_owned(),
                    remedy: "Run the job again. It does not repeat what is already done.".to_owned(),
                },
                in_operation: false,
            });
        };
        if idle >= self.keepalive_after {
            // The server may have given up on a session that sat idle
            // (IM-14). A NOOP either wakes it or shows that it is gone.
            self.stats.keepalives += 1;
            if let Err(error) = session.keepalive().await {
                return Err(self.classify(error, false));
            }
        }
        let Some(session) = self.session.as_mut() else {
            return Err(Attempt::Stopped);
        };
        let outcome = tokio::select! {
            outcome = op(session) => outcome,
            () = stop.stopped_now() => {
                // The command was cut off half-way: the session's state is
                // unknown, so it is not used again.
                self.discard_session();
                return Err(Attempt::Stopped);
            }
        };
        self.last_used = self.time.elapsed();
        outcome.map_err(|error| self.classify(error, true))
    }

    /// Sends one write exactly once.
    ///
    /// A session is made ready first, with the usual retries, because
    /// nothing has been sent at that point. The command itself is never
    /// repeated and is not cut off by a stop-now request: an `APPEND` that
    /// is half sent would leave its outcome unknown for no good reason.
    pub(crate) async fn once<R>(
        &mut self,
        op: impl AsyncFnOnce(&mut C::Session) -> Result<R, ImapError>,
    ) -> Result<R, WriteFailure> {
        self.read(async |_session: &mut C::Session| Ok(()))
            .await
            .map_err(WriteFailure::NotSent)?;
        let Some(session) = self.session.as_mut() else {
            return Err(WriteFailure::NotSent(ReadFailure::Stopped));
        };
        let outcome = op(session).await;
        self.last_used = self.time.elapsed();
        outcome.map_err(|error| {
            if error.scope() == FailureScope::Session {
                self.discard_session();
            }
            WriteFailure::Session(error)
        })
    }

    /// Runs one read against the source, reconnecting, waiting and
    /// repeating as the module notes describe.
    pub(crate) async fn read<R>(
        &mut self,
        mut op: impl AsyncFnMut(&mut C::Session) -> Result<R, ImapError>,
    ) -> Result<R, ReadFailure> {
        let mut retries = 0u32;
        let mut throttles = 0u32;
        // True while every failure so far happened during the read itself,
        // on a session that had just been opened without trouble.
        let mut always_in_operation = true;
        loop {
            if self.stop.is_stop_now() {
                return Err(ReadFailure::Stopped);
            }
            let pause = self.pace.delay();
            if !pause.is_zero() {
                self.wait(pause).await?;
            }
            match self.attempt(&mut op).await {
                Ok(value) => {
                    self.pace.succeeded();
                    return Ok(value);
                }
                Err(Attempt::Stopped) => return Err(ReadFailure::Stopped),
                Err(Attempt::EpochChanged) => return Err(ReadFailure::EpochChanged),
                Err(Attempt::Fatal(failure)) => return Err(ReadFailure::Fatal(failure)),
                Err(Attempt::Operation(error)) => return Err(ReadFailure::Operation(error)),
                Err(Attempt::Throttled(error)) => {
                    self.stats.throttled += 1;
                    self.pace.throttled();
                    throttles += 1;
                    if throttles > MAX_THROTTLE_RETRIES {
                        return Err(ReadFailure::Operation(error));
                    }
                }
                Err(Attempt::Transient {
                    mut failure,
                    in_operation,
                }) => {
                    always_in_operation &= in_operation;
                    retries += 1;
                    let jitter = self.time.jitter();
                    let Some(delay) = self.retry.delay(retries, jitter) else {
                        failure.message = format!(
                            "{} MailSave tried {} times and gave up.",
                            failure.message,
                            self.retry.max_retries + 1
                        );
                        return Err(if always_in_operation {
                            ReadFailure::Unfetchable(failure)
                        } else {
                            ReadFailure::Fatal(failure)
                        });
                    };
                    self.stats.retries += 1;
                    self.wait(delay).await?;
                }
            }
        }
    }
}
