//! Milestone M4 at the engine: what a restore does when an answer is
//! lost, when it is stopped and continued, when it is run again, and
//! when it is asked to make the destination's flags follow the archive.
//!
//! Acceptance tests A06, A08, A09, A10, A11, A14, A21 and A28 of the
//! specification, against the in-memory accounts of
//! `common/memory_source.rs`. The same behaviour is tested through the
//! command line against a real protocol exchange in `mailsave-cli`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/restore_harness.rs"]
mod harness;
#[path = "common/memory_source.rs"]
mod memory_source;

use std::time::Duration;

use harness::{Harness, archived_hashes, closed, empty_destination, flagged, folder, msg, source_mailbox};
use mailsave_core::backup::{ConnectProblem, FailureClass, RunEnd, StopSignal};
use mailsave_core::persistence::ItemState;
use mailsave_core::restore::{NoRestoreObserver, RestoreFolderReport, RestoreObserver, RestoreProgress};
use memory_source::{Call, Mailbox, MemFolder, Reply};

/// Fails the `nth` APPEND (counted from 1) and those listed after it.
/// `landed` says whether the server stored the message before the
/// connection went.
fn lose_appends(h: &Harness, which: &'static [usize], landed: bool) {
    let mut seen = 0;
    h.destination.set_hook(move |call, _| {
        if matches!(call, Call::Append(..)) {
            seen += 1;
            if which.contains(&seen) {
                return if landed {
                    Reply::FailAfter(closed())
                } else {
                    Reply::Fail(closed())
                };
            }
        }
        Reply::Proceed
    });
}

fn assert_each_message_once(h: &Harness) {
    for name in ["INBOX", "Projects/2026"] {
        assert_eq!(h.hashes(name), archived_hashes(&h.archive_path, name), "{name}");
    }
}

fn has_warning(warnings: &[String], part: &str) -> bool {
    warnings.iter().any(|warning| warning.contains(part))
}

// ---------------------------------------------------------------------
// A lost answer (A08, A09)
// ---------------------------------------------------------------------

#[tokio::test]
async fn a08_an_upload_that_arrived_but_whose_answer_was_lost_is_adopted_not_sent_again() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    lose_appends(&h, &[2], true);
    let plan = h.plan().await;
    let (end, report, job) = h.run_observed(&plan, &mut NoRestoreObserver).await;
    // Settled in the same run: no second job is needed.
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert_eq!(h.appends(), 6, "six messages, six APPENDs");
    assert_each_message_once(&h);
    assert_eq!((report.totals.added, report.totals.adopted), (5, 1));
    assert_eq!(report.totals.unresolved, 0);
    assert!(report.unresolved.is_empty());
    assert!(has_warning(&report.warnings, "answer never arrived"));
    // The uncertainty is not kept on record once it is settled.
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 0);
    assert_eq!(h.items(job, ItemState::AppendIntent), 0);
    // It waited a moment before looking.
    assert!(!h.time.sleeps().is_empty());
    // An adopted message has no certain origin: not "fully verified".
    assert!(report.commands.within_destination_rule);

    // A later run has nothing to do and nothing to say about it.
    h.destination.clear_hook();
    let (end, again) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{again:#?}");
    assert_eq!(again.totals.already_restored, 6);
    assert_eq!(h.appends(), 6);
}

#[tokio::test]
async fn a09_an_upload_that_never_arrived_is_sent_once_more_after_looking() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    lose_appends(&h, &[2], false);
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.appends(), 7, "the lost one was sent a second time, the others once");
    assert_each_message_once(&h);
    assert_eq!((report.totals.added, report.totals.verified_exact), (6, 6));
    assert_eq!((report.totals.adopted, report.totals.unresolved), (0, 0));
    assert!(has_warning(&report.warnings, "sent a second time"));
    assert!(report.verification.fully_verified);
}

