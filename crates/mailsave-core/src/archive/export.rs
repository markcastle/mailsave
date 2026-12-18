//! Exporting stored messages as `.eml` files.
//!
//! Export copies message bytes out of the archive into a folder the user
//! chose. Three rules from the specification shape it (SE-5, section 12):
//!
//! - **Generated names.** A file is called
//!   `folder0003-uid0000000042-0123456789abcdef.eml`: folder number, local
//!   UID, start of the hash. Nothing from the message (subject, sender,
//!   Message-ID) or from the folder's name goes into a path, so a hostile
//!   message cannot choose where it is written.
//! - **Never overwrite.** Files are created with "create new" semantics. If
//!   the name is taken, `-2`, `-3` and so on are tried.
//! - **Only intact messages.** Bytes are checked against their hash while
//!   they are copied. If the check fails the partial file is removed and the
//!   message is reported as failed; a damaged message is never exported as if
//!   it were good (acceptance test A23).
//!
//! Export opens nothing and runs nothing.

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use super::error::{ArchiveError, io_error};
use super::fsio;
use super::model::MessageRecord;
use super::object_store::ObjectStore;
use crate::ids::{FolderId, LocalUid, ObjectHash};

/// How many alternative names are tried when a file name is already taken.
const MAX_NAME_ATTEMPTS: u32 = 1000;

/// A message that was written to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedMessage {
    /// The folder of the occurrence.
    pub folder_id: FolderId,
    /// The local UID of the occurrence.
    pub local_uid: LocalUid,
    /// The file that was created.
    pub path: PathBuf,
}

/// A message that could not be exported.
#[derive(Debug)]
pub struct ExportFailure {
    /// The folder of the occurrence.
    pub folder_id: FolderId,
    /// The local UID of the occurrence.
    pub local_uid: LocalUid,
    /// The object that could not be read or written.
    pub object_hash: ObjectHash,
    /// Why. No file was left behind for this message.
    pub error: ArchiveError,
}

/// The result of an export.
#[derive(Debug, Default)]
pub struct ExportReport {
    /// Messages written, in the order given.
    pub exported: Vec<ExportedMessage>,
    /// Messages not written, in the order given.
    pub failed: Vec<ExportFailure>,
}

/// The generated file name for an occurrence, without any numeric suffix.
#[must_use]
pub fn eml_file_stem(message: &MessageRecord) -> String {
    let hash = message.object_hash.to_hex();
    format!(
        "folder{:04}-uid{:010}-{}",
        message.folder_id.get(),
        message.local_uid.get(),
        &hash[..16]
    )
}

/// See [`super::FsArchiveReader::export_eml`].
pub(crate) fn export_eml(
    store: &ObjectStore,
    messages: &[MessageRecord],
    directory: &Path,
) -> Result<ExportReport, ArchiveError> {
    let metadata = fs::metadata(directory).map_err(io_error("open the export folder", directory))?;
    if !metadata.is_dir() {
        let not_a_directory = io::Error::new(io::ErrorKind::NotADirectory, "it is not a folder");
        return Err(io_error("open the export folder", directory)(not_a_directory));
    }
    let mut report = ExportReport::default();
    for message in messages {
        match export_one(store, message, directory) {
            Ok(path) => {
                report.exported.push(ExportedMessage {
                    folder_id: message.folder_id,
                    local_uid: message.local_uid,
                    path,
                });
            }
            Err(error) => report.failed.push(ExportFailure {
                folder_id: message.folder_id,
                local_uid: message.local_uid,
                object_hash: message.object_hash,
                error,
            }),
        }
    }
    Ok(report)
}

fn export_one(store: &ObjectStore, message: &MessageRecord, directory: &Path) -> Result<PathBuf, ArchiveError> {
    let stem = eml_file_stem(message);
    let (path, file) = create_unused(directory, &stem)?;
    let mut out = BufWriter::new(file);
    let copied = store
        .copy_verified(&message.object_hash, &mut out)
        .and_then(|_| out.flush().map_err(io_error("write", &path)))
        .and_then(|()| out.get_ref().sync_all().map_err(io_error("save", &path)));
    match copied {
        Ok(()) => Ok(path),
        Err(error) => {
            // The file was created by this call a moment ago and holds
            // unverified or partial bytes. Removing it is not "deleting user
            // data"; leaving it would be exporting a damaged message.
            drop(out);
            let _ = fs::remove_file(&path);
            Err(error)
        }
    }
}

/// Creates a new file named after `stem`, adding `-2`, `-3`, ... until a
/// free name is found. Never opens an existing file.
fn create_unused(directory: &Path, stem: &str) -> Result<(PathBuf, fs::File), ArchiveError> {
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 1 {
            format!("{stem}.eml")
        } else {
            format!("{stem}-{attempt}.eml")
        };
        let path = directory.join(name);
        match fsio::create_new_file(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("create", &path)(error)),
        }
    }
    Err(ArchiveError::ExportNameExhausted {
        name: format!("{stem}.eml"),
    })
}
