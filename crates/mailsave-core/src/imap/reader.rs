//! The reading side of a mailbox, as a trait.
//!
//! [`MailboxReader`] is the boundary between MailSave's logic and a mail
//! server (specification AR-3). The transfer engine and its tests depend on
//! this trait, never on the protocol library, so the engine can be tested
//! with an in-memory fake and the library can be replaced without touching
//! it.
//!
//! The trait has only reading operations. Writing to a destination
//! (creating folders, appending messages) will be a second trait in a later
//! milestone, so that code holding a `MailboxReader` cannot change a
//! mailbox even by mistake (interface segregation; specification IM-11).
//!
//! Two helpers built on the trait live here because every user of it needs
//! them: [`scan_folder`] (the batched UID inventory, RL-3) and
//! [`fetch_with_seen_check`] (the check that a server honours `PEEK`, LG-8).

use std::future::Future;

use crate::archive::FolderWireName;
use crate::ids::{SourceEpoch, SourceUid};

use super::capability::Capabilities;
use super::error::{ImapError, MessageProblem};
use super::folders::FolderListing;
use super::inventory::{FetchedMessage, MessageMetadata};
use super::quirk::QuirkReport;

/// What the server said when a folder was opened read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExaminedFolder {
    /// The number of messages (`EXISTS`), or `None` if the server did not
    /// say.
    pub exists: Option<u32>,
    /// The folder's UIDVALIDITY ("epoch"), or `None` if the server did not
    /// send one. Without it UIDs cannot serve as identity across sessions
    /// (IM-3), and the caller must fall back to content identity.
    pub uid_validity: Option<SourceEpoch>,
    /// The UID the next new message will get, if the server said.
    pub uid_next: Option<u32>,
    /// True if the server confirmed the folder is open read-only
    /// (`[READ-ONLY]`). `EXAMINE` is read-only by definition; this records
    /// whether the server also said so.
    pub read_only: bool,
}

/// What `STATUS` reported about a folder without opening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderStatus {
    /// The number of messages.
    pub messages: Option<u32>,
    /// The UID the next new message will get.
    pub uid_next: Option<u32>,
    /// The folder's UIDVALIDITY.
    pub uid_validity: Option<SourceEpoch>,
}

/// Read-only access to one account's mailbox.
///
/// One value is one session. Operations run one at a time. Message-level
/// operations act on the folder most recently opened with
/// [`MailboxReader::examine`].
///
/// # Errors
///
/// Every operation returns [`ImapError`]. Use [`ImapError::scope`] to tell a
/// failure of one message or folder, after which the session is still good,
/// from the loss of the session.
///
/// # Guarantees an implementation must keep
///
/// - It never changes the mailbox: no flag changes, no deletions, and a
///   fetch never marks a message as read (IM-2, IM-11).
/// - Message bytes are returned exactly as the server sent them (IM-9).
/// - Folder names are passed and returned as exact wire bytes (IM-4).
pub trait MailboxReader: Send {
    /// The capabilities the server advertised, as last read.
    fn capabilities(&self) -> &Capabilities;

    /// Lists every folder of the account with its delimiter, attributes,
    /// role and namespace.
    fn list_folders(&mut self) -> impl Future<Output = Result<FolderListing, ImapError>> + Send;

    /// Opens a folder read-only (`EXAMINE`, never `SELECT`) and makes it
    /// the folder that the message operations act on.
    ///
    /// If this fails, no folder is open afterwards.
    fn examine(&mut self, folder: &FolderWireName) -> impl Future<Output = Result<ExaminedFolder, ImapError>> + Send;

    /// Asks for a folder's message count, UIDNEXT and UIDVALIDITY without
    /// opening it (`STATUS`). Useful to notice an unchanged folder cheaply.
    fn folder_status(
        &mut self,
        folder: &FolderWireName,
    ) -> impl Future<Output = Result<FolderStatus, ImapError>> + Send;

    /// The UIDs of all messages in the open folder, ascending.
    fn list_uids(&mut self) -> impl Future<Output = Result<Vec<SourceUid>, ImapError>> + Send;

    /// The metadata of the given messages of the open folder, ascending by
    /// UID.
    ///
    /// Pass a bounded batch (RL-3). A UID the server returns nothing usable
    /// for is simply absent from the result: the message was removed
    /// meanwhile, or its response was unreadable and a quirk says so.
    fn fetch_metadata(
        &mut self,
        uids: &[SourceUid],
    ) -> impl Future<Output = Result<Vec<MessageMetadata>, ImapError>> + Send;

    /// Fetches one message of the open folder with `BODY.PEEK[]`: its exact
    /// bytes and the metadata sent with them.
    ///
    /// A message over the session's size ceiling fails with
    /// [`ImapError::MessageTooLarge`]; it is never truncated (RL-4).
    fn fetch_message(&mut self, uid: SourceUid) -> impl Future<Output = Result<FetchedMessage, ImapError>> + Send;