#[tokio::test]
async fn a_message_whose_answer_is_lost_twice_is_not_sent_a_third_time_and_the_job_can_be_continued() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    lose_appends(&h, &[2, 3], false);
    let plan = h.plan().await;
    let (end, report, job) = h.run_observed(&plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::NeedsAttention, "{report:#?}");
    let error = report.error.as_ref().unwrap();
    assert_eq!(error.code, "append_outcome_unknown");
    assert!(error.message.contains("again while"));
    assert!(error.remedy.contains("Continue the job"));
    assert_eq!(h.appends(), 3);
    assert_eq!(report.totals.unresolved, 1);
    assert_eq!(report.unresolved[0].code, "outcome_unknown");
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 1);
    assert_eq!(folder(&report, "Projects/2026").state, "not_reached");
    assert!(!report.verification.fully_verified);

    // Continued under the same job: it looks first, finds nothing, adds.
    h.destination.clear_hook();
    let (end, report) = h.run_as(job, &plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_each_message_once(&h);
    // The report covers the whole job, and says so.
    assert_eq!((report.totals.added, report.totals.already_restored), (6, 0));
    assert_eq!(report.totals.verified_exact, 6);
    assert!(has_warning(&report.warnings, "continued after a stop"));
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 0);
    assert_eq!(h.items(job, ItemState::Done), 6);
}

#[tokio::test]
async fn when_the_destination_cannot_be_looked_at_after_a_lost_answer_the_next_part_adopts_what_arrived() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    // The second APPEND arrives, its answer does not, and then the
    // server is unreachable.
    let mut appends = 0;
    let mut down = false;
    h.destination.set_hook(move |call, _| match call {
        Call::Append(..) => {
            appends += 1;
            if appends == 2 {
                down = true;
                return Reply::FailAfter(closed());
            }
            Reply::Proceed
        }
        Call::Connect if down => Reply::Refuse(ConnectProblem {
            class: FailureClass::Network,
            code: "connection_refused".into(),
            message: "The server did not answer.".into(),
            remedy: "Try again.".into(),
        }),
        _ => Reply::Proceed,
    });
    let plan = h.plan().await;
    let (end, report, job) = h.run_observed(&plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::NeedsAttention, "{report:#?}");
    assert_eq!(report.error.as_ref().unwrap().code, "append_outcome_unknown");
    assert_eq!((report.totals.added, report.totals.unresolved), (1, 1));
    assert_eq!(h.appends(), 2);
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 1);

    h.destination.clear_hook();
    let (end, report) = h.run_as(job, &plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert_eq!(h.appends(), 6, "the one that had arrived was not sent again");
    assert_each_message_once(&h);
    assert_eq!((report.totals.added, report.totals.adopted), (5, 1));
    assert_eq!(report.totals.unresolved, 0);
    assert!(has_warning(&report.warnings, "answer never arrived"));
    assert!(has_warning(&report.warnings, "continued after a stop"));
}

#[tokio::test]
async fn a_new_run_after_a_lost_answer_also_looks_first() {
    for landed in [true, false] {
        let mut h = Harness::new(source_mailbox(), empty_destination()).await;
        let mut appends = 0;
        let mut down = false;
        h.destination.set_hook(move |call, _| match call {
            Call::Append(..) => {
                appends += 1;
                if appends == 2 {
                    down = true;
                    return if landed {
                        Reply::FailAfter(closed())
                    } else {
                        Reply::Fail(closed())
                    };
                }
                Reply::Proceed
            }
            Call::Connect if down => Reply::Fail(closed()),
            _ => Reply::Proceed,
        });
        let (end, _) = h.restore().await;
        assert_eq!(end, RunEnd::NeedsAttention);
        // Not continued: a new plan and a new job.
        h.destination.clear_hook();
        let (end, again) = h.restore().await;
        assert_eq!(
            end,
            if landed {
                RunEnd::CompletedWithWarnings
            } else {
                RunEnd::Completed
            },
            "{again:#?}"
        );
        assert_eq!(again.totals.adopted, u64::from(landed));
        assert_eq!(again.totals.already_restored, 1);
        assert_eq!(again.totals.matched_existing, 0);
        assert_each_message_once(&h);
    }
}

