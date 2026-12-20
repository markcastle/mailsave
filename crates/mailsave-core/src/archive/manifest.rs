//! `manifest.json`: the small file that says "this directory is an archive".
//!
//! It is read first, before anything else in the directory is trusted, and it
//! decides whether this build may touch the archive at all. It is written
//! once, when the archive is created, and never modified.
//!
//! ```json
//! {
//!   "format": "mailarc",
//!   "format_version": 1,
//!   "archive_id": "123e4567-e89b-42d3-a456-426614174000",
//!   "created_at": "2026-12-18T16:01:02Z",
//!   "hash_algorithm": "sha-256",
//!   "object_layout": "objects/{first2}/{hash}.eml"
//! }
//! ```
//!
//! `object_layout` looks like a path template, and a hostile manifest could
//! put `../../` in it. It is therefore never used to build a path: it must
//! equal the one known constant or the archive is refused.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::error::{ArchiveError, io_error};
use super::fsio;
use super::layout::{FORMAT_ID, FORMAT_VERSION, HASH_ALGORITHM, OBJECT_LAYOUT};
use crate::clock::Timestamp;
use crate::ids::ArchiveId;

/// The largest `manifest.json` that will be read. A real one is under 300 bytes.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// The JSON shape, exactly as on disk. Unknown fields are ignored so that a
/// later format revision can add information without breaking this reader.
#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    format: String,
    format_version: u32,
    archive_id: String,
    created_at: String,
    hash_algorithm: String,
    object_layout: String,
}

/// A validated manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Manifest {
    archive_id: ArchiveId,
    created_at: Timestamp,
    format_version: u32,
}

impl Manifest {
    /// The manifest of a new archive in the current format version.
    #[must_use]
    pub fn new(archive_id: ArchiveId, created_at: Timestamp) -> Self {
        Self {
            archive_id,
            created_at,
            format_version: FORMAT_VERSION,
        }
    }

    /// The archive's identity.
    #[must_use]
    pub fn archive_id(&self) -> ArchiveId {
        self.archive_id
    }

    /// When the archive was created.
    #[must_use]
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// The format version the archive was written in.
    #[must_use]
    pub fn format_version(&self) -> u32 {
        self.format_version
    }

    /// True when the archive is in a newer format than this build writes. It
    /// may then be opened read-only at most (AF-2), and the user should be
    /// told to update.
    #[must_use]
    pub fn is_newer_format(&self) -> bool {
        self.format_version > FORMAT_VERSION
    }

    /// The exact bytes written to `manifest.json`.
    #[must_use]
    pub fn to_json(&self) -> String {
        // Written by hand so the field order and layout are fixed and the
        // function cannot fail. Every value is a UUID, a timestamp or a
        // constant, none of which needs JSON escaping.
        format!(
            "{{\n  \"format\": \"{FORMAT_ID}\",\n  \"format_version\": {},\n  \"archive_id\": \"{}\",\n  \
             \"created_at\": \"{}\",\n  \"hash_algorithm\": \"{HASH_ALGORITHM}\",\n  \
             \"object_layout\": \"{OBJECT_LAYOUT}\"\n}}\n",
            self.format_version, self.archive_id, self.created_at
        )
    }

