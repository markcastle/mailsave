//! Folder mapping: which destination folder each archived folder goes to.
//!
//! This is pure logic over two folder lists. It sends nothing and creates
//! nothing: the result is part of the plan a person reads before any mail
//! moves (specification 4.3 step 3, PL-1), and folders that are missing
//! at the destination are only created when the plan is run.
//!
//! # How a destination name is found
//!
//! For each archived folder, the first of these that applies:
//!
//! 1. **An explicit rule** (`--map "Old/Name=New Name"`): the destination
//!    name is taken exactly as written.
//! 2. **A rule for a parent folder**: the parent's destination, then the
//!    rest of the path. `--map Work=Office` sends `Work/2019` to
//!    `Office/2019`.
//! 3. **A new root** (`--root "Restored Mail"`): the whole path under it,
//!    `INBOX` included.
//! 4. **`INBOX`** goes to `INBOX`. That one name is the same folder in any
//!    letter case (IM-6).
//! 5. **The folder's role** (IM-12): if the folder, or a parent of it, was
//!    the source's Sent, Drafts, Trash, Junk or Archive folder and the
//!    destination has a folder with that role, the destination's folder
//!    is used, so `Sent` lands in Microsoft 365's `Sent Items`. This is a
//!    suggestion: the plan shows it, and `use_roles: false` turns it off.
//! 6. **The same name**, with the source's hierarchy delimiter replaced by
//!    the destination's.
//!
//! # What is never done silently
//!
//! A mapping the rules above cannot make safely becomes a
//! [`MappingConflict`], and a plan with conflicts does not run until an
//! explicit rule resolves each one (acceptance test A24):
//!
//! - a path part contains the destination's delimiter, so the hierarchy
//!   would change shape (`v1.0` on a server that separates with `.`);
//! - the destination has no hierarchy at all (IM-7);
//! - two archived folders would land in one destination folder (IM-8), or
//!   in two whose names differ only in letter case or in how the same
//!   characters are spelled in Unicode;
//! - a new folder's name looks like an existing folder's;
//! - the destination folder exists but cannot hold messages, or its
//!   parent cannot hold folders;
//! - the archived name could not be decoded, so nobody has seen what the
//!   folder is called (LG-6).
//!
//! Two folders may be merged into one only when both are mapped there by
//! explicit rules: that is the "explicit consent" of IM-8.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::archive::{FolderWireName, SpecialUse};
use crate::imap::utf7;

/// An archived folder, as far as mapping needs to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFolder {
    /// The folder's exact name on the server it came from.
    pub wire_name: FolderWireName,
    /// Its name for people.
    pub display_name: String,
    /// The source's hierarchy delimiter for this folder.
    pub delimiter: Option<char>,
    /// The role the source server declared for it.
    pub role: Option<SpecialUse>,
    /// False if the display name is a lossy reading of a name that is not
    /// valid modified UTF-7 (LG-6).
    pub name_is_exact: bool,
}

/// A folder that exists at the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationFolder {
    /// The folder's exact name on the destination server.
    pub wire_name: FolderWireName,
    /// Its name for people.
    pub display_name: String,
    /// False for a folder that is only a parent and cannot hold messages.
    pub selectable: bool,
    /// True for a folder that cannot have folders below it
    /// (`\Noinferiors`).
    pub no_inferiors: bool,
    /// The folder's role, if the destination declared or suggested one.
    pub role: Option<SpecialUse>,
}

/// The destination account's folders and naming rules.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DestinationLayout {
    /// Every folder the destination listed.
    pub folders: Vec<DestinationFolder>,
    /// The hierarchy delimiter, or `None` for a flat account.
    pub delimiter: Option<char>,
    /// The prefix every personal folder but `INBOX` must start with, as
    /// display text. Empty on most servers; `INBOX.` on some.
    pub personal_prefix: String,
}

/// One explicit rule: this archived folder goes to that destination name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ExplicitMap {
    /// The archived folder's display name, in full.
    pub source: String,
    /// The destination folder's name, in full, as the destination spells
    /// it (with the destination's delimiter).
    pub destination: String,
}

impl ExplicitMap {
    /// Reads a rule written as `Source=Destination`. The first `=` splits
    /// it; a name that itself contains `=` cannot be a source this way.
    ///
    /// # Errors
    ///
    /// A sentence for the person if either side is empty or there is no
    /// `=`.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.split_once('=') {
            Some((source, destination)) if !source.trim().is_empty() && !destination.trim().is_empty() => Ok(Self {
                source: source.trim().to_owned(),
                destination: destination.trim().to_owned(),
            }),
            _ => Err(format!(
                "\"{text}\" is not a folder mapping. Write it as \"Folder in the archive=Folder at the destination\""
            )),
        }
    }
}