#[tokio::test]
async fn look_alikes_after_a_lost_answer_are_left_to_a_person_and_the_rest_is_restored() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    // The answer to the second APPEND is lost, and at the same moment
    // another program delivers the same message.
    let mut appends = 0;
    h.destination.set_hook(move |call, mailbox| {
        if matches!(call, Call::Append(..)) {
            appends += 1;
            if appends == 2 {
                mailbox.folder("INBOX").add(msg("two"));
                return Reply::FailAfter(closed());
            }
        }
        Reply::Proceed
    });
    let plan = h.plan().await;
    let (end, report, job) = h.run_observed(&plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::NeedsAttention, "{report:#?}");
    assert_eq!(report.error.as_ref().unwrap().code, "unresolved_messages");
    assert_eq!(report.unresolved.len(), 1);
    assert_eq!(report.unresolved[0].code, "several_candidates");
    assert_eq!((report.totals.added, report.totals.unresolved), (5, 1));
    assert!(report.folders.iter().all(|folder| folder.state == "completed"));
    assert_eq!(h.appends(), 6, "nothing was sent twice");
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 1);
}

// ---------------------------------------------------------------------
// Stops and continuing (A10, A14)
// ---------------------------------------------------------------------

/// Asks for a stop at the `after`th boundary between two messages.
struct StopAt {
    stop: StopSignal,
    boundaries: usize,
    after: usize,
    cancel: bool,
    finished: bool,
}

impl RestoreObserver for StopAt {
    fn progress(&mut self, _progress: &RestoreProgress) {}
    fn folder_finished(&mut self, _ordinal: usize, _folder: &RestoreFolderReport) {}
    fn finishing(&mut self) {
        self.finished = true;
    }
    fn at_boundary(&mut self) {
        self.boundaries += 1;
        if self.boundaries == self.after {
            if self.cancel {
                self.stop.request_cancel();
            } else {
                self.stop.request_pause();
            }
        }
    }
}

#[tokio::test]
async fn a14_a_paused_upload_sends_nothing_more_and_continues_under_the_same_job() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;
    let mut observer = StopAt {
        stop: h.stop.clone(),
        boundaries: 0,
        after: 4,
        cancel: false,
        finished: false,
    };
    let (end, report, job) = h.run_observed(&plan, &mut observer).await;
    assert_eq!(end, RunEnd::Paused);
    assert!(!observer.finished);
    let sent = h.appends();
    assert_eq!(report.totals.added as usize, sent);
    assert!(sent > 0 && sent < 6, "{sent}");
    // Nothing is in flight: no intent is open, nothing is uncertain.
    assert_eq!(h.items(job, ItemState::AppendIntent), 0);
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 0);
    assert_eq!(h.items(job, ItemState::Done), sent);

    // Continued: the same job, the same plan, only what is left.
    h.stop = StopSignal::new();
    let (end, report) = h.run_as(job, &plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.appends(), 6);
    assert_each_message_once(&h);
    assert_eq!((report.totals.added, report.totals.verified_exact), (6, 6));
    assert_eq!(report.totals.already_restored, 0);
    assert!(report.verification.fully_verified);
    assert!(has_warning(&report.warnings, "continued after a stop"));
    assert_eq!(h.items(job, ItemState::Done), 6);
}

#[tokio::test]
async fn a_cancelled_restore_leaves_what_it_added_and_a_new_run_adds_the_rest() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;
    let mut observer = StopAt {
        stop: h.stop.clone(),
        boundaries: 0,
        after: 3,
        cancel: true,
        finished: false,
    };
    let (end, _, _) = h.run_observed(&plan, &mut observer).await;
    assert_eq!(end, RunEnd::Cancelled);
    let sent = h.appends();
    h.stop = StopSignal::new();
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.already_restored as usize, sent);
    assert_eq!(report.totals.added as usize, 6 - sent);
    assert!(!has_warning(&report.warnings, "continued"));
    assert_each_message_once(&h);
}

