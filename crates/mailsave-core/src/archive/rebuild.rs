//! Rebuilding `index.sqlite` from the journals (specification AF-12).
//!
//! This is the recovery path for a lost or damaged index. The message files
//! are untouched by it; only the index is made again.
//!
//! # How it works
//!
//! 1. Take the writer lock, so nothing else is using the archive.
//! 2. Read the header of every `journal/<run-id>.jsonl` and order the
//!    journals by their run sequence number.
//! 3. Create a fresh index in `.tmp/` and replay every journal line into it
//!    with [`super::apply`], the same code that wrote the original index.
//! 4. Mark runs that never ended as interrupted, as opening for writing does.
//! 5. Move the old `index.sqlite`, if there is one, aside to
//!    `index.sqlite.replaced-<time>` and put the new one in its place.
//!
//! # What it never does
//!
//! - It never deletes or overwrites the old index: the old file is renamed
//!   and kept, so a rebuild can be undone by renaming it back.
//! - It never stops at a bad line. A line that is damaged, too long or does
//!   not fit is skipped and listed in the report, and the rest is recovered.
//! - It does not read the message files. Run a verification afterwards: it
//!   will list any message the journals mention whose file is missing, and
//!   any file no journal mentions (an orphan).
//!
//! # What can differ from the lost index
//!
//! Nothing, if every run ended normally. If a run was cut off by a crash at
//! the exact moment between writing a journal line and committing it, the
//! rebuilt index can contain that one message where the lost index did not.
//! The message is real and its bytes are in the object store, so this errs
//! on the side of keeping mail.

use std::fs;
use std::path::{Path, PathBuf};

use super::apply::{self, RunContext};
use super::error::{ArchiveError, index_error, io_error};
use super::fsio::{self, Published};
use super::index::Index;
use super::journal::{self, Entry, RunBegin, SkippedLine};
use super::layout::{EntryKind, FORMAT_VERSION, INDEX_FILE, JOURNAL_EXTENSION, Layout, inspect, inspect_as};
use super::lock::WriterLock;
use super::reader::read_manifest;
use crate::clock::Clock;

/// What a rebuild did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RebuildReport {
    /// Journals that were replayed, one per backup run.
    pub runs_replayed: u64,
    /// Journal lines that were applied to the new index.
    pub entries_applied: u64,
    /// Lines that could not be used, with the reason. Empty for a healthy archive.
    pub skipped_lines: Vec<SkippedLine>,
    /// Files in `journal/` that were not used at all, as (file name, reason).
    pub skipped_journals: Vec<(String, String)>,
    /// Runs that never ended and are now marked interrupted.
    pub interrupted_runs: u64,
    /// Where the previous `index.sqlite` was moved to, if there was one.
    pub previous_index: Option<PathBuf>,
}

/// Rebuilds the index of the archive at `root` from its journals.
///
/// The archive must not be open anywhere. `clock` only provides the time
/// used in the name of the set-aside old index.
///
/// # Errors
///
/// - [`ArchiveError::NotAnArchive`] or [`ArchiveError::ManifestInvalid`] if
///   `root` has no valid manifest. The manifest is required: it holds the
///   archive's identity, which the journals are checked against.
/// - [`ArchiveError::NewerFormat`] if the archive is in a newer format.
/// - [`ArchiveError::Locked`] if the archive is open for writing.
/// - [`ArchiveError::UnsafePath`] if `journal` or `.tmp` is a link.
/// - [`ArchiveError::Io`] or [`ArchiveError::Index`] if the new index cannot
///   be written. The old index is still in place in that case.
pub fn rebuild_index(root: &Path, clock: &dyn Clock) -> Result<RebuildReport, ArchiveError> {
    let (layout, manifest) = read_manifest(root)?;
    if manifest.is_newer_format() {
        return Err(ArchiveError::NewerFormat {
            found: manifest.format_version(),
            supported: FORMAT_VERSION,
        });
    }
    let _lock = WriterLock::acquire(&layout)?;
    let mut report = RebuildReport::default();
    let journals = collect_journals(&layout, &manifest.archive_id().to_string(), &mut report)?;

    let tmp = layout.tmp_dir();
    if !inspect_as(&tmp, EntryKind::Dir)? {
        fsio::create_private_dir(&tmp).map_err(io_error("create the directory", &tmp))?;
    }
    let new_index_path = tmp.join(format!("index-rebuild-{}.sqlite", uuid::Uuid::new_v4().as_simple()));
    let mut index = Index::create(&new_index_path, &manifest)?;
    {
        // One transaction for the whole replay: either a complete new index
        // is produced or none is.
        let mut tx = index.transaction()?;
        for (path, header) in &journals {
            let context = RunContext {
                run_id: header.run_id.clone(),
                account_id: header.account.id.clone(),
            };
            let file_name = file_name_of(path);
            if let Err(error) = apply_in_savepoint(&mut tx, &context, &Entry::RunBegin(header.clone())) {
                report.skipped_journals.push((file_name, error));
                continue;
            }
            report.runs_replayed += 1;
            report.entries_applied += 1;
            let mut applied = 0u64;
            let skipped = journal::replay(path, &mut |entry| {
                apply_in_savepoint(&mut tx, &context, entry)?;
                applied += 1;
                Ok(())
            })?;
            report.entries_applied += applied;
            report.skipped_lines.extend(skipped);
        }
        report.interrupted_runs = apply::mark_interrupted_runs(&tx)?;
        tx.commit().map_err(index_error("be saved"))?;
    }
    // Closing checkpoints the new index into a single plain file.
    index.close()?;

    report.previous_index = set_aside_old_index(&layout, clock)?;
    let destination = layout.index();
    match fsio::publish_no_overwrite(&new_index_path, &destination)
        .map_err(io_error("put the new index at", &destination))?
    {
        Published::Created => {}
        Published::AlreadyExists => return Err(ArchiveError::AlreadyExists { path: destination }),
    }
    fsio::sync_dir(layout.root()).map_err(io_error("save the directory", layout.root()))?;
    Ok(report)
}