    /// Sends a `NOOP` so the server does not close an idle session (IM-14).
    fn keepalive(&mut self) -> impl Future<Output = Result<(), ImapError>> + Send;

    /// Returns the quirks recorded since the last call and clears them.
    fn take_quirks(&mut self) -> QuirkReport;
}

/// The inventory of one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderInventory {
    /// One record per message the server described, ascending by UID.
    pub messages: Vec<MessageMetadata>,
    /// UIDs the server listed but then returned no usable metadata for.
    /// Either the message was removed during the scan or its response could
    /// not be read (a quirk says which). They must be reported, not
    /// silently dropped (LG-2).
    pub undescribed: Vec<SourceUid>,
}

/// Takes the inventory of the open folder in bounded batches (RL-3).
///
/// The result holds one record per message, so it grows with the folder.
/// Code that only needs totals, or that works through a very large folder,
/// should loop over [`MailboxReader::list_uids`] in batches itself, as the
/// inventory use case and the backup engine do.
///
/// Lists the UIDs, then asks for metadata `batch_size` messages at a time
/// (a `batch_size` of zero is treated as one). The default batch size is
/// [`SessionOptions::DEFAULT_INVENTORY_BATCH`].
///
/// # Errors
///
/// The first error from the reader. Failures of single messages do not
/// surface as errors here: they end up in
/// [`FolderInventory::undescribed`].
///
/// [`SessionOptions::DEFAULT_INVENTORY_BATCH`]: crate::imap::SessionOptions::DEFAULT_INVENTORY_BATCH
pub async fn scan_folder<R: MailboxReader>(reader: &mut R, batch_size: usize) -> Result<FolderInventory, ImapError> {
    let uids = reader.list_uids().await?;
    let mut messages = Vec::with_capacity(uids.len());
    let mut undescribed = Vec::new();
    for batch in uids.chunks(batch_size.max(1)) {
        let described = reader.fetch_metadata(batch).await?;
        undescribed.extend(
            batch
                .iter()
                .filter(|uid| !described.iter().any(|message| message.uid == **uid)),
        );
        messages.extend(described);
    }
    Ok(FolderInventory { messages, undescribed })
}

/// Whether fetching a message changed its read state (LG-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenCheck {
    /// Whether the message was marked read before the fetch.
    pub seen_before: bool,
    /// Whether it was marked read after the fetch.
    pub seen_after: bool,
}

impl SeenCheck {
    /// True if the server marked the message as read although it was
    /// fetched with `PEEK`. The job must then stop for this account and
    /// report it (LG-8).
    #[must_use]
    pub fn server_ignored_peek(&self) -> bool {
        !self.seen_before && self.seen_after
    }
}

/// Fetches a message and checks whether doing so marked it as read (LG-8).
///
/// Reads the flags, fetches the message, reads the flags again. The
/// specification asks for this on the first message of each source folder.
/// This function only observes; it never changes a flag.
///
/// # Errors
///
/// [`ImapError::MessageUnavailable`] if the message is gone before or after
/// the fetch, and any error of the reader.
pub async fn fetch_with_seen_check<R: MailboxReader>(
    reader: &mut R,
    uid: SourceUid,
) -> Result<(FetchedMessage, SeenCheck), ImapError> {
    let seen_before = is_seen(reader, uid).await?;
    let message = reader.fetch_message(uid).await?;
    let seen_after = is_seen(reader, uid).await?;
    Ok((
        message,
        SeenCheck {
            seen_before,
            seen_after,
        },
    ))
}