#[tokio::test]
async fn a_stop_now_never_cuts_an_upload_in_half() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;
    // "Stop now" arrives while the second APPEND is on its way.
    let stop = h.stop.clone();
    let mut appends = 0;
    h.destination.set_hook(move |call, _| {
        if matches!(call, Call::Append(..)) {
            appends += 1;
            if appends == 2 {
                stop.stop_now();
            }
        }
        Reply::Proceed
    });
    let (end, report, job) = h.run_observed(&plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::Paused, "{report:#?}");
    // The APPEND was finished and recorded; its read-back was not done.
    assert_eq!(h.appends(), 2);
    assert_eq!(h.items(job, ItemState::AppendIntent), 0);
    assert_eq!(h.items(job, ItemState::NeedsReconciliation), 0);
    assert_eq!(report.totals.unresolved, 0);
    assert_eq!(report.totals.added, 2);
    assert_eq!(report.totals.acknowledged_only, 1, "{report:#?}");
    assert!(!report.verification.fully_verified);

    // Continuing does the check the stop cut short.
    h.destination.clear_hook();
    h.stop = StopSignal::new();
    let (end, report) = h.run_as(job, &plan, &mut NoRestoreObserver).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.appends(), 6);
    assert_eq!(report.totals.verified_later, 1);
    assert_eq!((report.totals.added, report.totals.verified_exact), (6, 6));
    assert_eq!(report.totals.acknowledged_only, 0);
    assert!(report.verification.fully_verified);
}

#[tokio::test]
async fn a10_a_run_that_dies_during_an_upload_is_settled_by_content_when_continued() {
    for landed in [true, false] {
        let mut h = Harness::new(source_mailbox(), empty_destination()).await;
        let plan = h.plan().await;
        let job = h.new_job();
        // The program dies while the second APPEND is in flight: the
        // server has it (or not), MailSave never hears.
        let mut appends = 0;
        h.destination.set_hook(move |call, mailbox| {
            if matches!(call, Call::Append(..)) {
                appends += 1;
                if appends == 2 {
                    if landed {
                        let mut copy = flagged("two", &["\\Flagged", "$Label1"]);
                        copy.date = mailsave_core::imap::ServerDate::Valid(
                            mailsave_core::clock::Timestamp::from_unix_seconds(1_500_000_000).unwrap(),
                        );
                        mailbox.folder("INBOX").add(copy);
                    }
                    return Reply::Hang;
                }
            }
            Reply::Proceed
        });
        let died = tokio::time::timeout(Duration::from_millis(300), h.run_as(job, &plan, &mut NoRestoreObserver)).await;
        assert!(died.is_err(), "the run was dropped mid-APPEND");
        // What it left behind: the intent, written before the APPEND.
        assert_eq!(h.items(job, ItemState::AppendIntent), 1);
        assert_eq!(h.items(job, ItemState::Done), 1);

        h.destination.clear_hook();
        let (end, report) = h.run_as(job, &plan, &mut NoRestoreObserver).await;
        assert_eq!(
            end,
            if landed {
                RunEnd::CompletedWithWarnings
            } else {
                RunEnd::Completed
            },
            "landed={landed} {report:#?}"
        );
        assert_each_message_once(&h);
        assert_eq!(report.totals.adopted, u64::from(landed));
        assert_eq!(report.totals.added, if landed { 5 } else { 6 });
        assert_eq!(h.items(job, ItemState::AppendIntent), 0);
        assert_eq!(h.items(job, ItemState::NeedsReconciliation), 0);
    }
}

// ---------------------------------------------------------------------
// Reruns (A06, A11, A21, MT-7)
// ---------------------------------------------------------------------