/// Applies one entry so that, if it fails part-way, none of it remains.
fn apply_in_savepoint(tx: &mut rusqlite::Transaction<'_>, context: &RunContext, entry: &Entry) -> Result<(), String> {
    let savepoint = tx.savepoint().map_err(|error| error.to_string())?;
    apply::apply(&savepoint, context, entry).map_err(|error| error.to_string())?;
    savepoint.commit().map_err(|error| error.to_string())
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Finds the usable journals and returns them in run order.
///
/// A journal is used only if it is a regular file named `<uuid>.jsonl`, its
/// header is valid, the header's run ID matches the file name and its
/// archive ID matches the manifest. The last check stops a journal copied
/// in from another archive from being replayed here.
fn collect_journals(
    layout: &Layout,
    archive_id: &str,
    report: &mut RebuildReport,
) -> Result<Vec<(PathBuf, RunBegin)>, ArchiveError> {
    let dir = layout.journal_dir();
    let mut journals = Vec::new();
    if !inspect_as(&dir, EntryKind::Dir)? {
        return Ok(journals);
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir).map_err(io_error("list", &dir))? {
        names.push(
            entry
                .map_err(io_error("list", &dir))?
                .file_name()
                .to_string_lossy()
                .into_owned(),
        );
    }
    names.sort_unstable();
    for name in names {
        let path = dir.join(&name);
        let usable = check_journal(&path, &name, archive_id);
        match usable {
            Ok(header) => journals.push((path, header)),
            Err(reason) => report.skipped_journals.push((name, reason)),
        }
    }
    journals.sort_by_key(|(_, header)| header.sequence);
    Ok(journals)
}

fn check_journal(path: &Path, name: &str, archive_id: &str) -> Result<RunBegin, String> {
    let stem = name
        .strip_suffix(&format!(".{JOURNAL_EXTENSION}"))
        .ok_or("it is not a .jsonl file")?;
    match inspect(path) {
        Ok(Some(EntryKind::File)) => {}
        Ok(_) => return Err("it is not a regular file".to_owned()),
        Err(error) => return Err(error.to_string()),
    }
    let header = journal::read_header(path).map_err(|error| error.to_string())?;
    if header.run_id != stem {
        return Err("its file name does not match the run it describes".to_owned());
    }
    if header.archive_id != archive_id {
        return Err("it belongs to a different archive".to_owned());
    }
    Ok(header)
}

/// Renames the current index and SQLite's side files out of the way and
/// returns the new name of the index. Nothing is deleted.
///
/// The side files must move too: a stale `index.sqlite-wal` left next to a
/// brand new `index.sqlite` belongs to a different database, and SQLite
/// would look at it when the new index is first opened.
fn set_aside_old_index(layout: &Layout, clock: &dyn Clock) -> Result<Option<PathBuf>, ArchiveError> {
    let stamp: String = clock
        .now()
        .to_rfc3339()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let root = layout.root();
    let exists = |path: &Path| fs::symlink_metadata(path).is_ok();
    // Find a suffix under which none of the four names is taken.
    let suffix = (1..1000u32)
        .map(|n| {
            if n == 1 {
                format!(".replaced-{stamp}")
            } else {
                format!(".replaced-{stamp}-{n}")
            }
        })
        .find(|suffix| {
            ["", "-wal", "-shm", "-journal"]
                .iter()
                .all(|side| !exists(&root.join(format!("{INDEX_FILE}{side}{suffix}"))))
        })
        .ok_or_else(|| ArchiveError::AlreadyExists {
            path: root.join(format!("{INDEX_FILE}.replaced-{stamp}")),
        })?;
    let mut moved_index = None;
    for side in ["", "-wal", "-shm", "-journal"] {
        let from = root.join(format!("{INDEX_FILE}{side}"));
        if !exists(&from) {
            continue;
        }
        let to = root.join(format!("{INDEX_FILE}{side}{suffix}"));
        // `rename` acts on the name itself, so even if `from` is a link the
        // link is moved, not followed.
        fs::rename(&from, &to).map_err(io_error("set aside", &from))?;
        if side.is_empty() {
            moved_index = Some(to);
        }
    }
    Ok(moved_index)
}