async fn is_seen<R: MailboxReader>(reader: &mut R, uid: SourceUid) -> Result<bool, ImapError> {
    let metadata = reader.fetch_metadata(&[uid]).await?;
    metadata
        .first()
        .map(MessageMetadata::is_seen)
        .ok_or(ImapError::MessageUnavailable {
            uid,
            problem: MessageProblem::NotReturned,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Flags;
    use crate::imap::date::ServerDate;

    /// An in-memory reader: what the transfer engine's tests will use. It
    /// also proves the trait can be implemented without the protocol
    /// library.
    #[derive(Default)]
    struct FakeReader {
        capabilities: Capabilities,
        uids: Vec<u32>,
        /// UIDs whose metadata is never returned.
        silent: Vec<u32>,
        /// UIDs that are marked read by a body fetch, as a broken server would.
        seen_after_fetch: bool,
        seen: Vec<u32>,
        batches: Vec<usize>,
    }

    fn uid(n: u32) -> SourceUid {
        SourceUid::new(n).unwrap()
    }

    impl FakeReader {
        fn metadata(&self, uid: SourceUid) -> MessageMetadata {
            let flags = if self.seen.contains(&uid.get()) {
                Flags::new(["\\Seen"]).unwrap()
            } else {
                Flags::empty()
            };
            MessageMetadata {
                uid,
                flags,
                server_date: ServerDate::Missing,
                announced_size: Some(4),
                recovered: false,
            }
        }
    }

    impl MailboxReader for FakeReader {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        async fn list_folders(&mut self) -> Result<FolderListing, ImapError> {
            Ok(FolderListing {
                folders: Vec::new(),
                namespaces: None,
            })
        }

        async fn examine(&mut self, _folder: &FolderWireName) -> Result<ExaminedFolder, ImapError> {
            Ok(ExaminedFolder {
                exists: Some(0),
                uid_validity: None,
                uid_next: None,
                read_only: true,
            })
        }

        async fn folder_status(&mut self, _folder: &FolderWireName) -> Result<FolderStatus, ImapError> {
            Ok(FolderStatus {
                messages: None,
                uid_next: None,
                uid_validity: None,
            })
        }

        async fn list_uids(&mut self) -> Result<Vec<SourceUid>, ImapError> {
            Ok(self.uids.iter().map(|n| uid(*n)).collect())
        }

        async fn fetch_metadata(&mut self, uids: &[SourceUid]) -> Result<Vec<MessageMetadata>, ImapError> {
            self.batches.push(uids.len());
            Ok(uids
                .iter()
                .filter(|uid| self.uids.contains(&uid.get()) && !self.silent.contains(&uid.get()))
                .map(|uid| self.metadata(*uid))
                .collect())
        }

        async fn fetch_message(&mut self, uid: SourceUid) -> Result<FetchedMessage, ImapError> {
            if self.seen_after_fetch {
                self.seen.push(uid.get());
            }
            Ok(FetchedMessage {
                metadata: self.metadata(uid),
                bytes: b"body".to_vec(),
            })
        }

        async fn keepalive(&mut self) -> Result<(), ImapError> {
            Ok(())
        }

        fn take_quirks(&mut self) -> QuirkReport {
            QuirkReport::default()
        }
    }

    #[tokio::test]
    async fn the_scan_asks_in_bounded_batches_and_reports_what_was_not_described() {
        let mut reader = FakeReader {
            uids: (1..=250).collect(),
            silent: vec![7, 201],
            ..Default::default()
        };
        let inventory = scan_folder(&mut reader, 100).await.unwrap();
        assert_eq!(reader.batches, [100, 100, 50]);
        assert_eq!(inventory.messages.len(), 248);
        assert_eq!(inventory.undescribed, [uid(7), uid(201)]);
        assert!(inventory.messages.windows(2).all(|pair| pair[0].uid < pair[1].uid));
    }

    #[tokio::test]
    async fn an_empty_folder_and_a_zero_batch_size_are_handled() {
        let mut empty = FakeReader::default();
        let inventory = scan_folder(&mut empty, 100).await.unwrap();
        assert_eq!(
            inventory,
            FolderInventory {
                messages: Vec::new(),
                undescribed: Vec::new()
            }
        );
        assert!(empty.batches.is_empty());

        let mut reader = FakeReader {
            uids: vec![1, 2, 3],
            ..Default::default()
        };
        scan_folder(&mut reader, 0).await.unwrap();
        assert_eq!(reader.batches, [1, 1, 1]);
    }

    #[tokio::test]
    async fn the_seen_check_reports_a_server_that_ignores_peek() {
        let mut honest = FakeReader {
            uids: vec![5],
            ..Default::default()
        };
        let (message, check) = fetch_with_seen_check(&mut honest, uid(5)).await.unwrap();
        assert_eq!(message.bytes, b"body");
        assert_eq!(
            check,
            SeenCheck {
                seen_before: false,
                seen_after: false
            }
        );
        assert!(!check.server_ignored_peek());

        let mut broken = FakeReader {
            uids: vec![5],
            seen_after_fetch: true,
            ..Default::default()
        };
        let (_, check) = fetch_with_seen_check(&mut broken, uid(5)).await.unwrap();
        assert!(check.server_ignored_peek());

        // A message that was already read stays read: nothing to report.
        let mut already = FakeReader {
            uids: vec![5],
            seen: vec![5],
            seen_after_fetch: true,
            ..Default::default()
        };
        let (_, check) = fetch_with_seen_check(&mut already, uid(5)).await.unwrap();
        assert_eq!(
            check,
            SeenCheck {
                seen_before: true,
                seen_after: true
            }
        );
        assert!(!check.server_ignored_peek());
    }

    #[tokio::test]
    async fn the_seen_check_fails_for_a_message_that_is_gone() {
        let mut reader = FakeReader::default();
        let error = fetch_with_seen_check(&mut reader, uid(5)).await.unwrap_err();
        assert!(matches!(
            error,
            ImapError::MessageUnavailable {
                problem: MessageProblem::NotReturned,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn the_fake_implements_every_operation() {
        let mut reader = FakeReader::default();
        let folder = FolderWireName::new("INBOX").unwrap();
        assert!(reader.capabilities().is_empty());
        assert!(reader.list_folders().await.unwrap().folders.is_empty());
        assert_eq!(reader.examine(&folder).await.unwrap().exists, Some(0));
        assert_eq!(reader.folder_status(&folder).await.unwrap().messages, None);
        reader.keepalive().await.unwrap();
        assert_eq!(reader.take_quirks(), QuirkReport::default());
    }
}