#[tokio::test]
async fn a06_a_rerun_after_new_mail_arrived_adds_only_the_new_mail() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let (end, _) = h.restore().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(h.appends(), 6);

    // New mail arrives at the source; back up, then restore again.
    let mut source = source_mailbox();
    source.folder("INBOX").add(msg("new one"));
    source.folder("Projects/2026").add(msg("new two"));
    let read = h.back_up_again(source).await;
    assert!(
        read.calls()
            .iter()
            .all(|call| !matches!(call, Call::Append(..) | Call::Create(_) | Call::SetFlags(..)))
    );
    let plan = h.plan().await;
    assert_eq!(plan.estimate.messages_to_add_at_most, 2, "{:#?}", plan.estimate);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!((report.totals.added, report.totals.already_restored), (2, 6));
    assert_eq!(h.appends(), 8);
    assert_each_message_once(&h);
}

#[tokio::test]
async fn a21_mail_backed_up_after_the_plan_was_made_waits_for_the_next_restore() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;
    let mut source = source_mailbox();
    source.folder("INBOX").add(msg("late"));
    h.back_up_again(source).await;
    // The archive has grown since the plan: the plan's inventory holds.
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.added, 6);
    assert_eq!(h.appends(), 6);
    // The next restore takes the late one.
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!((report.totals.added, report.totals.already_restored), (1, 6));
}

#[tokio::test]
async fn a11_a_source_folder_that_was_recreated_is_matched_by_content_not_copied_twice() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    // The source INBOX gets a new UIDVALIDITY: every UID means something
    // else now. The same mail is still in it, plus one new message.
    let mut source = source_mailbox();
    {
        let inbox = source.folder("INBOX");
        inbox.uid_validity = Some(inbox.uid_validity.unwrap_or(1) + 100);
        inbox.add(msg("after the change"));
    }
    h.back_up_again(source).await;
    let (end, report) = h.restore().await;
    assert!(
        matches!(end, RunEnd::Completed | RunEnd::CompletedWithWarnings),
        "{end:?} {report:#?}"
    );
    assert_eq!(report.totals.added, 1, "{report:#?}");
    assert_eq!(h.appends(), 7);
    let inbox = h.hashes("INBOX");
    assert_eq!(inbox.len(), 4, "three old messages and the new one, none twice");
}

#[tokio::test]
async fn a11_a_destination_folder_that_was_recreated_is_compared_by_content_before_anything_is_added() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    // The destination INBOX is replaced: new UIDVALIDITY, two of the
    // three messages put back by another program.
    h.destination.edit(|mailbox| {
        let old = mailbox.folder("INBOX").clone();
        let mut new = MemFolder::new("INBOX");
        new.uid_validity = Some(old.uid_validity.unwrap_or(1) + 7);
        for message in old.messages.values().take(2) {
            new.add(message.clone());
        }
        *mailbox.folder("INBOX") = new;
    });
    let (end, report) = h.restore().await;
    assert!(
        matches!(end, RunEnd::Completed | RunEnd::CompletedWithWarnings),
        "{end:?} {report:#?}"
    );
    let inbox = folder(&report, "INBOX");
    assert_eq!(
        (inbox.counts.matched_existing, inbox.counts.added),
        (2, 1),
        "{inbox:#?}"
    );
    assert_eq!(h.hashes("INBOX"), archived_hashes(&h.archive_path, "INBOX"));
}

#[tokio::test]
async fn mt7_the_plan_says_how_many_restored_messages_are_gone_and_will_be_copied_again() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    h.destination.edit(|mailbox| {
        let inbox = mailbox.folder("INBOX");
        let first = *inbox.messages.keys().next().unwrap();
        inbox.messages.remove(&first);
    });
    let plan = h.plan().await;
    assert_eq!(plan.estimate.to_copy_again, 1, "{:#?}", plan.estimate);
    assert_eq!(plan.estimate.messages_to_add_at_most, 1);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!((report.totals.added, report.totals.already_restored), (1, 5));
    assert_each_message_once(&h);
}

