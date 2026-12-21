//! The restore engine against in-memory accounts: an archive is made by a
//! real backup of one fake account and restored into another, so every
//! safety rule of specification 9.2 to 9.5 can be provoked and checked
//! without a mail server. The same paths run against Dovecot in
//! `crates/mailsave-cli/tests/cli_restore_dovecot.rs`, through the real program.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/memory_source.rs"]
mod memory_source;

#[path = "common/restore_harness.rs"]
mod harness;

use std::path::Path;

use harness::{Harness, account, archived_hashes, empty_destination, folder, msg, source_mailbox};
use mailsave_core::backup::{RunEnd, StopSignal};
use mailsave_core::ids::ObjectHash;
use mailsave_core::imap::{ImapError, ServerDate};
use mailsave_core::persistence::AppDatabase;
use mailsave_core::restore::{
    ConflictKind, ExplicitMap, RestoreError, RestoreFolderReport, RestoreObserver, RestoreProgress,
};
use memory_source::{Call, Mailbox, MemFolder, MemMessage, Reply};

#[tokio::test]
async fn a04_an_empty_byte_preserving_destination_gets_exact_copies_with_flags_and_dates() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;

    // The plan: Trash and the deleted message are left out (PL-5), the
    // missing folder is to be created, and nothing was created yet.
    assert!(plan.conflicts.is_empty());
    assert_eq!(plan.unselected_folders.len(), 1);
    assert_eq!(plan.unselected_folders[0].reason, "trash");
    assert_eq!(plan.estimate.messages_in_scope, 6);
    assert_eq!(plan.estimate.folders_to_create, 1);
    assert_eq!(plan.folders[0].skipped_deleted, 1);
    assert_eq!(
        h.destination.edit(|mailbox| mailbox.folders.len()),
        1,
        "a plan creates nothing"
    );

    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.outcome, "completed");
    assert_eq!(report.totals.added, 6);
    assert_eq!(report.totals.verified_exact, 6);
    assert_eq!(report.totals.skipped_deleted, 1);
    assert_eq!(
        report.totals.failed + report.totals.unresolved + report.totals.metadata_not_preserved,
        0
    );
    assert!(report.verification.fully_verified);
    assert_eq!(report.verification.byte_preserving, "yes");
    assert_eq!(report.verification.lowest_level, "exact");
    assert!(folder(&report, "Projects/2026").created);
    assert!(!folder(&report, "INBOX").created);

    // Per-folder counts and hashes match the archive.
    for name in ["INBOX", "Projects/2026"] {
        assert_eq!(h.hashes(name), archived_hashes(&h.archive_path, name), "{name}");
    }
    // Flags and dates match; the three identical messages are three.
    h.destination.edit(|mailbox| {
        let inbox = mailbox.folder("INBOX");
        let by_subject = |text: &str| {
            inbox
                .messages
                .values()
                .find(|message| String::from_utf8_lossy(&message.bytes).contains(&format!("Subject: {text}\r\n")))
                .unwrap()
                .clone()
        };
        assert_eq!(by_subject("one").flags, ["\\Seen"]);
        let two = by_subject("two");
        assert_eq!(two.flags, ["$Label1", "\\Flagged"]);
        assert_eq!(
            two.date,
            ServerDate::Valid(mailsave_core::clock::Timestamp::from_unix_seconds(1_500_000_000).unwrap())
        );
        assert_eq!(mailbox.folder("Projects/2026").messages.len(), 3);
        assert!(!mailbox.folders.iter().any(|folder| folder.name == b"Trash"));
    });

    // Only reading, CREATE and APPEND were sent, and the report says so.
    assert!(report.commands.within_destination_rule);
    let sent: Vec<&str> = report
        .commands
        .sent
        .iter()
        .map(|entry| entry.command.as_str())
        .collect();
    assert!(sent.contains(&"APPEND") && sent.contains(&"CREATE"));
    assert!(
        sent.iter().all(|verb| [
            "LOGIN",
            "LIST",
            "STATUS",
            "EXAMINE",
            "UID FETCH",
            "NOOP",
            "CREATE",
            "APPEND",
            "LOGOUT"
        ]
        .contains(verb)),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_second_restore_adds_nothing() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    let before = h.appends();

    let plan = h.plan().await;
    assert_eq!(plan.estimate.already_restored, 6);
    assert_eq!(plan.estimate.messages_to_add_at_most, 0);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!(report.totals.already_restored, 6);
    assert_eq!(report.totals.added, 0);
    assert_eq!(h.appends(), before, "no APPEND on the second run");
    assert!(report.verification.fully_verified);
    assert!(report.verification.summary.starts_with("Nothing needed adding"));
}

