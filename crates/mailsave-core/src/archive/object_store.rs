//! The content-addressed object store: one `.eml` file per distinct message.
//!
//! A message's bytes are stored once, in a file named after their SHA-256:
//! `objects/ab/ab….eml`. The file holds exactly the bytes that were fetched,
//! nothing added and nothing normalised, so `sha256sum` on the file prints
//! its own name. Files are written once and never modified.
//!
//! # The durable write sequence
//!
//! [`ObjectStore::put`] is steps 1 and 2 of "Durable writes" in the
//! specification:
//!
//! 1. The bytes are streamed into a new file in `.tmp/`, which is inside the
//!    archive and therefore on the same volume, and hashed as they pass.
//! 2. The temporary file is flushed and synced. Only now is its content safe.
//! 3. If an object with that hash already exists, the existing file is read
//!    back and checked against its name before it is trusted. A good one is
//!    reused and the temporary file is removed. A bad one is an error: the
//!    store never overwrites or repairs an object by itself (AF-10).
//! 4. Otherwise the temporary file is given its final name by an atomic
//!    operation that cannot replace an existing file, and the directory is
//!    synced so the new name survives a power cut.
//!
//! Stopping at any point leaves either a stray file in `.tmp/` (harmless,
//! reported when the archive is opened) or a complete, correct object that no
//! index row refers to yet (an orphan, which the next attempt adopts). There
//! is no state in which a file under `objects/` has partial content, because
//! a file only gets a name there after it is complete and synced.
//!
//! Nothing in this module deletes anything under `objects/`.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::error::{ArchiveError, io_error};
use super::fault::{FaultPoint, Faults};
use super::fsio::{self, Published};
use super::layout::{EntryKind, Layout, OBJECT_EXTENSION, inspect, inspect_as};
use crate::ids::ObjectHash;

/// Size of the copy buffer. Large enough to keep system calls rare, small
/// enough that many concurrent readers stay cheap.
const BUFFER_BYTES: usize = 64 * 1024;

/// What [`ObjectStore::put`] found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PutResult {
    pub(crate) hash: ObjectHash,
    pub(crate) byte_length: u64,
    /// True if a valid object with this hash was already on disk.
    pub(crate) existed: bool,
}

/// The state of one object on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ObjectState {
    /// Present, and its bytes hash to its name.
    Intact { byte_length: u64 },
    /// No file with that name.
    Missing,
    /// Present, but wrong. The text says how.
    Corrupt { detail: String },
}

/// Everything found under `objects/`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ObjectListing {
    /// Files with a well-formed object name, sorted.
    pub(crate) hashes: Vec<ObjectHash>,
    /// Anything else, as paths relative to the archive root, sorted. These
    /// are reported and never touched.
    pub(crate) foreign: Vec<String>,
}

/// The object store of one archive directory.
#[derive(Debug, Clone)]
pub(crate) struct ObjectStore {
    layout: Layout,
}

impl ObjectStore {
    pub(crate) fn new(layout: Layout) -> Self {
        Self { layout }
    }