// ---------------------------------------------------------------------
// Flag sync (A28)
// ---------------------------------------------------------------------

/// The source of `source_mailbox`, some time later: "one" is no longer
/// read, "three" is read and flagged, "two" is as it was.
fn source_with_other_flags() -> Mailbox {
    let mut source = source_mailbox();
    let inbox = source.folder("INBOX");
    for message in inbox.messages.values_mut() {
        let text = String::from_utf8_lossy(&message.bytes).into_owned();
        if text.contains("Subject: one\r\n") {
            message.flags = Vec::new();
        } else if text.contains("Subject: three\r\n") {
            message.flags = vec!["\\Seen".into(), "\\Flagged".into()];
        }
    }
    source
}

#[tokio::test]
async fn a28_flag_sync_updates_only_what_mailsave_added_and_nobody_changed() {
    // "three" is at the destination before MailSave ever comes.
    let mut destination = empty_destination();
    destination.folder("INBOX").add(msg("three"));
    let mut h = Harness::new(source_mailbox(), destination).await;
    h.policies.sync_flags = true;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!((report.totals.added, report.totals.matched_existing), (5, 1));
    assert!(h.flag_changes().is_empty(), "nothing to sync on a first run");

    // Flags change at the source and are backed up again.
    let read = h.back_up_again(source_with_other_flags()).await;
    assert!(!read.calls().iter().any(|call| matches!(call, Call::SetFlags(..))));
    h.destination.clear_calls();
    let plan = h.plan().await;
    assert_eq!(plan.estimate.flags_to_sync, 1, "{:#?}", plan.estimate);
    assert!(h.flag_changes().is_empty(), "planning changes nothing");
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.appends(), 0);
    // "one" was added by MailSave: its \Seen is taken off.
    assert_eq!(report.totals.flags_updated, 1);
    assert_eq!(h.flags_of("INBOX", "one"), Vec::<String>::new());
    // "three" was already there: never touched (FS-3), although the
    // archive now has other flags for it.
    assert_eq!(h.flags_of("INBOX", "three"), Vec::<String>::new());
    let changes = h.flag_changes();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].2, Vec::<String>::new());
    assert_eq!(changes[0].3, vec!["\\Seen".to_owned()]);
    // The run says what it sent: the flag commands are in the audit and
    // are allowed for a run that was asked to sync flags.
    assert!(report.commands.within_destination_rule, "{:#?}", report.commands);
    assert!(report.commands.sent.iter().any(|entry| entry.command == "UID STORE"));

    // Once synced, a further run has nothing to change.
    h.destination.clear_calls();
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.flags_updated, 0);
    assert!(h.flag_changes().is_empty());
}

#[tokio::test]
async fn a28_flags_changed_at_the_destination_by_somebody_else_are_left_alone() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.policies.sync_flags = true;
    h.restore().await;
    // A person flags "one" at the destination; the source changes too.
    h.destination.edit(|mailbox| {
        for message in mailbox.folder("INBOX").messages.values_mut() {
            if String::from_utf8_lossy(&message.bytes).contains("Subject: one\r\n") {
                message.flags.push("\\Flagged".into());
            }
        }
    });
    h.back_up_again(source_with_other_flags()).await;
    h.destination.clear_calls();
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.flags_changed_elsewhere, 1);
    assert!(has_warning(&report.warnings, "also changed at the destination"));
    // "one" keeps what the person set; "three" follows the archive.
    assert_eq!(
        h.flags_of("INBOX", "one"),
        vec!["\\Flagged".to_owned(), "\\Seen".to_owned()]
    );
    assert_eq!(
        h.flags_of("INBOX", "three"),
        vec!["\\Flagged".to_owned(), "\\Seen".to_owned()]
    );
    assert_eq!(report.totals.flags_updated, 1);
    // No change ever names \Deleted.
    assert!(h.flag_changes().iter().all(|(_, _, add, remove)| {
        !add.iter()
            .chain(remove)
            .any(|flag| flag.eq_ignore_ascii_case("\\Deleted"))
    }));
}