#[tokio::test]
async fn a05_a_partly_populated_destination_keeps_multiplicity_and_is_not_changed() {
    // Two of the three identical messages are already there, one of them
    // read; so is an unrelated message, and one of the inbox's.
    let mut seen_copy = msg("dup");
    seen_copy.flags = vec!["\\Seen".into()];
    let destination = Mailbox {
        folders: vec![
            MemFolder::new("INBOX").with(vec![msg("unrelated"), msg("three")]),
            MemFolder::new("Projects/2026").with(vec![msg("dup"), seen_copy, msg("other")]),
        ],
        ..Mailbox::default()
    };
    let mut h = Harness::new(source_mailbox(), destination.clone()).await;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");

    let projects = folder(&report, "Projects/2026");
    assert_eq!(
        (projects.counts.matched_existing, projects.counts.added),
        (2, 1),
        "MT-3"
    );
    assert_eq!(
        projects.counts.matched_with_different_metadata, 1,
        "the read copy differs and is reported"
    );
    let inbox = folder(&report, "INBOX");
    assert_eq!((inbox.counts.matched_existing, inbox.counts.added), (1, 2));
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("left as they are"))
    );

    // Nothing that was there was changed or removed (MT-5).
    h.destination.edit(|mailbox| {
        for before in &destination.folders {
            let after = mailbox.folder(&String::from_utf8_lossy(&before.name)).clone();
            for (uid, message) in &before.messages {
                let now = after.messages.get(uid).expect("an existing message is still there");
                assert_eq!(
                    (&now.bytes, &now.flags, now.date),
                    (&message.bytes, &message.flags, message.date)
                );
            }
        }
        assert_eq!(
            mailbox.folder("Projects/2026").messages.len(),
            4,
            "three copies and the unrelated one"
        );
        assert_eq!(mailbox.folder("INBOX").messages.len(), 4);
    });

    // A rerun finds every claim again and adds nothing: each destination
    // message is claimed at most once (ID-2).
    let before = h.appends();
    let (_, again) = h.restore().await;
    assert_eq!(again.totals.already_restored, 6);
    assert_eq!(h.appends(), before);
}

#[tokio::test]
async fn a_server_that_rewrites_messages_is_verified_as_equivalent_never_as_exact() {
    let mut destination = empty_destination();
    destination.rewrites = true;
    let mut h = Harness::new(source_mailbox(), destination).await;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.verified_exact, 0);
    assert_eq!(report.totals.verified_equivalent, 6);
    assert_eq!(report.verification.byte_preserving, "no");
    assert_eq!(report.verification.lowest_level, "equivalent");
    assert!(report.verification.summary.contains("equivalent"));
    assert!(report.verification.summary.contains("signature v1"));

    // A rerun recognises the rewritten messages as its own.
    let before = h.appends();
    let (_, again) = h.restore().await;
    assert_eq!((again.totals.already_restored, h.appends()), (6, before));

    // And without MailSave's record, they are matched by signature.
    let fresh = AppDatabase::open(&h.dir.path().join("other-data"), common::clock()).unwrap();
    h.database = fresh;
    let (end, matched) = h.restore().await;
    assert_eq!(end, RunEnd::Completed);
    assert_eq!((matched.totals.matched_existing, matched.totals.added), (6, 0));
    assert_eq!(h.appends(), before);
}