/// The person's choices about mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappingRules {
    /// Put everything under this new top-level folder.
    pub root: Option<String>,
    /// Explicit rules. They win over everything else.
    pub explicit: Vec<ExplicitMap>,
    /// Use special-use roles to pre-fill the mapping (IM-12).
    pub use_roles: bool,
}

impl Default for MappingRules {
    fn default() -> Self {
        Self {
            root: None,
            explicit: Vec::new(),
            use_roles: true,
        }
    }
}

/// Which rule produced a mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MappedBy {
    /// An explicit rule for this folder.
    Explicit,
    /// An explicit rule for a parent folder.
    ParentRule,
    /// The new root.
    Root,
    /// `INBOX` to `INBOX`.
    Inbox,
    /// The folder's special-use role, or a parent's.
    Role,
    /// The same name.
    Name,
}

impl MappedBy {
    /// The stable word used in plans and reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::ParentRule => "parent_rule",
            Self::Root => "root",
            Self::Inbox => "inbox",
            Self::Role => "role",
            Self::Name => "name",
        }
    }
}

/// Where one archived folder goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderMapping {
    /// The archived folder's position in the list that was mapped.
    pub source_index: usize,
    /// The destination folder's exact name.
    pub destination_wire: FolderWireName,
    /// The destination folder's name for people.
    pub destination_display: String,
    /// True if that folder already exists at the destination.
    pub exists: bool,
    /// Which rule produced it.
    pub by: MappedBy,
}

/// The kind of a mapping problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum ConflictKind {
    /// A part of the path contains the destination's delimiter.
    NameContainsDelimiter,
    /// The destination cannot represent nested folders.
    HierarchyNotRepresentable,
    /// Two archived folders would land in one destination folder.
    TwoIntoOne,
    /// Two destination names differ only in letter case or Unicode
    /// spelling.
    LookAlike,
    /// The destination folder exists but cannot hold messages.
    DestinationNotSelectable,
    /// A parent of the destination folder cannot hold folders.
    ParentCannotHoldFolders,
    /// The archived folder's name could not be decoded.
    NameNotReadable,
    /// The destination name cannot be used as a folder name.
    InvalidName,
    /// An explicit rule names an archived folder that is not being
    /// restored.
    UnknownSource,
}

impl ConflictKind {
    /// The stable word used in plans and reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameContainsDelimiter => "name_contains_delimiter",
            Self::HierarchyNotRepresentable => "hierarchy_not_representable",
            Self::TwoIntoOne => "two_into_one",
            Self::LookAlike => "look_alike",
            Self::DestinationNotSelectable => "destination_not_selectable",
            Self::ParentCannotHoldFolders => "parent_cannot_hold_folders",
            Self::NameNotReadable => "name_not_readable",
            Self::InvalidName => "invalid_name",
            Self::UnknownSource => "unknown_source",
        }
    }
}

/// A mapping the rules cannot make safely. The plan does not run until an
/// explicit rule settles it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MappingConflict {
    /// What kind of problem.
    pub kind: ConflictKind,
    /// The archived folders concerned, by display name.
    pub folders: Vec<String>,
    /// What is wrong and what to do, as sentences.
    pub message: String,
}

/// The result of mapping: a destination for every folder that has one,
/// and the problems for the rest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MappingOutcome {
    /// One entry per archived folder that could be mapped.
    pub mappings: Vec<FolderMapping>,
    /// Everything that needs the person's decision.
    pub conflicts: Vec<MappingConflict>,
}