#[tokio::test]
async fn a28_without_flag_sync_no_flag_is_ever_changed_and_a_marked_deleted_message_is_not_followed() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    let mut source = source_with_other_flags();
    // "two" is marked as deleted at the source.
    for message in source.folder("INBOX").messages.values_mut() {
        if String::from_utf8_lossy(&message.bytes).contains("Subject: two\r\n") {
            message.flags.push("\\Deleted".into());
        }
    }
    h.back_up_again(source).await;

    // Off (the default for a restore): nothing is changed.
    h.destination.clear_calls();
    let plan = h.plan().await;
    assert_eq!(plan.estimate.flags_to_sync, 0);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert!(h.flag_changes().is_empty());
    assert!(!report.commands.sent.iter().any(|entry| entry.command == "UID STORE"));
    assert_eq!(h.flags_of("INBOX", "one"), vec!["\\Seen".to_owned()]);

    // On: "one" and "three" follow; "two" is not marked as deleted at
    // the destination, and stays there.
    h.policies.sync_flags = true;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.flags_updated, 2);
    assert_eq!(
        h.flags_of("INBOX", "two"),
        vec!["$Label1".to_owned(), "\\Flagged".to_owned()]
    );
    assert!(h.flag_changes().iter().all(|(_, _, add, remove)| {
        !add.iter()
            .chain(remove)
            .any(|flag| flag.eq_ignore_ascii_case("\\Deleted"))
    }));
    assert_eq!(h.hashes("INBOX").len(), 3);
}

#[tokio::test]
async fn a28_a_destination_that_refuses_flag_changes_is_reported_and_the_mail_is_still_restored() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.policies.sync_flags = true;
    h.restore().await;
    let mut source = source_with_other_flags();
    source.folder("INBOX").add(msg("new"));
    h.back_up_again(source).await;
    h.destination.edit(|mailbox| mailbox.refuses_flag_changes = true);
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert_eq!(report.totals.added, 1);
    assert_eq!(report.totals.flags_refused, 1);
    assert_eq!(report.totals.flags_updated, 0);
    assert!(has_warning(&report.warnings, "refused to change flags"));
    assert_eq!(folder(&report, "INBOX").state, "completed");
    assert_eq!(h.flags_of("INBOX", "one"), vec!["\\Seen".to_owned()]);

    // When the destination allows it again, the next run catches up.
    h.destination.edit(|mailbox| mailbox.refuses_flag_changes = false);
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.flags_updated, 2);
}

#[tokio::test]
async fn a28_a_destination_that_cannot_keep_a_keyword_is_told_apart_from_a_change_by_a_person() {
    let mut destination = empty_destination();
    destination.drops_keywords = true;
    let mut h = Harness::new(source_mailbox(), destination).await;
    h.policies.sync_flags = true;
    let (_, report) = h.restore().await;
    // "two" lost its keyword on the way in: reported by the first run.
    assert_eq!(report.totals.metadata_not_preserved, 1);

    // "two" becomes read at the source. The destination's flags are what
    // MailSave last saw there (without the keyword), so nobody changed
    // them, and the sync goes ahead.
    let mut source = source_mailbox();
    for message in source.folder("INBOX").messages.values_mut() {
        if String::from_utf8_lossy(&message.bytes).contains("Subject: two\r\n") {
            message.flags.push("\\Seen".into());
        }
    }
    h.back_up_again(source).await;
    let (end, report) = h.restore().await;
    assert_eq!(report.totals.flags_changed_elsewhere, 0, "{report:#?}");
    assert_eq!(report.totals.flags_updated, 1);
    assert_eq!(report.totals.flags_not_kept, 1);
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    assert!(!report.verification.fully_verified);
    assert_eq!(
        h.flags_of("INBOX", "two"),
        vec!["\\Flagged".to_owned(), "\\Seen".to_owned()]
    );
}