#[tokio::test]
async fn without_appenduid_each_added_message_is_found_again_by_content() {
    let mut destination = empty_destination();
    destination.no_uidplus = true;
    let mut h = Harness::new(source_mailbox(), destination).await;
    h.destination.set_capabilities(&["IMAP4REV1"]);
    let plan = h.plan().await;
    assert!(plan.warnings.iter().any(|warning| warning.code == "no_uidplus"));
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!((report.totals.added, report.totals.verified_exact), (6, 6));
    assert_eq!(report.totals.unresolved, 0);
    // Three identical messages were told apart by where they landed.
    let before = h.appends();
    let (_, again) = h.restore().await;
    assert_eq!((again.totals.already_restored, h.appends()), (6, before));
}

#[tokio::test]
async fn without_appenduid_a_message_that_cannot_be_told_apart_is_left_unresolved() {
    let mut destination = empty_destination();
    destination.no_uidplus = true;
    let mut h = Harness::new(source_mailbox(), destination).await;
    // Another program delivers the same message at the same moment.
    let mut delivered = false;
    h.destination.set_hook(move |call, mailbox| {
        if let Call::Append(name, _) = call
            && name == b"Projects/2026"
            && !delivered
        {
            delivered = true;
            mailbox.folder("Projects/2026").add(msg("dup"));
        }
        Reply::Proceed
    });
    let (end, report) = h.restore().await;
    // JB-3: an unresolved message keeps the job with the person. The
    // rest of the mail was still restored.
    assert_eq!(end, RunEnd::NeedsAttention, "{report:#?}");
    assert_eq!(report.error.as_ref().unwrap().code, "unresolved_messages");
    assert_eq!(report.unresolved.len(), 1);
    assert_eq!(report.unresolved[0].code, "several_candidates");
    assert!(!report.verification.fully_verified);
    assert_eq!(report.totals.unresolved, 1);
    assert_eq!(report.totals.added, 5);
    assert!(report.folders.iter().all(|folder| folder.state == "completed"));
}

#[tokio::test]
async fn a_lost_connection_between_messages_is_replaced_and_nothing_is_repeated() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    // The read-back of the first added message loses the connection once.
    let mut dropped = false;
    h.destination.set_hook(move |call, _| {
        if matches!(call, Call::Body(_)) && !dropped {
            dropped = true;
            return Reply::Fail(ImapError::ConnectionClosed { during: "FETCH" });
        }
        Reply::Proceed
    });
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.verified_exact, 6);
    assert_eq!(h.appends(), 6);
    assert!(report.connection.connections >= 2);
}

#[tokio::test]
async fn a_full_mailbox_ends_the_run_and_a_too_large_message_fails_alone() {
    // Quota: the run stops and needs a person.
    let mut destination = empty_destination();
    destination.quota_bytes = Some(150);
    let mut h = Harness::new(source_mailbox(), destination).await;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::NeedsAttention, "{report:#?}");
    assert_eq!(report.error.as_ref().unwrap().code, "destination_over_quota");
    assert_eq!(report.failures[0].code, "over_quota");
    assert!(
        report.failures[0].reason.contains("Quota exceeded"),
        "the server's words are kept"
    );
    assert!(report.totals.added >= 1 && report.totals.failed == 1);

    // APPENDLIMIT: the message is not even sent, and the rest goes on.
    let mut source = source_mailbox();
    source.folders[0].add(MemMessage::new(&vec![b'x'; 4000], &[]));
    let mut h = Harness::new(source, empty_destination()).await;
    h.destination
        .set_capabilities(&["IMAP4REV1", "UIDPLUS", "APPENDLIMIT=1000"]);
    let plan = h.plan().await;
    assert_eq!((plan.append_limit, plan.estimate.over_limit), (Some(1000), 1));
    assert!(plan.warnings.iter().any(|warning| warning.code == "over_limit"));
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::CompletedWithWarnings);
    assert_eq!((report.totals.added, report.totals.failed), (6, 1));
    assert_eq!(report.failures[0].code, "too_large");
    assert_eq!(h.appends(), 6, "the oversized message was never sent");
}

