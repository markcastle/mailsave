//! Opening an archive directory for reading.
//!
//! [`FsArchiveReader`] is the read-only handle: it takes no lock, changes no
//! file and works on an archive in a newer format, as far as that format
//! still looks like this one (AF-2). It is what restore, verification and
//! export use.
//!
//! The private [`Core`] is the part shared with the writer: the checks made
//! on every open, and the implementation of [`ArchiveReader`].
//!
//! # What "open" checks (AF-9)
//!
//! An archive may come from anywhere: a copy from another machine, a
//! download, a USB stick. Before any of it is used:
//!
//! 1. The directory must exist and contain a regular `manifest.json`.
//! 2. The manifest must be small, valid, and name this format.
//! 3. `objects`, `journal` and `.tmp`, where present, must be real
//!    directories. A symbolic link or junction in their place is refused.
//! 4. `index.sqlite` must be a regular file with the expected schema and the
//!    same archive ID as the manifest (see [`super::index`]).
//!
//! Individual object files are checked when they are read.

use std::fs;
use std::path::Path;

use super::error::ArchiveError;
use super::export::{self, ExportReport};
use super::index::{Index, IndexMode};
use super::layout::{EntryKind, Layout, MANIFEST_FILE, inspect_as};
use super::manifest::Manifest;
use super::model::{
    ArchivedAccount, BackupRunRecord, FolderRecord, FolderTotals, FolderWireName, MessageRecord, RunFolderRecord,
    SourceOccurrence,
};
use super::object_store::ObjectStore;
use super::queries;
use super::repository::ArchiveReader;
use super::verify::{self, VerifyProgress, VerifyReport};
use crate::ids::{AccountId, FolderId, LocalUid, MessageId, ObjectHash, RunId, SourceEpoch, SourceUid};

/// The open pieces of an archive that reading and writing share.
#[derive(Debug)]
pub(crate) struct Core {
    pub(crate) layout: Layout,
    pub(crate) manifest: Manifest,
    pub(crate) index: Index,
    pub(crate) store: ObjectStore,
}

/// Steps 1 and 2 of opening: the directory and its manifest.
pub(crate) fn read_manifest(root: &Path) -> Result<(Layout, Manifest), ArchiveError> {
    let not_an_archive = |reason: &str| ArchiveError::NotAnArchive {
        path: root.to_path_buf(),
        reason: reason.to_owned(),
    };
    // The root itself may be reached through a link: where the user keeps
    // the archive is their choice. Only what is inside must be plain.
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(not_an_archive("it is a file, and an archive is a directory")),
        Err(_) => return Err(not_an_archive("there is no such directory, or it cannot be read")),
    }
    let layout = Layout::new(root);
    if !inspect_as(&layout.manifest(), EntryKind::File)? {
        return Err(not_an_archive(&format!("it has no {MANIFEST_FILE}")));
    }
    let manifest = Manifest::read(&layout.manifest())?;
    Ok((layout, manifest))
}

impl Core {
    /// Steps 3 and 4 of opening.
    pub(crate) fn open(layout: Layout, manifest: Manifest, mode: IndexMode) -> Result<Self, ArchiveError> {
        for dir in [layout.objects_dir(), layout.journal_dir(), layout.tmp_dir()] {
            inspect_as(&dir, EntryKind::Dir)?;
        }
        let index = Index::open(&layout.index(), mode, &manifest)?;
        let store = ObjectStore::new(layout.clone());
        Ok(Self {
            layout,
            manifest,
            index,
            store,
        })
    }
}

impl ArchiveReader for Core {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn accounts(&self) -> Result<Vec<ArchivedAccount>, ArchiveError> {
        queries::accounts(self.index.conn())
    }

    fn folders(&self, account: AccountId) -> Result<Vec<FolderRecord>, ArchiveError> {
        queries::folders(self.index.conn(), account)
    }

    fn folder(&self, folder: FolderId) -> Result<Option<FolderRecord>, ArchiveError> {
        queries::folder(self.index.conn(), folder)
    }

