//! The changelog, read and written by the release tooling.
//!
//! `CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
//! `## [Unreleased]` at the top collects changes as they land, written for
//! the person using MailSave. Cutting a release gives that section the
//! version and today's date and opens a fresh Unreleased above it. The
//! Release workflow copies a version's section into its GitHub Release and
//! into the desktop updater's feed, so those words are exactly what someone
//! reads when they are offered an update.
//!
//! Everything here is text in, text out, so the rules (above all the one
//! that picks the next version number) are tested without touching a file
//! or a git repository.

use crate::version::Version;
use regex::Regex;

/// What an empty Unreleased section says.
pub const EMPTY: &str = "Nothing yet.";

/// Where the compare links at the foot of the changelog point.
pub const REPO_URL: &str = "https://github.com/markcastle/mailsave";

/// Why the changelog could not be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum ChangelogError {
    /// Unreleased is empty or says "Nothing yet.", so there is nothing to
    /// announce.
    #[error(
        "CHANGELOG.md has nothing under \"## [Unreleased]\", so there is nothing to release. Say what changed in {0} first."
    )]
    NothingToRelease(String),
    /// The version being cut already has a section.
    #[error("CHANGELOG.md already has a section for {0}.")]
    AlreadyReleased(Version),
    /// The file has no Unreleased section at all.
    #[error("CHANGELOG.md has no \"## [Unreleased]\" section. Add one at the top, under the title.")]
    NoUnreleased,
    /// A pattern failed to build. Only possible through a programming
    /// mistake, but reported rather than panicking.
    #[error("internal pattern error: {0}")]
    Pattern(#[from] regex::Error),
}

type Result<T> = std::result::Result<T, ChangelogError>;

fn heading(name: &str) -> Result<Regex> {
    Ok(Regex::new(&format!(r"(?m)^## \[{}\]", regex::escape(name)))?)
}

/// Where a section's body starts and ends, or `None` when it is missing.
fn body_range(text: &str, name: &str) -> Result<Option<(usize, usize)>> {
    let Some(found) = heading(name)?.find(text) else {
        return Ok(None);
    };
    let start = text[found.start()..]
        .find('\n')
        .map_or(text.len(), |i| found.start() + i + 1);
    let end = Regex::new(r"(?m)^## \[")?
        .find(&text[start..])
        .map_or(text.len(), |m| start + m.start());
    Ok(Some((start, end)))
}

/// The notes under one heading (`"0.2.0"` or `"Unreleased"`), trimmed and
/// without the link definitions at the foot of the file. Empty when the
/// heading is not in the changelog.
pub fn section(text: &str, name: &str) -> Result<String> {
    let Some((start, end)) = body_range(text, name)? else {
        return Ok(String::new());
    };
    let links = Regex::new(r"(?m)^\[[^\]]+\]: .*$")?;
    Ok(links.replace_all(&text[start..end], "").trim().to_string())
}

fn has_notes(text: &str) -> Result<bool> {
    let notes = section(text, "Unreleased")?;
    Ok(!notes.is_empty() && notes != EMPTY)
}

/// What the next release should be numbered, and why, in words for the
/// person pressing the button.
#[derive(Debug, PartialEq, Eq)]
pub struct Next {
    /// The number to release.
    pub version: Version,
    /// Why that number, such as "a patch, because the changelog lists only
    /// changes and fixes".
    pub why: String,
}

/// Works out the version after `current` from what Unreleased holds.
///
/// The rule, made mechanical so nobody has to remember it: something
/// **Added** or **Removed** is something a person would notice as new or
/// gone, which is a minor release. Anything else is a patch. The changelog
/// is written as the work lands, so by release time it already knows which
/// it is.
///
/// # Errors
///
/// [`ChangelogError::NothingToRelease`] when Unreleased is empty.
pub fn next_version(text: &str, current: Version) -> Result<Next> {
    if !has_notes(text)? {
        return Err(ChangelogError::NothingToRelease("the next release".into()));
    }
    let notes = section(text, "Unreleased")?;
    let kinds = Regex::new(r"(?m)^### (\w+)\s*$")?;
    let mut noticeable: Vec<&str> = kinds
        .captures_iter(&notes)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .filter(|kind| matches!(*kind, "Added" | "Removed"))
        .collect();
    noticeable.dedup();
    if noticeable.is_empty() {
        Ok(Next {
            version: current.next_patch(),
            why: "a patch, because the changelog lists only changes and fixes".into(),
        })
    } else {
        Ok(Next {
            version: current.next_minor(),
            why: format!(
                "a minor release, because the changelog lists something {}",
                noticeable.join(" and ")
            ),
        })
    }
}