#[tokio::test]
async fn a23_a_damaged_or_missing_archived_message_is_never_reported_as_restored() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    // Damage one stored message and remove another.
    let object = |text: &str| {
        let hex = ObjectHash::of(&msg(text).bytes).to_hex();
        h.archive_path
            .join("objects")
            .join(&hex[..2])
            .join(format!("{hex}.eml"))
    };
    let objects = [object("one"), object("three")];
    let make_writable = |path: &Path| {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions).unwrap();
    };
    make_writable(&objects[0]);
    std::fs::write(&objects[0], b"not the message any more").unwrap();
    make_writable(objects[1].parent().unwrap());
    std::fs::remove_file(&objects[1]).unwrap();

    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert!(!report.verification.fully_verified);
    assert_eq!(report.totals.failed, 2);
    assert!(
        report
            .failures
            .iter()
            .all(|failure| failure.code == "archive_object_unreadable")
    );
    assert_eq!(report.totals.added + report.totals.failed, 6);
    assert_eq!(report.totals.added, report.totals.verified_exact);
    // What did arrive is exactly what the archive still holds intact.
    let total: usize = ["INBOX", "Projects/2026"].iter().map(|name| h.hashes(name).len()).sum();
    assert_eq!(total as u64, report.totals.added);
}

#[tokio::test]
async fn trash_junk_and_deleted_mail_are_restored_only_when_asked_for() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.policies.include_trash = true;
    h.policies.include_deleted = true;
    let plan = h.plan().await;
    assert!(plan.unselected_folders.is_empty());
    assert!(plan.warnings.iter().any(|warning| warning.code == "deleted_included"));
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(report.totals.added, 8);
    h.destination.edit(|mailbox| {
        assert_eq!(mailbox.folder("Trash").messages.len(), 1);
        // IM-10: the deleted mark is never set at a destination.
        assert!(
            mailbox
                .folder("INBOX")
                .messages
                .values()
                .all(|message| !message.flags.iter().any(|flag| flag == "\\Deleted"))
        );
        assert_eq!(mailbox.folder("INBOX").messages.len(), 4);
    });
}

#[tokio::test]
async fn named_folders_a_new_root_and_explicit_rules_shape_the_plan() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.policies.folders = vec!["Nope".into()];
    assert!(matches!(
        h.try_plan().await,
        Err(RestoreError::FoldersNotFound { names }) if names == ["Nope"]
    ));

    h.policies.folders = vec!["Projects/2026".into()];
    h.policies.root = Some("Restored Mail".into());
    let plan = h.plan().await;
    assert_eq!(plan.folders.len(), 1);
    assert_eq!(plan.folders[0].destination_display_name, "Restored Mail/Projects/2026");
    assert_eq!(plan.unselected_folders.len(), 2);
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.hashes("Restored Mail/Projects/2026").len(), 3);
    assert_eq!(h.hashes("INBOX").len(), 0);
}