    fn folder_by_wire_name(
        &self,
        account: AccountId,
        wire_name: &FolderWireName,
    ) -> Result<Option<FolderRecord>, ArchiveError> {
        queries::folder_by_wire_name(self.index.conn(), account, wire_name)
    }

    fn messages(
        &self,
        folder: FolderId,
        after: Option<LocalUid>,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, ArchiveError> {
        queries::messages(self.index.conn(), folder, after, limit)
    }

    fn message(&self, folder: FolderId, local_uid: LocalUid) -> Result<Option<MessageRecord>, ArchiveError> {
        queries::message(self.index.conn(), folder, local_uid)
    }

    fn message_by_source(
        &self,
        folder: FolderId,
        source: SourceOccurrence,
    ) -> Result<Option<MessageRecord>, ArchiveError> {
        queries::message_by_source(self.index.conn(), folder, source)
    }

    fn known_source_uids(&self, folder: FolderId, epoch: SourceEpoch) -> Result<Vec<SourceUid>, ArchiveError> {
        queries::known_source_uids(self.index.conn(), folder, epoch)
    }

    fn run_messages(
        &self,
        run: RunId,
        after: Option<MessageId>,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, ArchiveError> {
        queries::run_messages(self.index.conn(), run, after, limit)
    }

    fn folder_totals(&self, folder: FolderId) -> Result<FolderTotals, ArchiveError> {
        queries::folder_totals(self.index.conn(), folder)
    }

    fn object_totals(&self) -> Result<(u64, u64), ArchiveError> {
        queries::object_totals(self.index.conn())
    }

    fn read_object(&self, hash: &ObjectHash, max_bytes: u64) -> Result<Vec<u8>, ArchiveError> {
        self.store.read_verified(hash, max_bytes)
    }

    fn runs(&self) -> Result<Vec<BackupRunRecord>, ArchiveError> {
        queries::runs(self.index.conn())
    }

    fn run_folders(&self, run: RunId) -> Result<Vec<RunFolderRecord>, ArchiveError> {
        queries::run_folders(self.index.conn(), run)
    }
}

/// Implements [`ArchiveReader`], `verify` and `export_eml` for a public
/// handle by forwarding to its `core` field, so the reader and the writer
/// share one implementation without exposing [`Core`].
macro_rules! forward_reading_to_core {
    ($handle:ty) => {
        impl ArchiveReader for $handle {
            fn manifest(&self) -> &Manifest {
                self.core.manifest()
            }
            fn accounts(&self) -> Result<Vec<ArchivedAccount>, ArchiveError> {
                self.core.accounts()
            }
            fn folders(&self, account: AccountId) -> Result<Vec<FolderRecord>, ArchiveError> {
                self.core.folders(account)
            }
            fn folder(&self, folder: FolderId) -> Result<Option<FolderRecord>, ArchiveError> {
                self.core.folder(folder)
            }
            fn folder_by_wire_name(
                &self,
                account: AccountId,
                wire_name: &FolderWireName,
            ) -> Result<Option<FolderRecord>, ArchiveError> {
                self.core.folder_by_wire_name(account, wire_name)
            }
            fn messages(
                &self,
                folder: FolderId,
                after: Option<LocalUid>,
                limit: u32,
            ) -> Result<Vec<MessageRecord>, ArchiveError> {
                self.core.messages(folder, after, limit)
            }
            fn message(&self, folder: FolderId, local_uid: LocalUid) -> Result<Option<MessageRecord>, ArchiveError> {
                self.core.message(folder, local_uid)
            }
            fn message_by_source(
                &self,
                folder: FolderId,
                source: SourceOccurrence,
            ) -> Result<Option<MessageRecord>, ArchiveError> {
                self.core.message_by_source(folder, source)
            }
            fn known_source_uids(&self, folder: FolderId, epoch: SourceEpoch) -> Result<Vec<SourceUid>, ArchiveError> {
                self.core.known_source_uids(folder, epoch)
            }
            fn run_messages(
                &self,
                run: RunId,
                after: Option<MessageId>,
                limit: u32,
            ) -> Result<Vec<MessageRecord>, ArchiveError> {
                self.core.run_messages(run, after, limit)
            }
            fn folder_totals(&self, folder: FolderId) -> Result<FolderTotals, ArchiveError> {
                self.core.folder_totals(folder)
            }
            fn object_totals(&self) -> Result<(u64, u64), ArchiveError> {
                self.core.object_totals()
            }
            fn read_object(&self, hash: &ObjectHash, max_bytes: u64) -> Result<Vec<u8>, ArchiveError> {
                self.core.read_object(hash, max_bytes)
            }
            fn runs(&self) -> Result<Vec<BackupRunRecord>, ArchiveError> {
                self.core.runs()
            }
            fn run_folders(&self, run: RunId) -> Result<Vec<RunFolderRecord>, ArchiveError> {
                self.core.run_folders(run)
            }
        }

        impl $handle {
            /// Checks every object the index refers to against its hash and
            /// looks for objects the index does not know (specification
            /// VF-1, AF-10). Reads every message file once, so it takes time
            /// in proportion to the archive's size; `progress` is called
            /// after each object.
            ///
            /// Nothing is changed, whatever is found.
            ///
            /// # Errors
            ///
            /// Only if the index or the objects directory cannot be read at
            /// all. Problems with individual objects are findings in the
            /// report, not errors.
            pub fn verify(&self, progress: &mut dyn FnMut(VerifyProgress)) -> Result<VerifyReport, ArchiveError> {
                verify::verify(&self.core, progress)
            }

            /// Writes the given occurrences as `.eml` files into `directory`.
            ///
            /// File names are generated from the folder number, local UID
            /// and hash, never from anything in the message, and an existing
            /// file is never overwritten (SE-5). Each message is checked
            /// against its hash; a damaged or missing one is listed as
            /// failed and leaves no file behind.
            ///
            /// # Errors
            ///
            /// Only if `directory` is not an existing directory. Failures of
            /// individual messages are in the report.
            pub fn export_eml(
                &self,
                messages: &[MessageRecord],
                directory: &Path,
            ) -> Result<ExportReport, ArchiveError> {
                export::export_eml(&self.core.store, messages, directory)
            }

            /// The archive's directory.
            #[must_use]
            pub fn root(&self) -> &Path {
                self.core.layout.root()
            }
        }
    };
}
pub(crate) use forward_reading_to_core;

/// A read-only handle on an archive directory.
///
/// Holds no lock and never modifies the archive. It can be used while
/// another process is writing, and it is the only way to open an archive in
/// a newer format version.
#[derive(Debug)]
pub struct FsArchiveReader {
    core: Core,
}

impl FsArchiveReader {
    /// Opens the archive at `root` for reading.
    ///
    /// If [`Manifest::is_newer_format`] is true for the result, tell the
    /// user that the archive was made by a newer version of the app and that
    /// updating is recommended (AF-2).
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::NotAnArchive`] or [`ArchiveError::ManifestInvalid`]
    ///   if the directory is not an archive.
    /// - [`ArchiveError::UnsafePath`] if part of it is a link.
    /// - [`ArchiveError::IndexMissing`], [`ArchiveError::IndexInvalid`],
    ///   [`ArchiveError::ArchiveIdMismatch`] or [`ArchiveError::Index`] if
    ///   the index is unusable. This includes a newer format whose index this
    ///   build cannot read, and an archive that was not closed cleanly on
    ///   media that cannot be written to.
    pub fn open(root: &Path) -> Result<Self, ArchiveError> {
        let (layout, manifest) = read_manifest(root)?;
        Ok(Self {
            core: Core::open(layout, manifest, IndexMode::ReadOnly)?,
        })
    }

    /// Closes the archive. Dropping the handle does the same; this form
    /// reports an error if SQLite could not close the index.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Index`] if the index could not be closed.
    pub fn close(self) -> Result<(), ArchiveError> {
        self.core.index.close()
    }
}

forward_reading_to_core!(FsArchiveReader);
