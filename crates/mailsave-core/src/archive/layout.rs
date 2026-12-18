//! Where things live inside an archive directory, and the checks that keep
//! every access inside it.
//!
//! ```text
//! Family.mailarc/
//!   manifest.json
//!   index.sqlite
//!   writer.lock
//!   objects/ab/ab…(64 hex).eml
//!   journal/<run-id>.jsonl
//!   .tmp/
//! ```
//!
//! # No path ever comes from untrusted text
//!
//! Every path this module produces is built from a constant, an
//! [`ObjectHash`] (64 lowercase hex digits by construction) or a [`RunId`]
//! (a UUID by construction). Folder names, subjects, Message-IDs and values
//! read from a manifest or an index are never turned into paths. That is the
//! main defence against path traversal (specification AF-3, AF-9).
//!
//! # Symbolic links and reparse points
//!
//! The second defence is [`inspect`]: before a file or directory inside the
//! archive is used, it is examined without following links, and anything
//! that is not an ordinary file or directory is refused. On Windows the
//! standard library reports symbolic links and junctions as symlinks, so
//! both are refused; other reparse point types (for example cloud-sync
//! placeholders) are not detected and are listed as untested in
//! `docs/ARCHIVE_FORMAT.md`.
//!
//! The check and the later open are two separate system calls. They protect
//! against an archive that was hostile when it was received, which is the
//! threat in the specification. They do not protect against another program
//! swapping files while the archive is in use; nothing in user space can.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::error::{ArchiveError, io_error};
use crate::ids::{ObjectHash, RunId};

/// The format identifier in `manifest.json`. Brand neutral on purpose (N-2).
pub const FORMAT_ID: &str = "mailarc";
/// The newest format version this build reads and writes.
pub const FORMAT_VERSION: u32 = 1;
/// The suffix of an archive directory's name.
pub const DIRECTORY_SUFFIX: &str = ".mailarc";
/// The hash algorithm name in `manifest.json`.
pub const HASH_ALGORITHM: &str = "sha-256";
/// The object path pattern in `manifest.json`.
pub const OBJECT_LAYOUT: &str = "objects/{first2}/{hash}.eml";
/// The manifest's file name.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The index's file name.
pub const INDEX_FILE: &str = "index.sqlite";
/// The single-writer lock's file name.
pub const LOCK_FILE: &str = "writer.lock";
/// The directory of message files.
pub const OBJECTS_DIR: &str = "objects";
/// The directory of per-run journals.
pub const JOURNAL_DIR: &str = "journal";
/// The directory of unfinished writes.
pub const TMP_DIR: &str = ".tmp";
/// The extension of a message file.
pub const OBJECT_EXTENSION: &str = "eml";
/// The extension of a journal file.
pub const JOURNAL_EXTENSION: &str = "jsonl";

/// The path of an object relative to the archive root, with forward slashes:
/// `objects/ab/ab….eml`. This is the form to show in reports and documents.
#[must_use]
pub fn object_relative_path(hash: &ObjectHash) -> String {
    let hex = hash.to_hex();
    format!("{OBJECTS_DIR}/{}/{hex}.{OBJECT_EXTENSION}", &hex[..2])
}

/// The paths of one archive directory.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    root: PathBuf,
}

impl Layout {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn manifest(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE)
    }

    pub(crate) fn index(&self) -> PathBuf {
        self.root.join(INDEX_FILE)
    }

    pub(crate) fn lock(&self) -> PathBuf {
        self.root.join(LOCK_FILE)
    }

    pub(crate) fn objects_dir(&self) -> PathBuf {
        self.root.join(OBJECTS_DIR)
    }

    /// `objects/ab`, the directory for hashes that start with `ab`.
    pub(crate) fn shard_dir(&self, hash: &ObjectHash) -> PathBuf {
        self.objects_dir().join(&hash.to_hex()[..2])
    }

    pub(crate) fn object(&self, hash: &ObjectHash) -> PathBuf {
        self.shard_dir(hash)
            .join(format!("{}.{OBJECT_EXTENSION}", hash.to_hex()))
    }

    pub(crate) fn journal_dir(&self) -> PathBuf {
        self.root.join(JOURNAL_DIR)
    }

    pub(crate) fn journal(&self, run: RunId) -> PathBuf {
        self.journal_dir().join(format!("{run}.{JOURNAL_EXTENSION}"))
    }

    pub(crate) fn tmp_dir(&self) -> PathBuf {
        self.root.join(TMP_DIR)
    }
}