#[tokio::test]
async fn a24_a_plan_with_unsettled_mappings_does_not_run_and_an_explicit_rule_settles_it() {
    // Two archived folders that differ only in letter case.
    let mut source = source_mailbox();
    source.folders.push(MemFolder::new("Lists").with(vec![msg("upper")]));
    source.folders.push(MemFolder::new("lists").with(vec![msg("lower")]));
    let mut h = Harness::new(source, empty_destination()).await;
    let plan = h.plan().await;
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].kind, ConflictKind::LookAlike);
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.code == "mapping_needs_decisions")
    );

    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    assert_eq!(report.error.as_ref().unwrap().code, "plan_stale");
    assert!(report.error.as_ref().unwrap().message.contains("need a decision"));
    assert_eq!(h.appends(), 0);
    assert_eq!(
        h.destination.edit(|mailbox| mailbox.folders.len()),
        1,
        "nothing was created"
    );

    h.policies.map = vec![
        ExplicitMap::parse("Lists=Lists").unwrap(),
        ExplicitMap::parse("lists=Lists (lower case)").unwrap(),
    ];
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!(h.hashes("Lists").len(), 1);
    assert_eq!(h.hashes("Lists (lower case)").len(), 1);
}

#[tokio::test]
async fn a_stale_plan_another_account_or_another_archive_is_refused_before_anything_is_sent() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;

    let mut old = plan.clone();
    old.created_at = "2020-01-01T00:00:00Z".into();
    let (end, report) = h.run(&old).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    assert!(report.error.as_ref().unwrap().message.contains("hours old"));

    let mut elsewhere = plan.clone();
    elsewhere.archive_id = mailsave_core::ids::ArchiveId::new_random().to_string();
    let (_, report) = h.run(&elsewhere).await;
    assert!(
        report
            .error
            .as_ref()
            .unwrap()
            .message
            .contains("not the one the plan was made for")
    );

    let original = h.account.clone();
    h.account = account("Someone else", "other.example.test");
    let (_, report) = h.run(&plan).await;
    assert!(
        report
            .error
            .as_ref()
            .unwrap()
            .message
            .contains("destination account changed")
    );
    h.account = original;

    assert_eq!(h.appends(), 0);
    assert!(!h.destination.calls().iter().any(|call| matches!(call, Call::Create(_))));
}

#[tokio::test]
async fn a_mapped_message_that_was_deleted_at_the_destination_is_copied_again() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    let removed = h.destination.edit(|mailbox| {
        let inbox = mailbox.folder("INBOX");
        let uid = *inbox.messages.keys().next().unwrap();
        inbox.messages.remove(&uid);
        uid
    });
    assert!(removed > 0);
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    assert_eq!((report.totals.added, report.totals.already_restored), (1, 5), "MT-7");
    assert_eq!(h.hashes("INBOX"), archived_hashes(&h.archive_path, "INBOX"));
}

#[tokio::test]
async fn a_destination_folder_that_was_replaced_is_compared_by_content_before_any_write() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    h.restore().await;
    let before = h.appends();
    // The folder gets a new UIDVALIDITY: every earlier claim is void.
    h.destination
        .edit(|mailbox| mailbox.folder("INBOX").uid_validity = Some(4242));
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::Completed, "{report:#?}");
    let inbox = folder(&report, "INBOX");
    assert_eq!((inbox.counts.matched_existing, inbox.counts.added), (3, 0), "MT-6");
    assert_eq!(h.appends(), before);
    assert_eq!(folder(&report, "Projects/2026").counts.already_restored, 3);
}

#[tokio::test]
async fn flags_the_destination_does_not_keep_are_reported_and_forbid_fully_verified() {
    let mut destination = empty_destination();
    destination.drops_keywords = true;
    let mut h = Harness::new(source_mailbox(), destination).await;
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert_eq!(report.totals.metadata_not_preserved, 1);
    assert_eq!(report.totals.verified_exact, 6);
    assert!(!report.verification.fully_verified);
    assert!(report.verification.summary.starts_with("Not fully verified"));
}

