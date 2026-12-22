//! Removing message files from a spool.
//!
//! A direct migration keeps no archive. It still uses the archive format
//! for the mail that is on its way: an app-managed directory, the *spool*,
//! that is filled from the source and emptied as mail is delivered
//! (specification 9.7). This file holds the one thing a spool does that an
//! archive never does: it deletes message files.
//!
//! Nothing here is reachable from outside the crate, and nothing in
//! MailSave calls it on an archive a person chose. The index is left as it
//! is: it still says which messages of the source have been dealt with, so
//! the next run fetches only what is new.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use super::error::{ArchiveError, io_error};
use super::layout::Layout;
use super::lock::WriterLock;
use crate::ids::ObjectHash;

/// How many message files a spool holds, and their size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SpoolSize {
    /// Message files.
    pub(crate) objects: u64,
    /// Their bytes.
    pub(crate) bytes: u64,
}

/// Deletes the message files of `hashes` from the spool at `root`.
/// A file that is not there is not an error: it was removed before.
///
/// The spool's writer lock is held for the duration, so no backup run can
/// be storing into it at the same time.
///
/// # Errors
///
/// [`ArchiveError::Locked`] if something is writing to the spool, or an
/// I/O error. Files removed before the error stay removed, which is safe:
/// each was only named because its message is already delivered.
pub(crate) fn remove_objects(root: &Path, hashes: &HashSet<ObjectHash>) -> Result<SpoolSize, ArchiveError> {
    let layout = Layout::new(root);
    let _lock = WriterLock::acquire(&layout)?;
    let mut removed = SpoolSize::default();
    for hash in hashes {
        let path = layout.object(hash);
        let bytes = match fs::symlink_metadata(&path) {
            Ok(found) if found.is_file() => found.len(),
            // Not a plain file: not ours to delete.
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error("look at", &path)(error)),
        };
        match fs::remove_file(&path) {
            Ok(()) => {
                removed.objects += 1;
                removed.bytes += bytes;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("remove", &path)(error)),
        }
    }
    Ok(removed)
}

/// Counts the message files the spool at `root` holds now. A spool that
/// does not exist yet holds none.
///
/// # Errors
///
/// An I/O error if a directory that exists cannot be read.
pub(crate) fn size(root: &Path) -> Result<SpoolSize, ArchiveError> {
    let objects = Layout::new(root).objects_dir();
    let mut found = SpoolSize::default();
    let shards = match fs::read_dir(&objects) {
        Ok(shards) => shards,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(io_error("read", &objects)(error)),
    };
    for shard in shards {
        let shard = shard.map_err(io_error("read", &objects))?.path();
        let Ok(files) = fs::read_dir(&shard) else {
            // A stray file among the shard directories.
            continue;
        };
        for file in files {
            let file = file.map_err(io_error("read", &shard))?;
            if let Ok(meta) = file.metadata()
                && meta.is_file()
            {
                found.objects += 1;
                found.bytes += meta.len();
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{ArchiveReader, FsArchiveWriter};

    fn hash_of(byte: u8) -> ObjectHash {
        ObjectHash::of(&[byte])
    }

    #[test]
    fn only_the_named_files_are_removed_and_a_missing_one_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("spool.mailarc");
        let writer = FsArchiveWriter::create(&root, Box::new(crate::clock::SystemClock)).unwrap();
        writer.close().unwrap();
        assert_eq!(size(&root).unwrap(), SpoolSize::default());
        assert_eq!(size(&dir.path().join("none.mailarc")).unwrap(), SpoolSize::default());

        let layout = Layout::new(&root);
        for (hash, bytes) in [(hash_of(1), 10), (hash_of(2), 20), (hash_of(3), 30)] {
            fs::create_dir_all(layout.shard_dir(&hash)).unwrap();
            fs::write(layout.object(&hash), vec![0_u8; bytes]).unwrap();
        }
        // A stray file where a shard directory would be is stepped over.
        fs::write(layout.objects_dir().join("stray"), b"x").unwrap();
        assert_eq!(size(&root).unwrap(), SpoolSize { objects: 3, bytes: 60 });

        let named: HashSet<ObjectHash> = [hash_of(1), hash_of(3), hash_of(9)].into_iter().collect();
        let removed = remove_objects(&root, &named).unwrap();
        assert_eq!(removed, SpoolSize { objects: 2, bytes: 40 });
        assert_eq!(size(&root).unwrap(), SpoolSize { objects: 1, bytes: 20 });
        assert!(layout.object(&hash_of(2)).is_file());
        // Again: nothing left to remove.
        assert_eq!(remove_objects(&root, &named).unwrap(), SpoolSize::default());

        // A directory in the place of a message file is left alone.
        let odd = hash_of(4);
        fs::create_dir_all(layout.object(&odd)).unwrap();
        let removed = remove_objects(&root, &[odd].into_iter().collect()).unwrap();
        assert_eq!(removed, SpoolSize::default());
        assert!(layout.object(&odd).is_dir());
    }

    #[test]
    fn nothing_is_removed_while_a_backup_is_writing_to_the_spool() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("spool.mailarc");
        let writer = FsArchiveWriter::create(&root, Box::new(crate::clock::SystemClock)).unwrap();
        assert!(writer.accounts().unwrap().is_empty());
        let layout = Layout::new(&root);
        let hash = hash_of(1);
        fs::create_dir_all(layout.shard_dir(&hash)).unwrap();
        fs::write(layout.object(&hash), b"kept").unwrap();
        let refused = remove_objects(&root, &[hash].into_iter().collect()).unwrap_err();
        assert!(matches!(refused, ArchiveError::Locked { .. }), "{refused}");
        assert!(layout.object(&hash).is_file());
        writer.close().unwrap();
    }
}