/// What kind of ordinary entry a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Dir,
}

/// Looks at a path without following links.
///
/// Returns `None` if nothing is there.
///
/// # Errors
///
/// [`ArchiveError::UnsafePath`] for a symbolic link, a junction, or anything
/// else that is not an ordinary file or directory (a device, a pipe).
pub(crate) fn inspect(path: &Path) -> Result<Option<EntryKind>, ArchiveError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("examine", path)(error)),
    };
    let file_type = metadata.file_type();
    let unsafe_path = |reason| ArchiveError::UnsafePath {
        path: path.to_path_buf(),
        reason,
    };
    if file_type.is_symlink() {
        Err(unsafe_path("it is a symbolic link or junction"))
    } else if file_type.is_dir() {
        Ok(Some(EntryKind::Dir))
    } else if file_type.is_file() {
        Ok(Some(EntryKind::File))
    } else {
        Err(unsafe_path("it is not an ordinary file or directory"))
    }
}

/// Like [`inspect`], but the entry must be of the given kind if it exists.
pub(crate) fn inspect_as(path: &Path, expected: EntryKind) -> Result<bool, ArchiveError> {
    match inspect(path)? {
        None => Ok(false),
        Some(kind) if kind == expected => Ok(true),
        Some(EntryKind::Dir) => Err(ArchiveError::UnsafePath {
            path: path.to_path_buf(),
            reason: "it is a directory where a file belongs",
        }),
        Some(EntryKind::File) => Err(ArchiveError::UnsafePath {
            path: path.to_path_buf(),
            reason: "it is a file where a directory belongs",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_paths_are_derived_from_the_hash_only() {
        let hash = ObjectHash::of(b"hello");
        let hex = hash.to_hex();
        assert_eq!(object_relative_path(&hash), format!("objects/{}/{hex}.eml", &hex[..2]));
        let layout = Layout::new(Path::new("/a/Family.mailarc"));
        assert_eq!(
            layout.object(&hash),
            Path::new("/a/Family.mailarc/objects")
                .join(&hex[..2])
                .join(format!("{hex}.eml"))
        );
        assert_eq!(layout.root(), Path::new("/a/Family.mailarc"));
        assert_eq!(layout.manifest(), Path::new("/a/Family.mailarc/manifest.json"));
        assert_eq!(layout.index(), Path::new("/a/Family.mailarc/index.sqlite"));
        assert_eq!(layout.lock(), Path::new("/a/Family.mailarc/writer.lock"));
        assert_eq!(layout.tmp_dir(), Path::new("/a/Family.mailarc/.tmp"));
        let run = RunId::parse("123e4567-e89b-42d3-a456-426614174000").unwrap();
        assert_eq!(
            layout.journal(run),
            Path::new("/a/Family.mailarc/journal/123e4567-e89b-42d3-a456-426614174000.jsonl")
        );
    }

    #[test]
    fn inspect_tells_files_from_directories_and_absence() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"x").unwrap();
        assert_eq!(inspect(dir.path()).unwrap(), Some(EntryKind::Dir));
        assert_eq!(inspect(&file).unwrap(), Some(EntryKind::File));
        assert_eq!(inspect(&dir.path().join("missing")).unwrap(), None);
        assert!(inspect_as(&file, EntryKind::File).unwrap());
        assert!(!inspect_as(&dir.path().join("missing"), EntryKind::File).unwrap());
        assert!(matches!(
            inspect_as(&file, EntryKind::Dir),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert!(matches!(
            inspect_as(dir.path(), EntryKind::File),
            Err(ArchiveError::UnsafePath { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_file_is_an_error_not_an_absence() {
        // Unix reports "not a directory" here. Windows reports "not found",
        // which `inspect` rightly treats as absence, so this is Unix only.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"x").unwrap();
        assert!(matches!(inspect(&file.join("child")), Err(ArchiveError::Io { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn inspect_refuses_symlinks_and_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, b"x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(inspect(&link), Err(ArchiveError::UnsafePath { .. })));
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
        assert!(matches!(inspect(&dangling), Err(ArchiveError::UnsafePath { .. })));
        assert!(matches!(
            inspect(Path::new("/dev/null")),
            Err(ArchiveError::UnsafePath { .. })
        ));
    }
}