    /// Stores the bytes from `reader` durably and returns their hash.
    ///
    /// See the module documentation for the sequence. On return, the object
    /// file exists under its final name with exactly these bytes and has been
    /// synced.
    ///
    /// # Errors
    ///
    /// - [`ArchiveError::Io`] for read, write or sync failures. The temporary
    ///   file is removed when the failure is an ordinary error.
    /// - [`ArchiveError::ObjectCorrupt`] if a file with this hash exists but
    ///   its content does not match. It is left as it is.
    /// - [`ArchiveError::UnsafePath`] if part of the object's path is a link.
    pub(crate) fn put(&self, reader: &mut dyn Read, faults: &Faults) -> Result<PutResult, ArchiveError> {
        let tmp_dir = self.layout.tmp_dir();
        ensure_dir(&tmp_dir, self.layout.root())?;
        // A random name: two writes of the same message must not collide, and
        // the name must not depend on anything the server sent.
        let temp = tmp_dir.join(format!("{}.part", Uuid::new_v4().as_simple()));
        let written = write_temp(&temp, reader).and_then(|(hash, byte_length)| {
            // A simulated crash returns from here without removing the
            // temporary file, exactly as a real one would leave it.
            faults.check(FaultPoint::AfterTempWrite)?;
            Ok((hash, byte_length))
        });
        let (hash, byte_length) = match written {
            Ok(result) => result,
            #[cfg(test)]
            Err(fault @ ArchiveError::InjectedFault) => return Err(fault),
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        let existed = match self.publish(&temp, &hash) {
            Ok(existed) => existed,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        faults.check(FaultPoint::AfterPublish)?;
        Ok(PutResult {
            hash,
            byte_length,
            existed,
        })
    }

    /// Moves a finished temporary file to its final name, or validates and
    /// keeps the object that is already there. Returns whether one existed.
    fn publish(&self, temp: &Path, hash: &ObjectHash) -> Result<bool, ArchiveError> {
        let objects = self.layout.objects_dir();
        ensure_dir(&objects, self.layout.root())?;
        let shard = self.layout.shard_dir(hash);
        ensure_dir(&shard, &objects)?;
        let dest = self.layout.object(hash);

        if inspect_as(&dest, EntryKind::File)? {
            return self.reuse_existing(temp, hash);
        }
        match fsio::publish_no_overwrite(temp, &dest).map_err(io_error("store the message as", &dest))? {
            Published::Created => {
                // The file's content was synced before it was named; this
                // makes the name itself durable.
                fsio::sync_dir(&shard).map_err(io_error("save the directory", &shard))?;
                Ok(false)
            }
            // The name appeared between the check above and the publish.
            // Treat it like any other existing object.
            Published::AlreadyExists => self.reuse_existing(temp, hash),
        }
    }

    fn reuse_existing(&self, temp: &Path, hash: &ObjectHash) -> Result<bool, ArchiveError> {
        // "An existing object with that hash is validated before reuse."
        // Trusting the name alone would let one damaged file silently stand
        // in for every later copy of the same message.
        match self.check(hash)? {
            ObjectState::Intact { .. } => {
                let _ = fs::remove_file(temp);
                Ok(true)
            }
            ObjectState::Corrupt { detail } => Err(ArchiveError::ObjectCorrupt { hash: *hash, detail }),
            ObjectState::Missing => Err(ArchiveError::ObjectMissing { hash: *hash }),
        }
    }

    /// Opens an object's file after checking that neither it nor its
    /// directory is a link. Returns `None` if there is no such file.
    fn open(&self, hash: &ObjectHash) -> Result<Option<File>, ArchiveError> {
        if !inspect_as(&self.layout.objects_dir(), EntryKind::Dir)?
            || !inspect_as(&self.layout.shard_dir(hash), EntryKind::Dir)?
        {
            return Ok(None);
        }
        let path = self.layout.object(hash);
        if !inspect_as(&path, EntryKind::File)? {
            return Ok(None);
        }
        File::open(&path).map(Some).map_err(io_error("open", &path))
    }

    /// The size of an object's file, or `None` if it does not exist. Does not
    /// read the content.
    pub(crate) fn byte_length(&self, hash: &ObjectHash) -> Result<Option<u64>, ArchiveError> {
        let path = self.layout.object(hash);
        match self.open(hash)? {
            Some(file) => Ok(Some(file.metadata().map_err(io_error("examine", &path))?.len())),
            None => Ok(None),
        }
    }

    /// Reads an object back and compares its hash with its name.
    ///
    /// A missing or damaged object is a normal answer here, not an error.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if the file exists but cannot be read, and
    /// [`ArchiveError::UnsafePath`] if its path goes through a link.
    pub(crate) fn check(&self, hash: &ObjectHash) -> Result<ObjectState, ArchiveError> {
        let Some(mut file) = self.open(hash)? else {
            return Ok(ObjectState::Missing);
        };
        let path = self.layout.object(hash);
        let (actual, byte_length) = hash_stream(&mut file, &mut io::sink()).map_err(io_error("read", &path))?;
        Ok(if actual == *hash {
            ObjectState::Intact { byte_length }
        } else {
            ObjectState::Corrupt {
                detail: format!("its {byte_length} bytes hash to {actual}"),
            }
        })
    }

    /// Copies an object to `out`, checking its hash on the way.
    ///
    /// The hash is only known at the end, so bytes reach `out` before they
    /// are verified. A caller that gets an error must discard what was
    /// written. Returns the number of bytes copied.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ObjectMissing`], [`ArchiveError::ObjectCorrupt`], or
    /// [`ArchiveError::Io`] for a failed read or write.
    pub(crate) fn copy_verified(&self, hash: &ObjectHash, out: &mut dyn Write) -> Result<u64, ArchiveError> {
        let mut file = self.open(hash)?.ok_or(ArchiveError::ObjectMissing { hash: *hash })?;
        let path = self.layout.object(hash);
        let (actual, byte_length) = hash_stream(&mut file, out).map_err(io_error("copy", &path))?;
        if actual == *hash {
            Ok(byte_length)
        } else {
            Err(ArchiveError::ObjectCorrupt {
                hash: *hash,
                detail: format!("its {byte_length} bytes hash to {actual}"),
            })
        }
    }

    /// Reads a whole object into memory and returns it only if it is intact.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ObjectTooLarge`] if the file is over `max_bytes`
    /// (checked before reading), otherwise as [`ObjectStore::copy_verified`].
    pub(crate) fn read_verified(&self, hash: &ObjectHash, max_bytes: u64) -> Result<Vec<u8>, ArchiveError> {
        let byte_length = self
            .byte_length(hash)?
            .ok_or(ArchiveError::ObjectMissing { hash: *hash })?;
        if byte_length > max_bytes {
            return Err(ArchiveError::ObjectTooLarge {
                hash: *hash,
                byte_length,
                limit: max_bytes,
            });
        }
        let mut bytes = Vec::with_capacity(usize::try_from(byte_length).unwrap_or(0));
        self.copy_verified(hash, &mut bytes)?;
        Ok(bytes)
    }

    /// Lists everything under `objects/` without reading file contents.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if a directory cannot be listed, and
    /// [`ArchiveError::UnsafePath`] if `objects` itself is a link.
    pub(crate) fn list(&self) -> Result<ObjectListing, ArchiveError> {
        let mut listing = ObjectListing::default();
        let objects = self.layout.objects_dir();
        if !inspect_as(&objects, EntryKind::Dir)? {
            return Ok(listing);
        }
        for shard_name in entry_names(&objects)? {
            let shard = objects.join(&shard_name);
            let relative = format!("objects/{shard_name}");
            let is_shard = shard_name.len() == 2 && crate::hex::decode(&shard_name).is_some();
            // A link in place of a shard directory is recorded, not followed.
            if !is_shard || !matches!(inspect(&shard), Ok(Some(EntryKind::Dir))) {
                listing.foreign.push(relative);
                continue;
            }
            for file_name in entry_names(&shard)? {
                let hash = file_name
                    .strip_suffix(&format!(".{OBJECT_EXTENSION}"))
                    .and_then(|stem| ObjectHash::parse(stem).ok())
                    .filter(|_| file_name.starts_with(&shard_name));
                match hash {
                    Some(hash) if matches!(inspect(&shard.join(&file_name)), Ok(Some(EntryKind::File))) => {
                        listing.hashes.push(hash);
                    }
                    _ => listing.foreign.push(format!("{relative}/{file_name}")),
                }
            }
        }
        listing.hashes.sort_unstable();
        listing.foreign.sort_unstable();
        Ok(listing)
    }
}

/// Creates a directory if it is missing, refusing a link in its place, and
/// syncs the parent when it had to be created.
fn ensure_dir(dir: &Path, parent: &Path) -> Result<(), ArchiveError> {
    if inspect_as(dir, EntryKind::Dir)? {
        return Ok(());
    }
    fsio::create_private_dir(dir).map_err(io_error("create the directory", dir))?;
    fsio::sync_dir(parent).map_err(io_error("save the directory", parent))
}

/// Streams `reader` into a new file at `temp`, hashing as it goes, then
/// flushes and syncs the file.
fn write_temp(temp: &Path, reader: &mut dyn Read) -> Result<(ObjectHash, u64), ArchiveError> {
    let mut file = fsio::create_new_file(temp).map_err(io_error("create the temporary file", temp))?;
    let result = hash_stream(reader, &mut file).map_err(io_error("write the message to", temp))?;
    // `sync_all` rather than `sync_data`: the file's length is metadata, and
    // a file that comes back shorter after a power cut would be corrupt.
    file.sync_all().map_err(io_error("save", temp))?;
    Ok(result)
}

/// Copies everything from `reader` to `out` and returns the SHA-256 and
/// length of what passed through.
fn hash_stream(reader: &mut dyn Read, out: &mut dyn Write) -> io::Result<(ObjectHash, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
        total += read as u64;
    }
    out.flush()?;
    Ok((ObjectHash::from_bytes(hasher.finalize().into()), total))
}

/// The names in a directory, sorted. Names that are not valid Unicode are
/// shown with replacement characters; they can only ever be "foreign" files.
fn entry_names(dir: &Path) -> Result<Vec<String>, ArchiveError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error("list", dir))? {
        let entry = entry.map_err(io_error("list", dir))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort_unstable();
    Ok(names)
}

