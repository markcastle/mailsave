//! The states of a job and the moves between them.
//!
//! A job is always in exactly one [`JobState`]. [`JobState::can_become`] is
//! the whole state machine: a table of the moves that are allowed. The job
//! store refuses every other move (JB-1), so a bug elsewhere cannot, for
//! example, turn a failed job into a completed one.
//!
//! ```text
//! draft -> planning -> ready -> queued -> running -> verifying -> completed
//!                                            |            |  \--> completed_with_warnings
//!                                            |            \-----> failed
//!                                            +--> pausing -> paused ------> queued (resume) or cancelled
//!                                            +--> cancelling -> cancelled
//!                                            +--> failed, needs_attention
//!   any state with work in progress -> interrupted (found at startup) -> queued (resume) or cancelled
//! ```
//!
//! The specification's `awaiting_credentials` state is not here yet: a
//! backup that cannot get a password ends in `needs_attention`. It arrives
//! with OAuth, where a token can expire in the middle of a job.

use serde::Serialize;

/// The state of a job (specification section 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum JobState {
    /// Created, nothing decided yet.
    Draft,
    /// The source is being inspected to make the plan.
    Planning,
    /// The plan exists; the job has not been asked to run.
    Ready,
    /// Waiting for its turn: another job is running (J-1).
    Queued,
    /// Copying.
    Running,
    /// Copying is done; what was written is being checked.
    Verifying,
    /// Finished with nothing to report.
    Completed,
    /// Finished, with skips, failures or vanished messages (JB-3).
    CompletedWithWarnings,
    /// Stopped by an error.
    Failed,
    /// Asked to pause; finishing the message in hand.
    Pausing,
    /// Paused at a safe boundary. Can be resumed or cancelled.
    Paused,
    /// Asked to stop for good; finishing the message in hand.
    Cancelling,
    /// Stopped for good at the person's request. Copies already made stay.
    Cancelled,
    /// The program ended while the job was active. Shown as recoverable;
    /// never resumed automatically (J-4).
    Interrupted,
    /// Stopped by something only a person can settle: a password, a
    /// certificate, a server that marks mail as read.
    NeedsAttention,
}

impl JobState {
    /// Every state, in the order of the specification.
    pub const ALL: [Self; 15] = [
        Self::Draft,
        Self::Planning,
        Self::Ready,
        Self::Queued,
        Self::Running,
        Self::Verifying,
        Self::Completed,
        Self::CompletedWithWarnings,
        Self::Failed,
        Self::Pausing,
        Self::Paused,
        Self::Cancelling,
        Self::Cancelled,
        Self::Interrupted,
        Self::NeedsAttention,
    ];

    /// The identifier stored in the database and shown in JSON.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Planning => "planning",
            Self::Ready => "ready",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::CompletedWithWarnings => "completed_with_warnings",
            Self::Failed => "failed",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::NeedsAttention => "needs_attention",
        }
    }

    /// Parses the identifier produced by [`JobState::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }

    /// The state in words, for a person.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Planning => "planning",
            Self::Ready => "ready",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::CompletedWithWarnings => "completed with warnings",
            Self::Failed => "failed",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::NeedsAttention => "needs attention",
        }
    }

    /// True while a process is, or should be, working on the job. A job
    /// found in one of these states when nothing is running was cut short
    /// and becomes [`JobState::Interrupted`] (DB-2).
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Planning | Self::Running | Self::Verifying | Self::Pausing | Self::Cancelling
        )
    }

    /// True for the states nothing follows.
    #[must_use]
    pub fn is_final(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::CompletedWithWarnings | Self::Failed | Self::Cancelled
        )
    }

    /// True for the states a person can resume from.
    #[must_use]
    pub fn is_resumable(self) -> bool {
        matches!(self, Self::Paused | Self::Interrupted | Self::NeedsAttention)
    }

    /// Whether a job in this state may move to `next`. This table is the
    /// state machine.
    #[must_use]
    pub fn can_become(self, next: Self) -> bool {
        use JobState as S;
        match self {
            S::Draft => matches!(next, S::Planning | S::Cancelled),
            S::Planning => matches!(
                next,
                S::Ready | S::Failed | S::NeedsAttention | S::Cancelled | S::Interrupted
            ),
            S::Ready => matches!(next, S::Queued | S::Cancelled),
            S::Queued => matches!(next, S::Running | S::Cancelled | S::Interrupted),
            S::Running => matches!(
                next,
                S::Verifying | S::Pausing | S::Cancelling | S::Failed | S::NeedsAttention | S::Interrupted
            ),
            S::Verifying => matches!(
                next,
                S::Completed | S::CompletedWithWarnings | S::Failed | S::Interrupted
            ),
            S::Pausing => matches!(next, S::Paused | S::Failed | S::Interrupted),
            S::Cancelling => matches!(next, S::Cancelled | S::Interrupted),
            S::Paused | S::Interrupted | S::NeedsAttention => matches!(next, S::Queued | S::Cancelled),
            S::Completed | S::CompletedWithWarnings | S::Failed | S::Cancelled => false,
        }
    }
}