    /// Parses and validates manifest bytes.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ManifestInvalid`] when the bytes are not the expected
    /// JSON, name another format, or (for a version this build knows) use a
    /// hash algorithm or object layout other than the defined ones. A newer
    /// `format_version` is not an error here; see [`Manifest::is_newer_format`].
    pub fn parse(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let invalid = |reason: String| ArchiveError::ManifestInvalid { reason };
        let file: ManifestFile = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
        if file.format != FORMAT_ID {
            return Err(invalid(format!("the format is not \"{FORMAT_ID}\"")));
        }
        if file.format_version == 0 {
            return Err(invalid("format_version 0 does not exist".to_owned()));
        }
        // A newer version may define these two differently, but then this
        // build cannot locate or check objects, so they are held to the known
        // values for every version. A newer archive that changed them is
        // refused as a whole rather than half understood.
        if file.hash_algorithm != HASH_ALGORITHM {
            return Err(invalid(format!("the hash algorithm is not \"{HASH_ALGORITHM}\"")));
        }
        if file.object_layout != OBJECT_LAYOUT {
            return Err(invalid(format!("the object layout is not \"{OBJECT_LAYOUT}\"")));
        }
        let archive_id = ArchiveId::parse(&file.archive_id).map_err(|e| invalid(e.to_string()))?;
        let created_at = Timestamp::parse_rfc3339(&file.created_at).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            archive_id,
            created_at,
            format_version: file.format_version,
        })
    }

    /// Reads and validates `manifest.json` at `path`. The caller has already
    /// checked that the path is an ordinary file.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if it cannot be read, [`ArchiveError::ManifestInvalid`]
    /// if it is larger than [`MAX_MANIFEST_BYTES`] or fails [`Manifest::parse`].
    pub(crate) fn read(path: &Path) -> Result<Self, ArchiveError> {
        let file = File::open(path).map_err(io_error("open", path))?;
        let mut bytes = Vec::new();
        // Read one byte past the limit so that "too large" is detected
        // without trusting the reported file size and without reading it all.
        file.take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error("read", path))?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ArchiveError::ManifestInvalid {
                reason: format!("it is larger than {MAX_MANIFEST_BYTES} bytes"),
            });
        }
        Self::parse(&bytes)
    }

    /// Writes the manifest of a new archive: the whole text goes to `temp`
    /// first and is then given its final name in one step, so another
    /// program never sees a manifest that is half written. An existing
    /// manifest is never replaced.
    ///
    /// `temp` must be on the same volume as `path` and must not exist.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Io`] if either file cannot be written or `path`
    /// already exists.
    pub(crate) fn write_new(&self, temp: &Path, path: &Path) -> Result<(), ArchiveError> {
        let mut file = fsio::create_new_file(temp).map_err(io_error("create", temp))?;
        file.write_all(self.to_json().as_bytes())
            .map_err(io_error("write", temp))?;
        file.sync_all().map_err(io_error("save", temp))?;
        drop(file);
        match fsio::publish_no_overwrite(temp, path).map_err(io_error("create", path))? {
            fsio::Published::Created => Ok(()),
            fsio::Published::AlreadyExists => {
                let _ = std::fs::remove_file(temp);
                Err(io_error("create", path)(std::io::ErrorKind::AlreadyExists.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest::new(
            ArchiveId::parse("123e4567-e89b-42d3-a456-426614174000").unwrap(),
            Timestamp::parse_rfc3339("2026-12-18T16:01:02Z").unwrap(),
        )
    }

    fn json(format: &str, version: &str, hash: &str, layout: &str) -> String {
        format!(
            r#"{{"format":"{format}","format_version":{version},"archive_id":"123e4567-e89b-42d3-a456-426614174000",
            "created_at":"2026-12-18T16:01:02Z","hash_algorithm":"{hash}","object_layout":"{layout}"}}"#
        )
    }

    #[test]
    fn writes_the_documented_json_and_reads_it_back() {
        let manifest = sample();
        let text = manifest.to_json();
        assert!(text.contains("\"format\": \"mailarc\""));
        assert!(text.contains("\"format_version\": 1"));
        assert!(text.contains("\"hash_algorithm\": \"sha-256\""));
        assert!(text.contains("\"object_layout\": \"objects/{first2}/{hash}.eml\""));
        assert!(!text.to_lowercase().contains("mailsave"));
        let parsed = Manifest::parse(text.as_bytes()).unwrap();
        assert_eq!(parsed, manifest);
        assert_eq!(parsed.format_version(), 1);
        assert!(!parsed.is_newer_format());
        assert_eq!(parsed.created_at().to_rfc3339(), "2026-12-18T16:01:02Z");
        assert_eq!(parsed.archive_id().to_string(), "123e4567-e89b-42d3-a456-426614174000");
    }

    #[test]
    fn unknown_fields_are_ignored_and_newer_versions_are_flagged() {
        let text = json("mailarc", "7, \"future_field\": [1,2,3]", HASH_ALGORITHM, OBJECT_LAYOUT);
        let parsed = Manifest::parse(text.as_bytes()).unwrap();
        assert_eq!(parsed.format_version(), 7);
        assert!(parsed.is_newer_format());
    }

    #[test]
    fn rejects_anything_that_is_not_this_format() {
        let cases = [
            json("zip", "1", HASH_ALGORITHM, OBJECT_LAYOUT),
            json("mailarc", "0", HASH_ALGORITHM, OBJECT_LAYOUT),
            json("mailarc", "-1", HASH_ALGORITHM, OBJECT_LAYOUT),
            json("mailarc", "99999999999", HASH_ALGORITHM, OBJECT_LAYOUT),
            json("mailarc", "1", "md5", OBJECT_LAYOUT),
            // A traversal attempt through the layout template.
            json("mailarc", "1", HASH_ALGORITHM, "../../../../tmp/{hash}.eml"),
            json("mailarc", "1", HASH_ALGORITHM, "/etc/{hash}"),
            json("mailarc", "2", HASH_ALGORITHM, "elsewhere/{hash}"),
            "not json".to_owned(),
            "{}".to_owned(),
            json("mailarc", "1", HASH_ALGORITHM, OBJECT_LAYOUT).replace("123e4567", "../../ev"),
            json("mailarc", "1", HASH_ALGORITHM, OBJECT_LAYOUT).replace("2026-12-18T", "yesterday "),
        ];
        for text in cases {
            assert!(
                matches!(
                    Manifest::parse(text.as_bytes()),
                    Err(ArchiveError::ManifestInvalid { .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn file_round_trip_never_overwrites_and_caps_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let temp = dir.path().join("manifest.part");
        sample().write_new(&temp, &path).unwrap();
        assert_eq!(Manifest::read(&path).unwrap(), sample());
        assert!(!temp.exists(), "the temporary name is gone");
        assert!(matches!(sample().write_new(&temp, &path), Err(ArchiveError::Io { .. })));
        assert!(!temp.exists(), "a refused write leaves no clutter");

        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; (MAX_MANIFEST_BYTES + 1) as usize]).unwrap();
        let error = Manifest::read(&big).unwrap_err();
        assert!(error.to_string().contains("larger than"));
        assert!(matches!(
            Manifest::read(&dir.path().join("missing")),
            Err(ArchiveError::Io { .. })
        ));
    }
}