/// A name reduced to what a person sees: composed Unicode, lower case.
/// Two names with the same fold look alike.
fn fold(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

fn is_inbox(name: &str) -> bool {
    name.eq_ignore_ascii_case("INBOX")
}

/// The roles that pre-fill a mapping (IM-12).
fn is_mapping_role(role: SpecialUse) -> bool {
    matches!(
        role,
        SpecialUse::Sent | SpecialUse::Drafts | SpecialUse::Trash | SpecialUse::Junk | SpecialUse::Archive
    )
}

/// A destination name being put together, and how.
struct Proposal {
    /// The part of the name that is taken as it is: an explicit
    /// destination, an existing role folder, the root.
    base: Option<String>,
    /// Path parts still to be joined on with the destination's delimiter.
    parts: Vec<String>,
    by: MappedBy,
}

fn conflict(kind: ConflictKind, folders: &[&str], message: String) -> MappingConflict {
    MappingConflict {
        kind,
        folders: folders.iter().map(|name| (*name).to_owned()).collect(),
        message,
    }
}

fn map_hint(source: &str) -> String {
    format!("Say where it should go with --map \"{source}=<folder at the destination>\".")
}

/// Works out the proposal for one folder: the first rule that applies.
fn propose(
    folder: &SourceFolder,
    sources: &[SourceFolder],
    layout: &DestinationLayout,
    rules: &MappingRules,
) -> Proposal {
    let name = &folder.display_name;
    if let Some(rule) = rules.explicit.iter().find(|rule| rule.source == *name) {
        return Proposal {
            base: Some(rule.destination.clone()),
            parts: Vec::new(),
            by: MappedBy::Explicit,
        };
    }
    let parts: Vec<String> = match folder.delimiter {
        Some(delimiter) => name.split(delimiter).map(str::to_owned).collect(),
        None => vec![name.clone()],
    };
    let prefix_name = |count: usize| match folder.delimiter {
        Some(delimiter) => parts[..count].join(&delimiter.to_string()),
        None => parts[..count].concat(),
    };
    // The nearest parent with an explicit rule carries its children along.
    for count in (1..parts.len()).rev() {
        let parent = prefix_name(count);
        if let Some(rule) = rules.explicit.iter().find(|rule| rule.source == parent) {
            return Proposal {
                base: Some(rule.destination.clone()),
                parts: parts[count..].to_vec(),
                by: MappedBy::ParentRule,
            };
        }
    }
    if let Some(root) = &rules.root {
        return Proposal {
            base: Some(format!("{}{root}", layout.personal_prefix)),
            parts,
            by: MappedBy::Root,
        };
    }
    if parts.len() == 1 && is_inbox(name) {
        return Proposal {
            base: Some("INBOX".to_owned()),
            parts: Vec::new(),
            by: MappedBy::Inbox,
        };
    }
    if rules.use_roles {
        // The topmost folder on the path that has a role decides.
        for count in 1..=parts.len() {
            let ancestor = prefix_name(count);
            let role = sources
                .iter()
                .find(|source| source.display_name == ancestor && source.delimiter == folder.delimiter)
                .and_then(|source| source.role)
                .filter(|role| is_mapping_role(*role));
            let Some(role) = role else { continue };
            if let Some(target) = layout
                .folders
                .iter()
                .find(|existing| existing.role == Some(role) && existing.selectable)
            {
                return Proposal {
                    base: Some(target.display_name.clone()),
                    parts: parts[count..].to_vec(),
                    by: MappedBy::Role,
                };
            }
            break;
        }
    }
    let base = (!layout.personal_prefix.is_empty() && !is_inbox(&parts[0])).then(|| {
        // The prefix ends with the delimiter already ("INBOX."), so the
        // first part is glued to it rather than joined.
        layout.personal_prefix.clone()
    });
    Proposal {
        base,
        parts,
        by: MappedBy::Name,
    }
}

/// Joins a proposal into a destination name, or says why it cannot be.
fn destination_name(
    folder: &SourceFolder,
    proposal: &Proposal,
    layout: &DestinationLayout,
) -> Result<String, MappingConflict> {
    let name = folder.display_name.as_str();
    if proposal.parts.iter().any(String::is_empty) {
        return Err(conflict(
            ConflictKind::InvalidName,
            &[name],
            format!(
                "The folder \"{name}\" has an empty part in its path. {}",
                map_hint(name)
            ),
        ));
    }
    let Some(delimiter) = layout.delimiter else {
        let nested = proposal.parts.len() + usize::from(proposal.base.is_some()) > 1;
        // A prefix that is glued on, not joined, is not a level.
        let glued = proposal.by == MappedBy::Name && proposal.base.is_some() && proposal.parts.len() == 1;
        if nested && !glued {
            return Err(conflict(
                ConflictKind::HierarchyNotRepresentable,
                &[name],
                format!(
                    "The destination has no folders inside folders, so \"{name}\" cannot keep its place in the \
                     hierarchy. {}",
                    map_hint(name)
                ),
            ));
        }
        return Ok(format!(
            "{}{}",
            proposal.base.clone().unwrap_or_default(),
            proposal.parts.concat()
        ));
    };
    if let Some(part) = proposal.parts.iter().find(|part| part.contains(delimiter)) {
        return Err(conflict(
            ConflictKind::NameContainsDelimiter,
            &[name],
            format!(
                "\"{part}\" in \"{name}\" contains \"{delimiter}\", which the destination uses to separate folder \
                 levels: the folder would end up split into more levels than it has. {}",
                map_hint(name)
            ),
        ));
    }
    let joined = proposal.parts.join(&delimiter.to_string());
    Ok(match &proposal.base {
        None => joined,
        Some(base) if proposal.parts.is_empty() => base.clone(),
        // A personal prefix already ends with the delimiter.
        Some(base) if proposal.by == MappedBy::Name || base.ends_with(delimiter) => format!("{base}{joined}"),
        Some(base) => format!("{base}{delimiter}{joined}"),
    })
}

/// Maps every folder of `sources` to a destination folder.
///
/// `sources` are the archived folders being restored (only those: a
/// folder left out of the restore takes part in nothing here). The
/// outcome has a mapping for each folder that could be mapped and a
/// conflict for each problem. The order of both follows `sources`.
#[must_use]
pub fn map_folders(sources: &[SourceFolder], layout: &DestinationLayout, rules: &MappingRules) -> MappingOutcome {
    let mut outcome = MappingOutcome::default();

    for rule in &rules.explicit {
        if !sources.iter().any(|source| source.display_name == rule.source) {
            outcome.conflicts.push(conflict(
                ConflictKind::UnknownSource,
                &[rule.source.as_str()],
                format!(
                    "The mapping for \"{}\" matches no folder that is being restored. Check the spelling: the \
                     name must be the folder's full name as the plan shows it.",
                    rule.source
                ),
            ));
        }
    }

    for (index, folder) in sources.iter().enumerate() {
        let name = folder.display_name.as_str();
        let proposal = propose(folder, sources, layout, rules);
        if !folder.name_is_exact && proposal.by != MappedBy::Explicit {
            outcome.conflicts.push(conflict(
                ConflictKind::NameNotReadable,
                &[name],
                format!(
                    "The name of the folder shown as \"{name}\" could not be decoded, so MailSave does not know \
                     what to call it at the destination. {}",
                    map_hint(name)
                ),
            ));
            continue;
        }
        let destination = match destination_name(folder, &proposal, layout) {
            Ok(destination) => destination,
            Err(problem) => {
                outcome.conflicts.push(problem);
                continue;
            }
        };
        let existing = layout.folders.iter().find(|existing| {
            existing.display_name == destination || (is_inbox(&existing.display_name) && is_inbox(&destination))
        });
        let (wire, exists) = match existing {
            Some(existing) if !existing.selectable => {
                outcome.conflicts.push(conflict(
                    ConflictKind::DestinationNotSelectable,
                    &[name],
                    format!(
                        "The destination has a folder \"{destination}\" that can hold other folders but no \
                         messages, so the mail of \"{name}\" cannot go there. {}",
                        map_hint(name)
                    ),
                ));
                continue;
            }
            Some(existing) => (existing.wire_name.clone(), true),
            None => match FolderWireName::new(utf7::encode(&destination)) {
                Ok(wire) if !destination.chars().any(char::is_control) => (wire, false),
                _ => {
                    outcome.conflicts.push(conflict(
                        ConflictKind::InvalidName,
                        &[name],
                        format!(
                            "\"{destination}\" cannot be used as a folder name at the destination. {}",
                            map_hint(name)
                        ),
                    ));
                    continue;
                }
            },
        };
        if !exists {
            if let Some(blocker) = blocking_parent(&destination, layout) {
                outcome.conflicts.push(conflict(
                    ConflictKind::ParentCannotHoldFolders,
                    &[name],
                    format!(
                        "The destination's folder \"{blocker}\" cannot have folders inside it, so \
                         \"{destination}\" cannot be created. {}",
                        map_hint(name)
                    ),
                ));
                continue;
            }
            let folded = fold(&destination);
            let twin = layout
                .folders
                .iter()
                .find(|existing| fold(&existing.display_name) == folded);
            if let (Some(twin), true) = (twin, proposal.by != MappedBy::Explicit) {
                outcome.conflicts.push(conflict(
                    ConflictKind::LookAlike,
                    &[name],
                    format!(
                        "\"{name}\" would become a new folder \"{destination}\", but the destination already has \
                         \"{}\", which differs only in letter case or in how its characters are spelled. Say \
                         which one you mean with --map \"{name}={}\", or give another name.",
                        twin.display_name, twin.display_name
                    ),
                ));
                continue;
            }
        }
        outcome.mappings.push(FolderMapping {
            source_index: index,
            destination_wire: wire,
            destination_display: destination,
            exists,
            by: proposal.by,
        });
    }

    remove_collisions(sources, &mut outcome);
    outcome
}

/// The nearest existing parent of `destination` that cannot hold folders.
fn blocking_parent<'l>(destination: &str, layout: &'l DestinationLayout) -> Option<&'l str> {
    let delimiter = layout.delimiter?;
    let mut rest = destination;
    while let Some((parent, _)) = rest.rsplit_once(delimiter) {
        if let Some(existing) = layout.folders.iter().find(|existing| existing.display_name == parent) {
            return existing.no_inferiors.then_some(existing.display_name.as_str());
        }
        rest = parent;
    }
    None
}