#[tokio::test]
async fn a_folder_that_cannot_be_used_fails_alone() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    // The server refuses to create the folder.
    h.destination.set_hook(|call, _| match call {
        Call::Create(_) => Reply::Fail(ImapError::CommandRefused {
            verb: "CREATE",
            text: "[NOPERM] no".into(),
        }),
        _ => Reply::Proceed,
    });
    let (end, report) = h.restore().await;
    assert_eq!(end, RunEnd::CompletedWithWarnings, "{report:#?}");
    assert_eq!(folder(&report, "INBOX").state, "completed");
    let projects = folder(&report, "Projects/2026");
    assert_eq!(projects.state, "failed");
    assert!(projects.error.as_ref().unwrap().contains("could not be created"));
    assert!(!report.verification.fully_verified);
    assert_eq!(report.totals.added, 3);

    // A destination folder without UIDVALIDITY cannot be tracked.
    h.destination.clear_hook();
    h.destination
        .edit(|mailbox| mailbox.folder("INBOX").uid_validity = None);
    let before = h.appends();
    let (_, report) = h.restore().await;
    let inbox = folder(&report, "INBOX");
    assert_eq!(inbox.state, "failed");
    assert!(inbox.error.as_ref().unwrap().contains("UIDVALIDITY"));
    assert_eq!(folder(&report, "Projects/2026").counts.added, 3);
    assert_eq!(h.appends(), before + 3);
}

/// An observer that asks for a stop after a number of boundaries.
struct StopAfter {
    stop: StopSignal,
    boundaries: usize,
    after: usize,
    cancel: bool,
    snapshots: Vec<RestoreProgress>,
    finished: bool,
}

impl RestoreObserver for StopAfter {
    fn progress(&mut self, progress: &RestoreProgress) {
        self.snapshots.push(progress.clone());
    }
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
async fn a_pause_or_cancel_takes_effect_between_two_messages_and_a_new_run_finishes_the_work() {
    for cancel in [false, true] {
        let mut h = Harness::new(source_mailbox(), empty_destination()).await;
        let plan = h.plan().await;
        let mut observer = StopAfter {
            stop: h.stop.clone(),
            boundaries: 0,
            after: 3,
            cancel,
            snapshots: Vec::new(),
            finished: false,
        };
        let (end, report, _) = h.run_observed(&plan, &mut observer).await;
        assert_eq!(end, if cancel { RunEnd::Cancelled } else { RunEnd::Paused });
        assert_eq!(
            report.totals.added, 1,
            "the message in hand was finished, the next not started"
        );
        assert_eq!(report.totals.verified_exact, 1);
        assert_eq!(folder(&report, "INBOX").state, "stopped");
        assert_eq!(folder(&report, "Projects/2026").state, "not_reached");
        assert!(!report.verification.fully_verified && !observer.finished);
        let revisions: Vec<u64> = observer.snapshots.iter().map(|snapshot| snapshot.revision).collect();
        assert!(revisions.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(observer.snapshots.last().unwrap().phase, "finishing");

        h.stop = StopSignal::new();
        let (end, report) = h.restore().await;
        assert_eq!(end, RunEnd::Completed);
        assert_eq!((report.totals.already_restored, report.totals.added), (1, 5));
    }
}

#[tokio::test]
async fn a_refused_sign_in_at_the_destination_needs_a_person() {
    let mut h = Harness::new(source_mailbox(), empty_destination()).await;
    let plan = h.plan().await;
    h.destination.set_hook(|call, _| match call {
        Call::Connect => Reply::Refuse(mailsave_core::backup::ConnectProblem {
            class: mailsave_core::backup::FailureClass::Auth,
            code: "authentication_failed".into(),
            message: "The server refused the password.".into(),
            remedy: "Check it.".into(),
        }),
        _ => Reply::Proceed,
    });
    let (end, report) = h.run(&plan).await;
    assert_eq!(end, RunEnd::NeedsAttention);
    assert_eq!(report.error.as_ref().unwrap().code, "authentication_failed");
    assert_eq!(report.folders[0].state, "failed");
    assert_eq!(report.folders[1].state, "not_reached");
    assert_eq!(h.appends(), 0);

    // Planning says the same, as an error.
    let failed = h.try_plan().await.unwrap_err();
    assert!(failed.to_string().contains("refused the password"));
}