/// Counts the files left in `.tmp/` by writes that never finished.
pub(crate) fn count_leftover_temp_files(layout: &Layout) -> Result<u64, ArchiveError> {
    let tmp = layout.tmp_dir();
    if !inspect_as(&tmp, EntryKind::Dir)? {
        return Ok(0);
    }
    Ok(entry_names(&tmp)?.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ObjectStore, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        (dir, ObjectStore::new(layout.clone()), layout)
    }

    fn put(store: &ObjectStore, bytes: &[u8]) -> PutResult {
        store.put(&mut &bytes[..], &Faults::default()).unwrap()
    }

    #[test]
    fn stores_opaque_bytes_exactly_under_their_hash() {
        let (_dir, store, layout) = store();
        // NUL, bare LF, bare CR, invalid UTF-8 and no final newline.
        let message = b"Subject: x\n\0\r\xff\xfe body without newline";
        let result = put(&store, message);
        assert_eq!(result.hash, ObjectHash::of(message));
        assert_eq!(result.byte_length, message.len() as u64);
        assert!(!result.existed);
        assert_eq!(fs::read(layout.object(&result.hash)).unwrap(), message);
        assert_eq!(
            store.check(&result.hash).unwrap(),
            ObjectState::Intact {
                byte_length: message.len() as u64
            }
        );
        assert_eq!(store.read_verified(&result.hash, 1024).unwrap(), message);
        assert_eq!(store.byte_length(&result.hash).unwrap(), Some(message.len() as u64));
        // Nothing is left behind in .tmp.
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);
    }

    #[test]
    fn empty_and_multi_buffer_messages_round_trip() {
        let (_dir, store, _layout) = store();
        let empty = put(&store, b"");
        assert_eq!(empty.byte_length, 0);
        assert_eq!(store.read_verified(&empty.hash, 0).unwrap(), b"");

        let big: Vec<u8> = (0..BUFFER_BYTES * 3 + 17).map(|i| (i % 251) as u8).collect();
        let result = put(&store, &big);
        assert_eq!(result.hash, ObjectHash::of(&big));
        assert_eq!(store.read_verified(&result.hash, u64::MAX).unwrap(), big);
    }

    #[test]
    fn a_second_put_validates_and_reuses_the_existing_object() {
        let (_dir, store, layout) = store();
        let first = put(&store, b"same");
        let second = put(&store, b"same");
        assert_eq!(first.hash, second.hash);
        assert!(second.existed);
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);
        assert_eq!(store.list().unwrap().hashes, vec![first.hash]);
    }

    #[test]
    fn a_corrupt_existing_object_is_reported_and_never_replaced() {
        let (_dir, store, layout) = store();
        let result = put(&store, b"good bytes");
        let path = layout.object(&result.hash);
        fs::write(&path, b"bad bytes!").unwrap();

        let error = store.put(&mut &b"good bytes"[..], &Faults::default()).unwrap_err();
        assert!(matches!(error, ArchiveError::ObjectCorrupt { hash, .. } if hash == result.hash));
        assert_eq!(fs::read(&path).unwrap(), b"bad bytes!");
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);

        assert!(matches!(
            store.check(&result.hash).unwrap(),
            ObjectState::Corrupt { .. }
        ));
        assert!(matches!(
            store.read_verified(&result.hash, 1024),
            Err(ArchiveError::ObjectCorrupt { .. })
        ));
        let mut out = Vec::new();
        assert!(matches!(
            store.copy_verified(&result.hash, &mut out),
            Err(ArchiveError::ObjectCorrupt { .. })
        ));
    }

    #[test]
    fn missing_and_oversize_objects_are_distinct_errors() {
        let (_dir, store, _layout) = store();
        let absent = ObjectHash::of(b"never stored");
        assert_eq!(store.check(&absent).unwrap(), ObjectState::Missing);
        assert_eq!(store.byte_length(&absent).unwrap(), None);
        assert!(matches!(
            store.read_verified(&absent, 10),
            Err(ArchiveError::ObjectMissing { .. })
        ));
        assert!(matches!(
            store.copy_verified(&absent, &mut Vec::new()),
            Err(ArchiveError::ObjectMissing { .. })
        ));

        let result = put(&store, b"twelve bytes");
        assert!(matches!(
            store.read_verified(&result.hash, 11),
            Err(ArchiveError::ObjectTooLarge {
                byte_length: 12,
                limit: 11,
                ..
            })
        ));
        // Same shard directory exists now, file still missing.
        assert_eq!(store.check(&absent).unwrap(), ObjectState::Missing);
    }

    #[test]
    fn listing_separates_objects_from_foreign_files() {
        let (_dir, store, layout) = store();
        assert_eq!(store.list().unwrap(), ObjectListing::default());
        let a = put(&store, b"a");
        let b = put(&store, b"b");
        let objects = layout.objects_dir();
        fs::write(objects.join("README.txt"), b"x").unwrap();
        fs::create_dir(objects.join("zz")).unwrap();
        let shard = layout.shard_dir(&a.hash);
        fs::write(shard.join("notes.txt"), b"x").unwrap();
        // A well-formed name in the wrong shard directory is foreign too.
        let wrong_shard = objects.join(if a.hash.to_hex().starts_with("00") { "01" } else { "00" });
        fs::create_dir_all(&wrong_shard).unwrap();
        fs::write(wrong_shard.join(format!("{}.eml", a.hash)), b"a").unwrap();

        let listing = store.list().unwrap();
        let mut expected = vec![a.hash, b.hash];
        expected.sort_unstable();
        assert_eq!(listing.hashes, expected);
        assert_eq!(listing.foreign.len(), 4);
        assert!(listing.foreign.contains(&"objects/README.txt".to_owned()));
        assert!(listing.foreign.contains(&"objects/zz".to_owned()));
        assert!(listing.foreign.iter().any(|f| f.ends_with("/notes.txt")));
    }

    #[test]
    fn a_failing_reader_leaves_no_object_and_no_temp_file() {
        struct Failing(u8);
        impl Read for Failing {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => Err(io::Error::from(io::ErrorKind::Interrupted)),
                    2 => {
                        buf[..4].copy_from_slice(b"part");
                        Ok(4)
                    }
                    _ => Err(io::Error::other("connection lost")),
                }
            }
        }
        let (_dir, store, layout) = store();
        let error = store.put(&mut Failing(0), &Faults::default()).unwrap_err();
        assert!(matches!(error, ArchiveError::Io { .. }));
        assert!(error.to_string().contains("connection lost"));
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);
        assert_eq!(store.list().unwrap(), ObjectListing::default());
    }

    #[test]
    fn a_crash_after_the_temp_write_leaves_only_a_temp_file() {
        let (_dir, store, layout) = store();
        let faults = Faults::default();
        faults.arm(FaultPoint::AfterTempWrite);
        assert!(matches!(
            store.put(&mut &b"m"[..], &faults),
            Err(ArchiveError::InjectedFault)
        ));
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 1);
        assert_eq!(store.list().unwrap(), ObjectListing::default());
        // The retry succeeds and does not disturb the leftover.
        let result = store.put(&mut &b"m"[..], &faults).unwrap();
        assert!(!result.existed);
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 1);
    }

    #[test]
    fn a_crash_after_publish_leaves_a_complete_object_that_is_reused() {
        let (_dir, store, layout) = store();
        let faults = Faults::default();
        faults.arm(FaultPoint::AfterPublish);
        assert!(matches!(
            store.put(&mut &b"m"[..], &faults),
            Err(ArchiveError::InjectedFault)
        ));
        let hash = ObjectHash::of(b"m");
        assert_eq!(store.check(&hash).unwrap(), ObjectState::Intact { byte_length: 1 });
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);
        assert!(store.put(&mut &b"m"[..], &faults).unwrap().existed);
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_the_store_are_refused_not_followed() {
        use std::os::unix::fs::symlink;
        let (dir, store, layout) = store();
        let outside = dir.path().join("outside.eml");
        fs::write(&outside, b"secret").unwrap();
        let hash = ObjectHash::of(b"secret");

        // The object file itself is a link to a file with the right content.
        fs::create_dir_all(layout.shard_dir(&hash)).unwrap();
        symlink(&outside, layout.object(&hash)).unwrap();
        assert!(matches!(store.check(&hash), Err(ArchiveError::UnsafePath { .. })));
        assert!(matches!(
            store.read_verified(&hash, 100),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert!(matches!(
            store.put(&mut &b"secret"[..], &Faults::default()),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert_eq!(count_leftover_temp_files(&layout).unwrap(), 0);
        let listing = store.list().unwrap();
        assert!(listing.hashes.is_empty());
        assert_eq!(listing.foreign.len(), 1);

        // A shard directory that is a link.
        let other = ObjectHash::of(b"other");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        if other.to_hex()[..2] != hash.to_hex()[..2] {
            symlink(&elsewhere, layout.shard_dir(&other)).unwrap();
            assert!(matches!(
                store.put(&mut &b"other"[..], &Faults::default()),
                Err(ArchiveError::UnsafePath { .. })
            ));
            assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
            assert!(store.list().unwrap().foreign.len() == 2);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_objects_directory_is_refused() {
        use std::os::unix::fs::symlink;
        let (dir, store, layout) = store();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, layout.objects_dir()).unwrap();
        assert!(matches!(store.list(), Err(ArchiveError::UnsafePath { .. })));
        assert!(matches!(
            store.put(&mut &b"x"[..], &Faults::default()),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert!(matches!(
            store.check(&ObjectHash::of(b"x")),
            Err(ArchiveError::UnsafePath { .. })
        ));
        assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
    }
}