/// Retitles Unreleased as `version` dated `date` (`2026-12-18`), adds the
/// compare link and opens a new Unreleased saying "Nothing yet.".
///
/// # Errors
///
/// [`ChangelogError::NothingToRelease`] when there is nothing to announce (a
/// release nobody can read about should not go out), and
/// [`ChangelogError::AlreadyReleased`] when `version` already has a section.
pub fn release(text: &str, version: Version, date: &str) -> Result<String> {
    if !has_notes(text)? {
        return Err(ChangelogError::NothingToRelease(version.to_string()));
    }
    if heading(&version.to_string())?.is_match(text) {
        return Err(ChangelogError::AlreadyReleased(version));
    }
    let previous = Regex::new(r"(?m)^## \[(\d+\.\d+\.\d+)\]")?
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());

    let unreleased = Regex::new(r"(?m)^## \[Unreleased\][ \t]*$")?;
    let out = unreleased.replace(text, format!("## [Unreleased]\n\n{EMPTY}\n\n## [{version}] - {date}"));
    let this_link = match previous {
        Some(p) => format!("[{version}]: {REPO_URL}/compare/v{p}...v{version}"),
        None => format!("[{version}]: {REPO_URL}/releases/tag/v{version}"),
    };
    let links = format!("[Unreleased]: {REPO_URL}/compare/v{version}...HEAD\n{this_link}");
    let link_line = Regex::new(r"(?m)^\[Unreleased\]: .*$")?;
    if link_line.is_match(&out) {
        Ok(link_line.replace(&out, links.as_str()).into_owned())
    } else {
        Ok(format!("{}\n\n{links}\n", out.trim_end()))
    }
}