/// Takes out mappings that share a destination, or whose destinations
/// look alike, unless every one of them was written explicitly.
fn remove_collisions(sources: &[SourceFolder], outcome: &mut MappingOutcome) {
    let mut by_fold: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (position, mapping) in outcome.mappings.iter().enumerate() {
        by_fold
            .entry(fold(&mapping.destination_display))
            .or_default()
            .push(position);
    }
    let mut dropped: Vec<usize> = Vec::new();
    for positions in by_fold.values().filter(|positions| positions.len() > 1) {
        let group: Vec<&FolderMapping> = positions.iter().map(|position| &outcome.mappings[*position]).collect();
        if group.iter().all(|mapping| mapping.by == MappedBy::Explicit) {
            continue;
        }
        let names: Vec<&str> = group
            .iter()
            .map(|mapping| sources[mapping.source_index].display_name.as_str())
            .collect();
        let same_folder = group
            .iter()
            .all(|mapping| mapping.destination_wire == group[0].destination_wire);
        let listed = names
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(" and ");
        let (kind, message) = if same_folder {
            (
                ConflictKind::TwoIntoOne,
                format!(
                    "{listed} would both go to the destination folder \"{}\". MailSave does not merge folders \
                     by itself. Give each its own destination with --map, or map each of them to the same \
                     folder explicitly if merging is what you want.",
                    group[0].destination_display
                ),
            )
        } else {
            (
                ConflictKind::LookAlike,
                format!(
                    "{listed} would go to destination folders whose names differ only in letter case or in how \
                     the same characters are spelled, which many servers and mail programs cannot tell apart. \
                     Give each a destination with --map (the same names again, if the destination really keeps \
                     them apart)."
                ),
            )
        };
        outcome.conflicts.push(conflict(kind, &names, message));
        dropped.extend(positions);
    }
    dropped.sort_unstable();
    for position in dropped.into_iter().rev() {
        outcome.mappings.remove(position);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str, delimiter: Option<char>) -> SourceFolder {
        SourceFolder {
            wire_name: FolderWireName::new(utf7::encode(name)).unwrap(),
            display_name: name.to_owned(),
            delimiter,
            role: None,
            name_is_exact: true,
        }
    }

    fn with_role(mut folder: SourceFolder, role: SpecialUse) -> SourceFolder {
        folder.role = Some(role);
        folder
    }

    fn existing(name: &str) -> DestinationFolder {
        DestinationFolder {
            wire_name: FolderWireName::new(utf7::encode(name)).unwrap(),
            display_name: name.to_owned(),
            selectable: true,
            no_inferiors: false,
            role: None,
        }
    }

    fn layout(delimiter: Option<char>, folders: Vec<DestinationFolder>) -> DestinationLayout {
        DestinationLayout {
            folders,
            delimiter,
            personal_prefix: String::new(),
        }
    }

    fn rules(explicit: &[(&str, &str)]) -> MappingRules {
        MappingRules {
            explicit: explicit
                .iter()
                .map(|(source, destination)| ExplicitMap {
                    source: (*source).to_owned(),
                    destination: (*destination).to_owned(),
                })
                .collect(),
            ..MappingRules::default()
        }
    }

    fn names(outcome: &MappingOutcome) -> Vec<(&str, bool, MappedBy)> {
        outcome
            .mappings
            .iter()
            .map(|mapping| (mapping.destination_display.as_str(), mapping.exists, mapping.by))
            .collect()
    }

    fn kinds(outcome: &MappingOutcome) -> Vec<ConflictKind> {
        outcome.conflicts.iter().map(|conflict| conflict.kind).collect()
    }

    #[test]
    fn the_same_names_are_used_and_the_delimiter_is_translated() {
        let sources = [
            source("inbox", Some('/')),
            source("Work/Reports/2019", Some('/')),
            source("Caf\u{e9}", Some('/')),
        ];
        let destination = layout(Some('.'), vec![existing("INBOX")]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert!(outcome.conflicts.is_empty(), "{:?}", outcome.conflicts);
        assert_eq!(
            names(&outcome),
            [
                ("INBOX", true, MappedBy::Inbox),
                ("Work.Reports.2019", false, MappedBy::Name),
                ("Caf\u{e9}", false, MappedBy::Name),
            ]
        );
        // A new folder's wire name is modified UTF-7; INBOX is the
        // destination's own.
        assert_eq!(outcome.mappings[0].destination_wire.as_bytes(), b"INBOX");
        assert_eq!(outcome.mappings[2].destination_wire.as_bytes(), b"Caf&AOk-");
        assert_eq!(outcome.mappings[1].source_index, 1);
    }

    #[test]
    fn a24_a_name_with_the_destinations_delimiter_needs_an_explicit_rule() {
        let sources = [source("Projects/v1.0/Notes", Some('/')), source("Plain", Some('/'))];
        let destination = layout(Some('.'), vec![]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert_eq!(kinds(&outcome), [ConflictKind::NameContainsDelimiter]);
        assert_eq!(outcome.conflicts[0].folders, ["Projects/v1.0/Notes"]);
        assert!(outcome.conflicts[0].message.contains("--map \"Projects/v1.0/Notes="));
        // The other folder is still mapped.
        assert_eq!(names(&outcome), [("Plain", false, MappedBy::Name)]);

        let resolved = map_folders(
            &sources,
            &destination,
            &rules(&[("Projects/v1.0/Notes", "Projects.v1-0.Notes")]),
        );
        assert!(resolved.conflicts.is_empty());
        assert_eq!(resolved.mappings[0].destination_display, "Projects.v1-0.Notes");
        assert_eq!(resolved.mappings[0].by, MappedBy::Explicit);
    }

    #[test]
    fn a24_a_flat_destination_never_gets_a_flattened_hierarchy() {
        let sources = [source("Top", Some('/')), source("Top/Inner", Some('/'))];
        let flat = layout(None, vec![]);
        let outcome = map_folders(&sources, &flat, &MappingRules::default());
        assert_eq!(kinds(&outcome), [ConflictKind::HierarchyNotRepresentable]);
        assert_eq!(names(&outcome), [("Top", false, MappedBy::Name)]);
        let resolved = map_folders(&sources, &flat, &rules(&[("Top/Inner", "Top Inner")]));
        assert!(resolved.conflicts.is_empty());
        assert_eq!(resolved.mappings[1].destination_display, "Top Inner");
    }

    #[test]
    fn a24_case_and_unicode_collisions_need_explicit_rules() {
        // "é" as one character and as "e" plus a combining accent.
        let composed = "Caf\u{e9}";
        let decomposed = "Cafe\u{301}";
        let sources = [
            source("Lists", Some('/')),
            source("lists", Some('/')),
            source(composed, Some('/')),
            source(decomposed, Some('/')),
            source("Other", Some('/')),
        ];
        let destination = layout(Some('/'), vec![]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert_eq!(kinds(&outcome), [ConflictKind::LookAlike, ConflictKind::LookAlike]);
        assert_eq!(names(&outcome), [("Other", false, MappedBy::Name)]);
        let all: Vec<&String> = outcome.conflicts.iter().flat_map(|c| &c.folders).collect();
        // Groups are reported in the order of their folded names.
        assert_eq!(all, [composed, decomposed, "Lists", "lists"]);

        // Explicit rules for every folder of a group settle it, also with
        // the same names again.
        let resolved = map_folders(
            &sources,
            &destination,
            &rules(&[
                ("Lists", "Lists"),
                ("lists", "lists-lowercase"),
                (composed, composed),
                (decomposed, "Cafe (old)"),
            ]),
        );
        assert!(resolved.conflicts.is_empty(), "{:?}", resolved.conflicts);
        assert_eq!(resolved.mappings.len(), 5);
    }

    #[test]
    fn a24_a_new_folder_that_looks_like_an_existing_one_needs_a_decision() {
        let sources = [source("projects", Some('/'))];
        let destination = layout(Some('/'), vec![existing("Projects")]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert_eq!(kinds(&outcome), [ConflictKind::LookAlike]);
        assert!(outcome.conflicts[0].message.contains("--map \"projects=Projects\""));
        assert!(outcome.mappings.is_empty());

        let into_existing = map_folders(&sources, &destination, &rules(&[("projects", "Projects")]));
        assert_eq!(names(&into_existing), [("Projects", true, MappedBy::Explicit)]);
        let kept_apart = map_folders(&sources, &destination, &rules(&[("projects", "projects")]));
        assert_eq!(names(&kept_apart), [("projects", false, MappedBy::Explicit)]);
    }

    #[test]
    fn a24_two_folders_are_merged_only_by_explicit_consent() {
        let sources = [source("A", Some('/')), source("B", Some('/')), source("C", Some('/'))];
        let destination = layout(Some('/'), vec![existing("Merged")]);
        // One explicit rule sends A where B goes by name.
        let outcome = map_folders(&sources, &destination, &rules(&[("A", "B")]));
        assert_eq!(kinds(&outcome), [ConflictKind::TwoIntoOne]);
        assert_eq!(outcome.conflicts[0].folders, ["A", "B"]);
        assert_eq!(names(&outcome), [("C", false, MappedBy::Name)]);

        let merged = map_folders(&sources, &destination, &rules(&[("A", "Merged"), ("B", "Merged")]));
        assert!(merged.conflicts.is_empty());
        assert_eq!(merged.mappings[0].destination_wire, merged.mappings[1].destination_wire);
        assert!(merged.mappings[0].exists);
    }

    #[test]
    fn a24_non_selectable_folders_at_the_destination_need_a_decision() {
        let sources = [source("Parent", Some('/')), source("Leaf/Child", Some('/'))];
        let mut parent_only = existing("Parent");
        parent_only.selectable = false;
        let mut leaf = existing("Leaf");
        leaf.no_inferiors = true;
        let destination = layout(Some('/'), vec![parent_only, leaf]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert_eq!(
            kinds(&outcome),
            [
                ConflictKind::DestinationNotSelectable,
                ConflictKind::ParentCannotHoldFolders
            ]
        );
        assert!(outcome.mappings.is_empty());
        let resolved = map_folders(
            &sources,
            &destination,
            &rules(&[("Parent", "Parent mail"), ("Leaf/Child", "Leaf Child")]),
        );
        assert!(resolved.conflicts.is_empty());
    }

    #[test]
    fn a_name_that_could_not_be_decoded_needs_an_explicit_rule() {
        let mut odd = source("Caf\u{fffd}", Some('/'));
        odd.name_is_exact = false;
        let destination = layout(Some('/'), vec![]);
        let outcome = map_folders(std::slice::from_ref(&odd), &destination, &MappingRules::default());
        assert_eq!(kinds(&outcome), [ConflictKind::NameNotReadable]);
        let resolved = map_folders(&[odd], &destination, &rules(&[("Caf\u{fffd}", "Cafe")]));
        assert_eq!(names(&resolved), [("Cafe", false, MappedBy::Explicit)]);
    }

    #[test]
    fn roles_pre_fill_the_mapping_and_carry_child_folders() {
        let sources = [
            with_role(source("Sent", Some('/')), SpecialUse::Sent),
            source("Sent/2019", Some('/')),
            with_role(source("Bin", Some('/')), SpecialUse::Trash),
            with_role(source("Everything", Some('/')), SpecialUse::All),
        ];
        let mut sent_items = existing("Sent Items");
        sent_items.role = Some(SpecialUse::Sent);
        let destination = layout(Some('/'), vec![existing("INBOX"), sent_items]);
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert!(outcome.conflicts.is_empty(), "{:?}", outcome.conflicts);
        assert_eq!(
            names(&outcome),
            [
                ("Sent Items", true, MappedBy::Role),
                ("Sent Items/2019", false, MappedBy::Role),
                // The destination has no Trash role: the name is kept.
                ("Bin", false, MappedBy::Name),
                // "All" is not a role that maps.
                ("Everything", false, MappedBy::Name),
            ]
        );

        let off = MappingRules {
            use_roles: false,
            ..MappingRules::default()
        };
        let by_name = map_folders(&sources, &destination, &off);
        assert_eq!(by_name.mappings[0].destination_display, "Sent");
    }

    #[test]
    fn a_new_root_takes_everything_including_the_inbox() {
        let sources = [
            source("INBOX", Some('/')),
            with_role(source("Sent", Some('/')), SpecialUse::Sent),
            source("A/B", Some('/')),
        ];
        let mut sent_items = existing("Sent Items");
        sent_items.role = Some(SpecialUse::Sent);
        let destination = layout(Some('.'), vec![existing("INBOX"), sent_items]);
        let under_root = MappingRules {
            root: Some("Restored Mail".to_owned()),
            ..MappingRules::default()
        };
        let outcome = map_folders(&sources, &destination, &under_root);
        assert!(outcome.conflicts.is_empty(), "{:?}", outcome.conflicts);
        assert_eq!(
            names(&outcome),
            [
                ("Restored Mail.INBOX", false, MappedBy::Root),
                ("Restored Mail.Sent", false, MappedBy::Root),
                ("Restored Mail.A.B", false, MappedBy::Root),
            ]
        );
    }

    #[test]
    fn a_parent_rule_carries_its_children_and_the_nearest_parent_wins() {
        let sources = [
            source("Work", Some('/')),
            source("Work/2019", Some('/')),
            source("Work/2019/Q1", Some('/')),
        ];
        let destination = layout(Some('.'), vec![]);
        let outcome = map_folders(
            &sources,
            &destination,
            &rules(&[("Work", "Office"), ("Work/2019", "Archive.Nineteen")]),
        );
        assert!(outcome.conflicts.is_empty(), "{:?}", outcome.conflicts);
        assert_eq!(
            names(&outcome),
            [
                ("Office", false, MappedBy::Explicit),
                ("Archive.Nineteen", false, MappedBy::Explicit),
                ("Archive.Nineteen.Q1", false, MappedBy::ParentRule),
            ]
        );
    }

    #[test]
    fn a_personal_prefix_is_put_in_front_of_new_names_but_not_of_the_inbox() {
        let sources = [source("INBOX", Some('/')), source("Work/Reports", Some('/'))];
        let mut destination = layout(Some('.'), vec![existing("INBOX")]);
        destination.personal_prefix = "INBOX.".to_owned();
        let outcome = map_folders(&sources, &destination, &MappingRules::default());
        assert_eq!(
            names(&outcome),
            [
                ("INBOX", true, MappedBy::Inbox),
                ("INBOX.Work.Reports", false, MappedBy::Name)
            ]
        );
        let rooted = MappingRules {
            root: Some("Old".to_owned()),
            ..MappingRules::default()
        };
        let outcome = map_folders(&sources, &destination, &rooted);
        assert_eq!(outcome.mappings[1].destination_display, "INBOX.Old.Work.Reports");
    }

    #[test]
    fn a_rule_for_a_folder_that_is_not_restored_is_reported_and_bad_names_are_refused() {
        let sources = [source("A", Some('/')), source("B//C", Some('/'))];
        let destination = layout(Some('/'), vec![]);
        let outcome = map_folders(
            &sources,
            &destination,
            &rules(&[("Missing", "X"), ("A", "bad\u{7}name")]),
        );
        assert_eq!(
            kinds(&outcome),
            [
                ConflictKind::UnknownSource,
                ConflictKind::InvalidName,
                ConflictKind::InvalidName
            ]
        );
        assert!(outcome.mappings.is_empty());
    }

    #[test]
    fn rules_are_parsed_from_text_and_words_are_stable() {
        assert_eq!(
            ExplicitMap::parse(" Old/Name = New Name ").unwrap(),
            ExplicitMap {
                source: "Old/Name".into(),
                destination: "New Name".into()
            }
        );
        assert_eq!(ExplicitMap::parse("a=b=c").unwrap().destination, "b=c");
        for bad in ["nothing", "=x", "x=", " = "] {
            assert!(ExplicitMap::parse(bad).unwrap_err().contains("not a folder mapping"));
        }
        assert!(MappingRules::default().use_roles);
        let by = [
            MappedBy::Explicit,
            MappedBy::ParentRule,
            MappedBy::Root,
            MappedBy::Inbox,
            MappedBy::Role,
            MappedBy::Name,
        ];
        let words: std::collections::BTreeSet<&str> = by.iter().map(|by| by.as_str()).collect();
        assert_eq!(words.len(), by.len());
        assert_eq!(serde_json::to_string(&MappedBy::ParentRule).unwrap(), "\"parent_rule\"");
        let kinds = [
            ConflictKind::NameContainsDelimiter,
            ConflictKind::HierarchyNotRepresentable,
            ConflictKind::TwoIntoOne,
            ConflictKind::LookAlike,
            ConflictKind::DestinationNotSelectable,
            ConflictKind::ParentCannotHoldFolders,
            ConflictKind::NameNotReadable,
            ConflictKind::InvalidName,
            ConflictKind::UnknownSource,
        ];
        for kind in kinds {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{}\"", kind.as_str()));
        }
    }
}
