//! The `mailarc` version 1 archive: a directory of `.eml` files, an index
//! and a journal.
//!
//! An archive is where backed-up mail lives. It is an ordinary directory
//! that can be copied, moved between machines and operating systems, and
//! read without this app: every message is a plain `.eml` file named after
//! the SHA-256 of its bytes, and everything else is a documented SQLite file
//! and JSON lines. `docs/ARCHIVE_FORMAT.md` is the normative description and
//! ships with every release. The format carries no product name.
//!
//! # Map of the module
//!
//! ```text
//!                 FsArchiveWriter ──┐            FsArchiveReader
//!                  (writer.rs)      │             (reader.rs)
//!                       │           └──────┬──────────┘
//!        decides, as a journal Entry       │ reads
//!                       │                  ▼
//!   journal.rs ◄── apply.rs ──► index.rs + schema.rs + queries.rs ──► index.sqlite
//!   (the lines)   (the one       (SQLite)
//!                  place rows
//!                  change)
//!                       ▲
//!   rebuild.rs ─────────┘  replays journals through the same apply.rs
//!
//!   object_store.rs ──► objects/ab/<hash>.eml      verify.rs, export.rs read it
//!   layout.rs  paths and link checks     lock.rs   single writer
//!   manifest.rs  manifest.json           fsio.rs   the platform-specific calls
//!   model.rs   the data types            uidset.rs, fault.rs   small helpers
//! ```
//!
//! # The ideas that hold it together
//!
//! - **Content addressing.** Bytes are stored once per distinct message and
//!   found by hash. Storing is "write a temporary file, sync, give it its
//!   final name", so a file under `objects/` is always complete.
//! - **Occurrences are not content.** The same bytes in two folders, or twice
//!   in one folder, are two rows in the index pointing at one file. Nothing
//!   merges them.
//! - **Local UIDs.** Each occurrence gets a UID in its archived folder that
//!   never changes and is never reused, independent of the source server's
//!   numbering. That is groundwork for serving an archive over IMAP later.
//! - **One write model.** Every change is a journal entry that is applied to
//!   the index and appended to the run's journal in one step. Rebuilding the
//!   index replays the same entries through the same code.
//! - **Absence needs proof.** A message is marked as gone from the source
//!   only by a folder scan that ran to completion. A failed scan cannot mark
//!   anything, by the shape of the type that reports it.
//! - **Untrusted on open.** An archive may come from anywhere. Links are
//!   refused, sizes are capped, every value read is validated, and no path is
//!   ever built from text found in the archive.
//! - **Never silently repair.** Missing and damaged objects are reported and
//!   left alone. Nothing under `objects/` is ever deleted.
//!
//! # Using it
//!
//! ```no_run
//! use mailsave_core::archive::{ArchiveReader, FsArchiveReader, FsArchiveWriter};
//! use mailsave_core::clock::SystemClock;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), mailsave_core::archive::ArchiveError> {
//! let path = Path::new("Family.mailarc");
//! let archive = FsArchiveWriter::create(path, Box::new(SystemClock))?;
//! // ... begin_run, ensure_folder, put_object, record_occurrence ...
//! archive.close()?; // now the directory can be copied as plain files
//!
//! let reader = FsArchiveReader::open(path)?;
//! let report = reader.verify(&mut |_progress| {})?;
//! assert!(report.is_clean());
//! # Ok(())
//! # }
//! ```
//!
//! Everything here is synchronous and free of Tokio. Callers on an async
//! runtime use `spawn_blocking`.

mod apply;
mod error;
mod export;
mod fault;
mod fsio;
mod index;
mod journal;
mod layout;
mod lock;
mod manifest;
mod model;
mod object_store;
mod queries;
mod reader;
mod rebuild;
mod repository;
mod schema;
pub(crate) mod spool;
pub(crate) mod uidset;
mod verify;
mod writer;

#[cfg(test)]
mod crash_tests;
#[cfg(test)]
mod format_doc_tests;

pub use error::ArchiveError;
pub use export::{ExportFailure, ExportReport, ExportedMessage, eml_file_stem};
pub use journal::{JOURNAL_VERSION, MAX_JOURNAL_LINE_BYTES, SkippedLine};
pub use layout::{
    DIRECTORY_SUFFIX, FORMAT_ID, FORMAT_VERSION, HASH_ALGORITHM, INDEX_FILE, JOURNAL_DIR, LOCK_FILE, MANIFEST_FILE,
    OBJECT_LAYOUT, OBJECTS_DIR, TMP_DIR, object_relative_path,
};
pub use manifest::{MAX_MANIFEST_BYTES, Manifest};
pub use model::{
    ArchivedAccount, BackupRunRecord, BackupScope, DateOrigin, FinalRunStatus, Flags, FolderRecord, FolderScanOutcome,
    FolderTotals, FolderWireName, InternalDate, MAX_ACCOUNT_FIELD_BYTES, MAX_FLAG_BYTES, MAX_FLAGS,
    MAX_FOLDER_NAME_BYTES, MAX_MESSAGE_ID_HINT_BYTES, MAX_NOTE_BYTES, MAX_WARNINGS, MessageRecord, NewFolder,
    NewOccurrence, NewRun, ObjectOrigin, Recorded, RunCounts, RunFolderRecord, RunOutcome, RunStatus, ScanStatus,
    SourceOccurrence, SourcePresence, SpecialUse, StoredObject,
};
pub use reader::FsArchiveReader;
pub use rebuild::{RebuildReport, rebuild_index};
pub use repository::{ArchiveReader, ArchiveWriter};
pub use schema::LATEST_SCHEMA_VERSION;
pub use verify::{ObjectFinding, ObjectProblem, VerifyProgress, VerifyReport};
pub use writer::{FsArchiveWriter, OpenReport};