/// Adds one line under `### Changed` in Unreleased, making the heading if
/// it is missing. The Roll back workflow uses it to record what it did.
///
/// # Errors
///
/// [`ChangelogError::NoUnreleased`] when there is no Unreleased section.
pub fn note(text: &str, line: &str) -> Result<String> {
    let (start, end) = body_range(text, "Unreleased")?.ok_or(ChangelogError::NoUnreleased)?;
    let body = text[start..end].replace(&format!("{EMPTY}\n"), "");
    let changed = "### Changed\n\n";
    let body = if body.contains(changed) {
        body.replacen(changed, &format!("{changed}- {line}\n"), 1)
    } else {
        format!("\n{changed}- {line}\n\n{}\n\n", body.trim())
    };
    let tidy = Regex::new(r"\n{3,}")?.replace_all(&body, "\n\n").into_owned();
    Ok(format!("{}{tidy}{}", &text[..start], &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "# Changelog

Intro.

## [Unreleased]

### Fixed

- A thing that was broken.

## [0.2.0] - 2026-11-01

### Added

- Something new.

## [0.1.0] - 2026-10-01

### Added

- The first thing.

[Unreleased]: https://github.com/markcastle/mailsave/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/markcastle/mailsave/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/markcastle/mailsave/releases/tag/v0.1.0
";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn with_unreleased(body: &str) -> String {
        LOG.replace("### Fixed\n\n- A thing that was broken.", body)
    }

    #[test]
    fn a_versions_notes_can_be_read_out() {
        assert_eq!(section(LOG, "0.2.0").unwrap(), "### Added\n\n- Something new.");
        assert_eq!(
            section(LOG, "Unreleased").unwrap(),
            "### Fixed\n\n- A thing that was broken."
        );
        // The last section stops before the link definitions.
        assert_eq!(section(LOG, "0.1.0").unwrap(), "### Added\n\n- The first thing.");
        assert_eq!(section(LOG, "9.9.9").unwrap(), "");
        // 0.1.0 must not match 0.10.0, nor a dot match any character.
        assert_eq!(section("## [0.10.0]\n\nten\n", "0.1.0").unwrap(), "");
        assert_eq!(section("## [0x1y0]\n\nodd\n", "0.1.0").unwrap(), "");
        // A heading on the last line has an empty body.
        assert_eq!(section("## [0.1.0]", "0.1.0").unwrap(), "");
    }

    #[test]
    fn fixes_and_changes_make_a_patch() {
        let next = next_version(LOG, v("0.2.0")).unwrap();
        assert_eq!(next.version, v("0.2.1"));
        assert!(next.why.starts_with("a patch"));
        let changed = with_unreleased("### Changed\n\n- Reworded.\n\n### Fixed\n\n- Mended.");
        assert_eq!(next_version(&changed, v("0.2.9")).unwrap().version, v("0.2.10"));
        let security = with_unreleased("### Security\n\n- Patched.");
        assert_eq!(next_version(&security, v("0.2.9")).unwrap().version, v("0.2.10"));
    }

    #[test]
    fn something_added_or_removed_makes_a_minor_release() {
        let added = with_unreleased("### Added\n\n- A new command.\n\n### Fixed\n\n- Mended.");
        let next = next_version(&added, v("0.2.7")).unwrap();
        assert_eq!(next.version, v("0.3.0"));
        assert_eq!(next.why, "a minor release, because the changelog lists something Added");
        let removed = with_unreleased("### Removed\n\n- An old flag.");
        assert_eq!(next_version(&removed, v("0.9.3")).unwrap().version, v("0.10.0"));
        let both = with_unreleased("### Added\n\n- X.\n\n### Removed\n\n- Y.");
        assert!(
            next_version(&both, v("1.4.0"))
                .unwrap()
                .why
                .ends_with("Added and Removed")
        );
        // The very first release counts up from nothing.
        assert_eq!(next_version(&added, Version::ZERO).unwrap().version, v("0.1.0"));
    }

    #[test]
    fn the_word_added_in_a_sentence_is_not_a_heading() {
        let text = with_unreleased("### Fixed\n\n- Added back the missing comma.");
        assert_eq!(next_version(&text, v("0.2.0")).unwrap().version, v("0.2.1"));
    }

    #[test]
    fn nothing_to_say_means_nothing_to_release() {
        for empty in ["Nothing yet.", ""] {
            let text = with_unreleased(empty);
            let err = next_version(&text, v("0.2.0")).unwrap_err().to_string();
            assert!(err.contains("nothing to release"), "{err}");
            let err = release(&text, v("0.3.0"), "2026-11-15").unwrap_err().to_string();
            assert!(err.contains("Say what changed in 0.3.0"), "{err}");
        }
        assert!(matches!(
            next_version("# Changelog\n", v("0.1.0")),
            Err(ChangelogError::NothingToRelease(_))
        ));
    }

    #[test]
    fn cutting_a_release_dates_the_notes_and_opens_a_fresh_section() {
        let out = release(LOG, v("0.2.1"), "2026-11-15").unwrap();
        assert!(
            out.contains("## [Unreleased]\n\nNothing yet.\n\n## [0.2.1] - 2026-11-15\n\n### Fixed"),
            "{out}"
        );
        assert_eq!(
            section(&out, "0.2.1").unwrap(),
            "### Fixed\n\n- A thing that was broken."
        );
        assert_eq!(section(&out, "Unreleased").unwrap(), EMPTY);
        assert!(out.contains("[Unreleased]: https://github.com/markcastle/mailsave/compare/v0.2.1...HEAD\n"));
        assert!(out.contains("[0.2.1]: https://github.com/markcastle/mailsave/compare/v0.2.0...v0.2.1\n"));
        assert!(out.contains("[0.2.0]: https://github.com/markcastle/mailsave/compare/v0.1.0...v0.2.0\n"));
        // And it can be done again straight after the next change lands.
        let again = note(&out, "Something else.").unwrap();
        assert_eq!(next_version(&again, v("0.2.1")).unwrap().version, v("0.2.2"));
        let err = release(LOG, v("0.2.0"), "2026-11-15").unwrap_err();
        assert!(matches!(err, ChangelogError::AlreadyReleased(_)));
        assert_eq!(err.to_string(), "CHANGELOG.md already has a section for 0.2.0.");
    }

    #[test]
    fn the_first_release_links_to_its_own_page() {
        let first = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Everything.\n";
        let out = release(first, v("0.1.0"), "2026-11-15").unwrap();
        assert!(out.contains("## [0.1.0] - 2026-11-15"));
        assert!(
            out.ends_with(
                "[Unreleased]: https://github.com/markcastle/mailsave/compare/v0.1.0...HEAD\n\
                 [0.1.0]: https://github.com/markcastle/mailsave/releases/tag/v0.1.0\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_note_goes_under_changed() {
        let fresh = with_unreleased("Nothing yet.");
        let out = note(&fresh, "Rolled back to the code of 0.1.0. It lost a folder.").unwrap();
        assert_eq!(
            section(&out, "Unreleased").unwrap(),
            "### Changed\n\n- Rolled back to the code of 0.1.0. It lost a folder."
        );
        assert!(
            out.contains("- Rolled back to the code of 0.1.0. It lost a folder.\n\n## [0.2.0]"),
            "{out}"
        );

        // Beside what is already there, newest first.
        let twice = note(&out, "Second.").unwrap();
        assert_eq!(
            section(&twice, "Unreleased").unwrap(),
            "### Changed\n\n- Second.\n- Rolled back to the code of 0.1.0. It lost a folder."
        );
        let with_fixed = note(LOG, "Noted.").unwrap();
        assert_eq!(
            section(&with_fixed, "Unreleased").unwrap(),
            "### Changed\n\n- Noted.\n\n### Fixed\n\n- A thing that was broken."
        );
        let err = note("# Changelog\n", "x").unwrap_err();
        assert!(matches!(err, ChangelogError::NoUnreleased));
        assert!(err.to_string().contains("Add one at the top"));
    }

    #[test]
    fn internal_pattern_errors_read_plainly() {
        // Built at run time, so the linter does not reject the bad pattern.
        let unclosed = String::from("(");
        let err = ChangelogError::from(Regex::new(&unclosed).unwrap_err());
        assert!(err.to_string().starts_with("internal pattern error"));
    }
}