impl std::fmt::Display for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use JobState as S;

    #[test]
    fn identifiers_round_trip_and_are_what_json_shows() {
        for state in S::ALL {
            assert_eq!(S::parse(state.as_str()), Some(state));
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
            assert_eq!(state.to_string(), state.as_str());
            assert_eq!(state.label().replace(' ', "_"), state.as_str());
        }
        assert_eq!(S::parse("Running"), None);
        assert_eq!(S::parse(""), None);
    }

    #[test]
    fn the_happy_path_of_a_backup_is_allowed() {
        let path = [
            S::Draft,
            S::Planning,
            S::Ready,
            S::Queued,
            S::Running,
            S::Verifying,
            S::Completed,
        ];
        for pair in path.windows(2) {
            assert!(pair[0].can_become(pair[1]), "{} -> {}", pair[0], pair[1]);
        }
        assert!(S::Verifying.can_become(S::CompletedWithWarnings));
        assert!(S::Verifying.can_become(S::Failed));
    }

    #[test]
    fn pause_cancel_resume_and_interruption_are_allowed() {
        for (from, to) in [
            (S::Running, S::Pausing),
            (S::Pausing, S::Paused),
            (S::Paused, S::Queued),
            (S::Paused, S::Cancelled),
            (S::Running, S::Cancelling),
            (S::Cancelling, S::Cancelled),
            (S::Interrupted, S::Queued),
            (S::Interrupted, S::Cancelled),
            (S::NeedsAttention, S::Queued),
            (S::NeedsAttention, S::Cancelled),
            (S::Queued, S::Cancelled),
            (S::Running, S::NeedsAttention),
            (S::Running, S::Failed),
            (S::Planning, S::NeedsAttention),
        ] {
            assert!(from.can_become(to), "{from} -> {to}");
        }
        for active in S::ALL.into_iter().filter(|state| state.is_active()) {
            assert!(active.can_become(S::Interrupted), "{active}");
        }
        assert!(S::Queued.can_become(S::Interrupted));
    }

    #[test]
    fn final_states_never_move_and_nothing_skips_verification() {
        for state in S::ALL.into_iter().filter(|state| state.is_final()) {
            for next in S::ALL {
                assert!(!state.can_become(next), "{state} -> {next}");
            }
        }
        // A run never jumps straight to a completed state.
        assert!(!S::Running.can_become(S::Completed));
        assert!(!S::Running.can_become(S::CompletedWithWarnings));
        // A failed job never becomes a completed one.
        assert!(!S::Failed.can_become(S::Completed));
        // Nothing resumes by itself: only queued leads to running.
        for state in S::ALL {
            assert_eq!(state.can_become(S::Running), state == S::Queued, "{state}");
        }
        // No state leads to itself.
        for state in S::ALL {
            assert!(!state.can_become(state), "{state}");
        }
    }

    #[test]
    fn the_groups_of_states_do_not_overlap() {
        for state in S::ALL {
            let groups = [state.is_active(), state.is_final(), state.is_resumable()];
            assert!(groups.iter().filter(|member| **member).count() <= 1, "{state}");
        }
        assert_eq!(S::ALL.into_iter().filter(|state| state.is_active()).count(), 5);
        assert_eq!(S::ALL.into_iter().filter(|state| state.is_final()).count(), 4);
        assert_eq!(S::ALL.into_iter().filter(|state| state.is_resumable()).count(), 3);
    }
}
