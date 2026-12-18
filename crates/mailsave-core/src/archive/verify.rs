//! Verifying an archive: does every stored message still match its hash?
//!
//! An archive is always verified at the strongest level, byte for byte
//! (specification VF-1). Verification reads every object file the index
//! refers to and compares its SHA-256 with its name, then lists the files
//! under `objects/` that the index does not refer to.
//!
//! The three things that can be wrong with objects are reported separately
//! (AF-10, acceptance test A23), because the remedy differs:
//!
//! - **missing**: the index refers to a file that is not there;
//! - **corrupt**: the file is there but its bytes changed;
//! - **orphan**: a complete file the index does not know, left by a write
//!   that stopped before its index commit. Harmless, and adopted
//!   automatically if the same message is stored again.
//!
//! Verification is strictly read-only. It never repairs, moves or deletes.

use super::error::ArchiveError;
use super::object_store::ObjectState;
use super::queries;
use super::reader::Core;
use crate::ids::ObjectHash;

/// How many index rows are fetched per query while verifying.
const PAGE: u32 = 1000;

/// How far a verification has got. Counts are real, not estimates (UI-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyProgress {
    /// Objects examined so far.
    pub objects_checked: u64,
    /// Objects the index refers to.
    pub objects_total: u64,
}

/// What is wrong with one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectProblem {
    /// The file is not in the object store.
    Missing,
    /// The file's bytes do not hash to its name.
    Corrupt {
        /// What was found instead.
        detail: String,
    },
    /// The file could not be examined: it is a link, or the operating system
    /// refused to read it.
    Unreadable {
        /// The error that stopped the check.
        detail: String,
    },
}

/// One object that failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectFinding {
    /// The object.
    pub hash: ObjectHash,
    /// What is wrong with it.
    pub problem: ObjectProblem,
    /// How many message occurrences refer to it and are therefore affected.
    pub referencing_messages: u64,
}

/// The result of verifying an archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Objects the index refers to that were examined.
    pub objects_checked: u64,
    /// Of those, how many are present and match their hash.
    pub objects_intact: u64,
    /// Objects that are missing, corrupt or unreadable, in hash order.
    pub problems: Vec<ObjectFinding>,
    /// Well-formed object files the index does not refer to, in hash order.
    pub orphans: Vec<ObjectHash>,
    /// Anything else found under `objects/`, as paths relative to the
    /// archive root. Not part of the archive; reported and left alone.
    pub foreign_files: Vec<String>,
    /// Problems SQLite found in the index itself, or disagreements between
    /// the index and an intact object (such as a wrong recorded length).
    pub index_problems: Vec<String>,
}

impl VerifyReport {
    /// True when every referenced object is intact and the index is sound.
    /// Orphans and foreign files do not make an archive unclean: no stored
    /// message is affected by them.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty() && self.index_problems.is_empty()
    }

    /// The hashes of the objects that are missing.
    pub fn missing(&self) -> impl Iterator<Item = ObjectHash> + '_ {
        self.problems
            .iter()
            .filter(|f| f.problem == ObjectProblem::Missing)
            .map(|f| f.hash)
    }

    /// The hashes of the objects whose bytes are wrong.
    pub fn corrupt(&self) -> impl Iterator<Item = ObjectHash> + '_ {
        self.problems
            .iter()
            .filter(|f| matches!(f.problem, ObjectProblem::Corrupt { .. }))
            .map(|f| f.hash)
    }

    /// How many message occurrences cannot be restored exactly because their
    /// object is missing, corrupt or unreadable.
    #[must_use]
    pub fn affected_messages(&self) -> u64 {
        self.problems.iter().map(|f| f.referencing_messages).sum()
    }
}

/// Verifies the archive behind `core`. See [`super::FsArchiveReader::verify`].
pub(crate) fn verify(core: &Core, progress: &mut dyn FnMut(VerifyProgress)) -> Result<VerifyReport, ArchiveError> {
    let conn = core.index.conn();
    let mut report = VerifyReport {
        index_problems: queries::integrity_problems(conn)?,
        ..VerifyReport::default()
    };
    let objects_total = queries::object_count(conn)?;

    let mut after: Option<ObjectHash> = None;
    loop {
        let page = queries::objects_page(conn, after.as_ref(), PAGE)?;
        let Some((last, _, _)) = page.last() else { break };
        after = Some(*last);
        for (hash, recorded_length, referencing_messages) in page {
            // A file that cannot even be examined is a finding about that
            // one object. It must not stop the rest from being checked.
            let problem = match core.store.check(&hash) {
                Ok(ObjectState::Intact { byte_length }) => {
                    if byte_length != recorded_length {
                        report.index_problems.push(format!(
                            "object {hash} is {byte_length} bytes but the index records {recorded_length}"
                        ));
                    }
                    None
                }
                Ok(ObjectState::Missing) => Some(ObjectProblem::Missing),
                Ok(ObjectState::Corrupt { detail }) => Some(ObjectProblem::Corrupt { detail }),
                Err(error) => Some(ObjectProblem::Unreadable {
                    detail: error.to_string(),
                }),
            };
            report.objects_checked += 1;
            match problem {
                None => report.objects_intact += 1,
                Some(problem) => report.problems.push(ObjectFinding {
                    hash,
                    problem,
                    referencing_messages,
                }),
            }
            progress(VerifyProgress {
                objects_checked: report.objects_checked,
                objects_total,
            });
        }
    }

    let listing = core.store.list()?;
    for hash in listing.hashes {
        if !queries::object_is_indexed(conn, &hash)? {
            report.orphans.push(hash);
        }
    }
    report.foreign_files = listing.foreign;
    Ok(report)
}
