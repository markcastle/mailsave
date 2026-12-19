//! Folders as a server lists them.
//!
//! A folder has two names. The **wire name** is the exact bytes the server
//! sent; it is the folder's identity and the only thing ever sent back to
//! the server (specification IM-4, LG-6). The **display name** is what a
//! person reads. Normally it is the wire name decoded from modified UTF-7.
//! When the server sent something else (raw UTF-8, Latin-1), the display
//! name is a best-effort reading and [`NameEncoding`] says so, so the user
//! can be asked to confirm a destination name.
//!
//! This module also works out each folder's **role** (Sent, Drafts, Trash,
//! Junk, Archive), which pre-fills folder mapping (IM-12). The sources, best
//! first, are recorded in [`RoleSource`]:
//!
//! 1. SPECIAL-USE attributes (RFC 6154) on the plain `LIST` response.
//! 2. `XLIST`, the pre-standard form on old Gmail and Exchange servers.
//! 3. Well-known folder names such as "Sent Items". These are suggestions
//!    only and are never stored in an archive as if the server had said so.
//!
//! Everything here is plain data and pure functions. The commands are sent
//! by [`super::session`].

use std::collections::BTreeSet;

use crate::archive::{Flags, FolderWireName, MAX_FLAGS, MAX_FOLDER_NAME_BYTES, NewFolder, SpecialUse};

use super::utf7;

/// How a folder's wire name was turned into its display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NameEncoding {
    /// Valid modified UTF-7 (which includes plain ASCII). The display name
    /// is exact, and encoding it again gives back the wire name's meaning.
    ModifiedUtf7,
    /// Not modified UTF-7, but valid UTF-8 with non-ASCII characters. Some
    /// servers send this without having been asked to (RFC 6855 would
    /// require `ENABLE UTF8=ACCEPT` first). The display name is very likely
    /// right, but the user should confirm a destination name (LG-6).
    RawUtf8,
    /// Neither. The display name is a lossy reading in which each byte that
    /// could not be understood is shown as U+FFFD. The user must confirm a
    /// destination name (LG-6).
    Undecodable,
}

/// Where a folder's role came from, best source first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RoleSource {
    /// A SPECIAL-USE attribute on the `LIST` response (RFC 6154).
    SpecialUse,
    /// An attribute on the `XLIST` response.
    Xlist,
    /// The folder's name looks like a well-known one. A suggestion only.
    NameHeuristic,
}

/// A folder's role and how it was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FolderRole {
    /// The role.
    pub role: SpecialUse,
    /// How it was found.
    pub source: RoleSource,
}

/// Which part of the server's name space a folder belongs to (RFC 2342).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamespaceKind {
    /// The account's own folders. Also used for every folder when the
    /// server has no `NAMESPACE` support.
    Personal,
    /// Other users' folders that this account may see.
    OtherUsers,
    /// Shared or public folders.
    Shared,
}

/// One entry of a `NAMESPACE` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceEntry {
    /// The prefix all folder names in this namespace start with, as wire
    /// bytes. Often empty for the personal namespace.
    pub prefix: Vec<u8>,
    /// The hierarchy delimiter, or `None` for a flat namespace.
    pub delimiter: Option<char>,
}

/// The server's namespaces (RFC 2342).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Namespaces {
    /// The account's own folders.
    pub personal: Vec<NamespaceEntry>,
    /// Other users' folders.
    pub other_users: Vec<NamespaceEntry>,
    /// Shared folders.
    pub shared: Vec<NamespaceEntry>,
}

impl Namespaces {
    /// The namespace `wire_name` falls in: that of the longest prefix it
    /// starts with. A name matching no prefix counts as personal.
    #[must_use]
    pub fn kind_of(&self, wire_name: &[u8]) -> NamespaceKind {
        let groups = [
            (NamespaceKind::Personal, &self.personal),
            (NamespaceKind::OtherUsers, &self.other_users),
            (NamespaceKind::Shared, &self.shared),
        ];
        let mut best: Option<(usize, NamespaceKind)> = None;
        for (kind, entries) in groups {
            for entry in entries {
                let longer = best.is_none_or(|(length, _)| entry.prefix.len() > length);
                if wire_name.starts_with(&entry.prefix) && longer {
                    best = Some((entry.prefix.len(), kind));
                }
            }
        }
        best.map_or(NamespaceKind::Personal, |(_, kind)| kind)
    }
}

/// A folder as the server listed it.
///
/// It converts without loss into the archive's [`NewFolder`] with
/// [`RemoteFolder::to_new_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    /// The exact bytes of the name as the server sent it. Use this, and only
    /// this, to open the folder. `INBOX` is always spelled in capitals,
    /// because that one name is case-insensitive (IM-6).
    pub wire_name: FolderWireName,
    /// The name for people.
    pub display_name: String,
    /// How the display name was obtained.
    pub name_encoding: NameEncoding,
    /// The hierarchy delimiter, or `None` if the server reported none.
    pub delimiter: Option<char>,
    /// The name attributes as sent, such as `\HasChildren` or `\Noselect`.
    pub attributes: Flags,
    /// False if the server marked the folder `\Noselect` or `\NonExistent`:
    /// it is a parent in the hierarchy only and must not be opened (IM-8).
    pub selectable: bool,
    /// The folder's role, if one was found.
    pub role: Option<FolderRole>,
    /// Which namespace the folder is in.
    pub namespace: NamespaceKind,
}

impl RemoteFolder {
    /// The folder in the form an archive stores.
    ///
    /// The wire name, display name, delimiter and attributes are carried
    /// over unchanged. The role is carried over only when the server
    /// declared it ([`RoleSource::SpecialUse`] or [`RoleSource::Xlist`]): a
    /// role guessed from the name is a suggestion for the mapping screen,
    /// not a fact about the source.
    #[must_use]
    pub fn to_new_folder(&self) -> NewFolder {
        NewFolder {
            wire_name: self.wire_name.clone(),
            display_name: self.display_name.clone(),
            delimiter: self.delimiter,
            attributes: self.attributes.clone(),
            special_use: self
                .role
                .filter(|role| role.source != RoleSource::NameHeuristic)
                .map(|role| role.role),
        }
    }
}

/// The result of listing an account's folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderListing {
    /// Every folder the server listed, in the server's order, including
    /// non-selectable parents.
    pub folders: Vec<RemoteFolder>,
    /// The server's namespaces, or `None` if it does not support
    /// `NAMESPACE` (a normal situation on old servers, LG-1).
    pub namespaces: Option<Namespaces>,
}

/// The display name for a wire name, and how it was obtained.
///
/// The result is never empty for a non-empty wire name and never longer
/// than the archive's limit for a display name; a lossy reading that would
/// be longer is cut at a character boundary.
#[must_use]
pub fn display_name(wire_name: &[u8]) -> (String, NameEncoding) {
    if let Ok(name) = utf7::decode(wire_name) {
        return (name, NameEncoding::ModifiedUtf7);
    }
    match std::str::from_utf8(wire_name) {
        // Valid UTF-8 that is not valid modified UTF-7. If it has non-ASCII
        // characters the server sent raw UTF-8. If it is pure ASCII it is a
        // broken shift sequence (such as "&AOk"), and the bytes are shown as
        // they are.
        Ok(text) if !text.is_ascii() => (text.to_owned(), NameEncoding::RawUtf8),
        Ok(text) => (text.to_owned(), NameEncoding::Undecodable),
        Err(_) => {
            let mut lossy = String::from_utf8_lossy(wire_name).into_owned();
            if lossy.len() > MAX_FOLDER_NAME_BYTES {
                let mut end = MAX_FOLDER_NAME_BYTES;
                while !lossy.is_char_boundary(end) {
                    end -= 1;
                }
                lossy.truncate(end);
            }
            (lossy, NameEncoding::Undecodable)
        }
    }
}

/// One line of a LIST or XLIST response, from either parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListEntry {
    /// The name attributes as text. Entries that are not text were dropped.
    pub attributes: Vec<String>,
    /// The hierarchy delimiter.
    pub delimiter: Option<char>,
    /// The name bytes.
    pub name: Vec<u8>,
}

/// Builds a folder from a list entry.
///
/// Returns `None` if the name is empty or longer than the archive allows.
/// The caller records that as a skipped folder.
pub(crate) fn folder_from_entry(entry: &ListEntry, namespaces: Option<&Namespaces>) -> Option<RemoteFolder> {
    // INBOX is the one case-insensitive name (RFC 3501 section 5.1). It is
    // normalised so that "Inbox" and "INBOX" are one folder identity.
    let name = if entry.name.eq_ignore_ascii_case(b"INBOX") {
        b"INBOX".to_vec()
    } else {
        entry.name.clone()
    };
    let wire_name = FolderWireName::new(name).ok()?;
    let (display_name, name_encoding) = display_name(wire_name.as_bytes());
    let selectable = !entry
        .attributes
        .iter()
        .any(|a| a.eq_ignore_ascii_case("\\Noselect") || a.eq_ignore_ascii_case("\\NonExistent"));
    let role = role_from_attributes(&entry.attributes).map(|role| FolderRole {
        role,
        source: RoleSource::SpecialUse,
    });
    let namespace = namespaces.map_or(NamespaceKind::Personal, |all| all.kind_of(wire_name.as_bytes()));
    Some(RemoteFolder {
        wire_name,
        display_name,
        name_encoding,
        delimiter: entry.delimiter,
        attributes: attributes_as_flags(&entry.attributes),
        selectable,
        role,
        namespace,
    })
}

/// Keeps the attributes that the archive's [`Flags`] can hold. An attribute
/// with white space or a control character, or beyond the count limit,
/// cannot be stored and is left out; real servers do not send such things.
fn attributes_as_flags(attributes: &[String]) -> Flags {
    let valid: BTreeSet<&str> = attributes
        .iter()
        .map(String::as_str)
        .filter(|attribute| Flags::new([*attribute]).is_ok())
        .take(MAX_FLAGS)
        .collect();
    Flags::new(valid).unwrap_or_default()
}

/// The role named by a SPECIAL-USE attribute (RFC 6154 section 2), if any.
pub(crate) fn role_from_attributes(attributes: &[String]) -> Option<SpecialUse> {
    attributes
        .iter()
        .find_map(|attribute| match attribute.to_ascii_lowercase().as_str() {
            "\\all" => Some(SpecialUse::All),
            "\\archive" => Some(SpecialUse::Archive),
            "\\drafts" => Some(SpecialUse::Drafts),
            "\\flagged" => Some(SpecialUse::Flagged),
            "\\junk" => Some(SpecialUse::Junk),
            "\\sent" => Some(SpecialUse::Sent),
            "\\trash" => Some(SpecialUse::Trash),
            _ => None,
        })
}

/// The role named by an XLIST attribute, if any.
///
/// XLIST predates RFC 6154 and uses some different names: `\Spam` for junk,
/// `\AllMail` for all mail and `\Starred` for flagged. `\Inbox` and
/// `\Important` have no equivalent role and are ignored.
pub(crate) fn role_from_xlist_attributes(attributes: &[String]) -> Option<SpecialUse> {
    role_from_attributes(attributes).or_else(|| {
        attributes
            .iter()
            .find_map(|attribute| match attribute.to_ascii_lowercase().as_str() {
                "\\spam" => Some(SpecialUse::Junk),
                "\\allmail" => Some(SpecialUse::All),
                "\\starred" => Some(SpecialUse::Flagged),
                _ => None,
            })
    })
}

/// Gives roles found by XLIST to the folders with the same wire names that
/// do not have one yet.
pub(crate) fn apply_xlist_roles(folders: &mut [RemoteFolder], xlist: &[ListEntry]) {
    for entry in xlist {
        let Some(role) = role_from_xlist_attributes(&entry.attributes) else {
            continue;
        };
        let name: &[u8] = if entry.name.eq_ignore_ascii_case(b"INBOX") {
            b"INBOX"
        } else {
            &entry.name
        };
        if let Some(folder) = folders.iter_mut().find(|folder| folder.wire_name.as_bytes() == name)
            && folder.role.is_none()
        {
            folder.role = Some(FolderRole {
                role,
                source: RoleSource::Xlist,
            });
        }
    }
}

/// Well-known folder names per role, in lower case (LG-1). English only:
/// they are a last resort and only ever a suggestion.
const WELL_KNOWN_NAMES: &[(SpecialUse, &[&str])] = &[
    (
        SpecialUse::Sent,
        &["sent", "sent items", "sent messages", "sent mail", "sent-mail"],
    ),
    (SpecialUse::Drafts, &["drafts", "draft"]),
    (
        SpecialUse::Trash,
        &["trash", "deleted items", "deleted messages", "bin"],
    ),
    (
        SpecialUse::Junk,
        &["junk", "spam", "junk e-mail", "junk email", "bulk mail"],
    ),
    (SpecialUse::Archive, &["archive", "archives"]),
];

/// Suggests roles from folder names, for roles no folder has yet.
///
/// A folder is considered only if it is selectable, in the personal
/// namespace, has no role, and sits at the top of the hierarchy or directly
/// under `INBOX` (where Courier and Cyrus keep everything). The first
/// matching folder in listing order gets the role, and each role is given
/// at most once.
pub(crate) fn apply_name_heuristics(folders: &mut [RemoteFolder]) {
    for (role, names) in WELL_KNOWN_NAMES {
        if folders
            .iter()
            .any(|folder| folder.role.is_some_and(|found| found.role == *role))
        {
            continue;
        }
        let candidate = folders.iter_mut().find(|folder| {
            folder.role.is_none()
                && folder.selectable
                && folder.namespace == NamespaceKind::Personal
                && top_level_leaf(folder).is_some_and(|leaf| names.contains(&leaf.to_lowercase().as_str()))
        });
        if let Some(folder) = candidate {
            folder.role = Some(FolderRole {
                role: *role,
                source: RoleSource::NameHeuristic,
            });
        }
    }
}

/// The folder's own name if it is at the top level or directly under
/// `INBOX`, else `None`.
fn top_level_leaf(folder: &RemoteFolder) -> Option<&str> {
    let name = folder.display_name.as_str();
    let Some(delimiter) = folder.delimiter else {
        return Some(name);
    };
    match name.split_once(delimiter) {
        None => Some(name),
        Some((parent, leaf)) if parent.eq_ignore_ascii_case("INBOX") && !leaf.contains(delimiter) => Some(leaf),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(attributes: &[&str], delimiter: Option<char>, name: &[u8]) -> ListEntry {
        ListEntry {
            attributes: attributes.iter().map(ToString::to_string).collect(),
            delimiter,
            name: name.to_vec(),
        }
    }

    fn folder(attributes: &[&str], name: &str) -> RemoteFolder {
        folder_from_entry(&entry(attributes, Some('/'), name.as_bytes()), None).unwrap()
    }

    fn role_of(folders: &[RemoteFolder], name: &str) -> Option<FolderRole> {
        folders.iter().find(|f| f.display_name == name).unwrap().role
    }

    #[test]
    fn display_names_say_how_they_were_obtained() {
        assert_eq!(display_name(b"INBOX"), ("INBOX".into(), NameEncoding::ModifiedUtf7));
        assert_eq!(
            display_name(b"Entw&APw-rfe"),
            ("Entwürfe".into(), NameEncoding::ModifiedUtf7)
        );
        // Corpus case 21: raw UTF-8.
        assert_eq!(display_name("Café".as_bytes()), ("Café".into(), NameEncoding::RawUtf8));
        // Corpus cases 07 and 08: Latin-1.
        assert_eq!(
            display_name(b"Caf\xe9"),
            ("Caf\u{fffd}".into(), NameEncoding::Undecodable)
        );
        // Corpus case 09: ASCII that is not valid modified UTF-7.
        assert_eq!(display_name(b"&AOk"), ("&AOk".into(), NameEncoding::Undecodable));
        assert_eq!(
            display_name(b"Bad&-x&Jjo!-"),
            ("Bad&-x&Jjo!-".into(), NameEncoding::Undecodable)
        );
    }

    #[test]
    fn a_lossy_display_name_is_cut_to_the_archive_limit_on_a_character_boundary() {
        // Each invalid byte becomes a three-byte replacement character.
        let wire = vec![0xe9u8; MAX_FOLDER_NAME_BYTES];
        let (name, encoding) = display_name(&wire);
        assert_eq!(encoding, NameEncoding::Undecodable);
        assert!(name.len() <= MAX_FOLDER_NAME_BYTES);
        assert_eq!(name.len(), MAX_FOLDER_NAME_BYTES / 3 * 3);
        assert!(name.chars().all(|c| c == '\u{fffd}'));
    }

    #[test]
    fn a_folder_keeps_its_wire_bytes_and_converts_to_the_archive_form_without_loss() {
        let listed = folder_from_entry(
            &entry(&["\\HasNoChildren", "\\Sent"], Some('.'), b"INBOX.Caf\xe9"),
            None,
        )
        .unwrap();
        assert_eq!(listed.wire_name.as_bytes(), b"INBOX.Caf\xe9");
        assert_eq!(listed.name_encoding, NameEncoding::Undecodable);
        assert!(listed.selectable);
        assert_eq!(listed.namespace, NamespaceKind::Personal);
        assert_eq!(
            listed.role,
            Some(FolderRole {
                role: SpecialUse::Sent,
                source: RoleSource::SpecialUse
            })
        );

        let stored = listed.to_new_folder();
        assert_eq!(stored.wire_name, listed.wire_name);
        assert_eq!(stored.display_name, listed.display_name);
        assert_eq!(stored.delimiter, Some('.'));
        assert_eq!(stored.attributes, listed.attributes);
        assert!(stored.attributes.contains("\\HasNoChildren"));
        assert_eq!(stored.special_use, Some(SpecialUse::Sent));
    }

    #[test]
    fn a_guessed_role_is_not_stored_as_if_the_server_declared_it() {
        let mut folders = vec![folder(&[], "Sent Items")];
        apply_name_heuristics(&mut folders);
        assert_eq!(folders[0].role.map(|r| r.source), Some(RoleSource::NameHeuristic));
        assert_eq!(folders[0].to_new_folder().special_use, None);
    }

    #[test]
    fn inbox_is_normalised_and_no_other_name_is() {
        assert_eq!(folder(&[], "inbox").wire_name.as_bytes(), b"INBOX");
        assert_eq!(folder(&[], "Inbox").display_name, "INBOX");
        assert_eq!(folder(&[], "inbox/Sub").wire_name.as_bytes(), b"inbox/Sub");
        assert_eq!(folder(&[], "Sent").wire_name.as_bytes(), b"Sent");
    }

    #[test]
    fn noselect_and_nonexistent_folders_are_not_selectable() {
        assert!(!folder(&["\\Noselect", "\\HasChildren"], "Archive").selectable);
        assert!(!folder(&["\\noselect"], "x").selectable);
        assert!(!folder(&["\\NonExistent"], "x").selectable);
        assert!(folder(&["\\HasChildren", "\\XVendorFlag"], "x").selectable);
    }

    #[test]
    fn names_that_cannot_be_represented_are_refused() {
        assert_eq!(folder_from_entry(&entry(&[], None, b""), None), None);
        let long = vec![b'a'; MAX_FOLDER_NAME_BYTES + 1];
        assert_eq!(folder_from_entry(&entry(&[], None, &long), None), None);
    }

    #[test]
    fn attributes_that_cannot_be_stored_are_left_out() {
        let listed = folder(&["\\HasChildren", "bad attr", "", "\\HasChildren"], "x");
        assert_eq!(listed.attributes.to_vec(), ["\\HasChildren"]);
        let many: Vec<String> = (0..MAX_FLAGS + 10).map(|n| format!("\\X{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(folder(&many, "x").attributes.iter().count(), MAX_FLAGS);
    }

    #[test]
    fn special_use_attributes_map_to_roles_in_any_case() {
        let cases = [
            ("\\All", SpecialUse::All),
            ("\\Archive", SpecialUse::Archive),
            ("\\DRAFTS", SpecialUse::Drafts),
            ("\\Flagged", SpecialUse::Flagged),
            ("\\junk", SpecialUse::Junk),
            ("\\Sent", SpecialUse::Sent),
            ("\\Trash", SpecialUse::Trash),
        ];
        for (attribute, role) in cases {
            assert_eq!(
                role_from_attributes(&["\\HasNoChildren".into(), attribute.into()]),
                Some(role)
            );
        }
        assert_eq!(
            role_from_attributes(&["\\HasNoChildren".into(), "\\Important".into()]),
            None
        );
        assert_eq!(role_from_xlist_attributes(&["\\Spam".into()]), Some(SpecialUse::Junk));
        assert_eq!(role_from_xlist_attributes(&["\\AllMail".into()]), Some(SpecialUse::All));
        assert_eq!(
            role_from_xlist_attributes(&["\\Starred".into()]),
            Some(SpecialUse::Flagged)
        );
        assert_eq!(role_from_xlist_attributes(&["\\Sent".into()]), Some(SpecialUse::Sent));
        assert_eq!(
            role_from_xlist_attributes(&["\\Inbox".into(), "\\Important".into()]),
            None
        );
    }

    #[test]
    fn xlist_roles_fill_gaps_by_wire_name_and_never_override() {
        let mut folders = vec![
            folder(&[], "INBOX"),
            folder(&[], "[Gmail]/Sent Mail"),
            folder(&["\\Trash"], "[Gmail]/Bin"),
            folder(&[], "Other"),
        ];
        let xlist = [
            entry(&["\\Inbox"], Some('/'), b"Inbox"),
            entry(&["\\Sent"], Some('/'), b"[Gmail]/Sent Mail"),
            entry(&["\\Spam"], Some('/'), b"[Gmail]/Bin"),
            entry(&["\\Drafts"], Some('/'), b"Not Listed"),
        ];
        apply_xlist_roles(&mut folders, &xlist);
        assert_eq!(role_of(&folders, "INBOX"), None);
        assert_eq!(
            role_of(&folders, "[Gmail]/Sent Mail"),
            Some(FolderRole {
                role: SpecialUse::Sent,
                source: RoleSource::Xlist
            })
        );
        assert_eq!(
            role_of(&folders, "[Gmail]/Bin"),
            Some(FolderRole {
                role: SpecialUse::Trash,
                source: RoleSource::SpecialUse
            })
        );
        assert_eq!(role_of(&folders, "Other"), None);
    }

    #[test]
    fn name_heuristics_only_suggest_for_missing_roles_and_top_level_folders() {
        let mut folders = vec![
            folder(&[], "INBOX"),
            folder(&["\\Sent"], "Outbox Copies"),
            folder(&[], "Sent"),
            folder(&[], "Deleted Items"),
            folder(&[], "Trash"),
            folder(&[], "INBOX/Drafts"),
            folder(&[], "Projects/Archive"),
            folder(&["\\Noselect"], "Junk"),
            folder(&[], "SPAM"),
            folder(&[], "INBOX/Old/Archive"),
        ];
        apply_name_heuristics(&mut folders);
        let heuristic = |role| {
            Some(FolderRole {
                role,
                source: RoleSource::NameHeuristic,
            })
        };
        // Sent is already declared by the server, so "Sent" gets nothing.
        assert_eq!(role_of(&folders, "Sent"), None);
        // The first match in listing order wins, and only one folder per role.
        assert_eq!(role_of(&folders, "Deleted Items"), heuristic(SpecialUse::Trash));
        assert_eq!(role_of(&folders, "Trash"), None);
        // Directly under INBOX counts as top level.
        assert_eq!(role_of(&folders, "INBOX/Drafts"), heuristic(SpecialUse::Drafts));
        // Deeper folders do not.
        assert_eq!(role_of(&folders, "Projects/Archive"), None);
        assert_eq!(role_of(&folders, "INBOX/Old/Archive"), None);
        // A non-selectable folder is skipped; the next candidate is used.
        assert_eq!(role_of(&folders, "Junk"), None);
        assert_eq!(role_of(&folders, "SPAM"), heuristic(SpecialUse::Junk));
    }

    #[test]
    fn name_heuristics_work_without_a_delimiter_and_skip_other_namespaces() {
        let mut flat = folder_from_entry(&entry(&[], None, b"Archives"), None).unwrap();
        let namespaces = Namespaces {
            personal: vec![NamespaceEntry {
                prefix: Vec::new(),
                delimiter: Some('/'),
            }],
            other_users: vec![NamespaceEntry {
                prefix: b"Other Users/".to_vec(),
                delimiter: Some('/'),
            }],
            shared: vec![NamespaceEntry {
                prefix: b"Public".to_vec(),
                delimiter: Some('/'),
            }],
        };
        let shared = folder_from_entry(&entry(&[], None, b"Public"), Some(&namespaces)).unwrap();
        assert_eq!(shared.namespace, NamespaceKind::Shared);
        flat.namespace = NamespaceKind::Personal;
        let mut folders = vec![
            RemoteFolder {
                display_name: "Drafts".into(),
                namespace: NamespaceKind::Shared,
                ..shared.clone()
            },
            flat,
        ];
        apply_name_heuristics(&mut folders);
        assert_eq!(folders[0].role, None);
        assert_eq!(folders[1].role.map(|r| r.role), Some(SpecialUse::Archive));
    }

    #[test]
    fn the_longest_matching_namespace_prefix_decides_the_kind() {
        let namespaces = Namespaces {
            personal: vec![NamespaceEntry {
                prefix: b"INBOX.".to_vec(),
                delimiter: Some('.'),
            }],
            other_users: vec![NamespaceEntry {
                prefix: b"user.".to_vec(),
                delimiter: Some('.'),
            }],
            shared: vec![
                NamespaceEntry {
                    prefix: Vec::new(),
                    delimiter: Some('.'),
                },
                NamespaceEntry {
                    prefix: b"shared.".to_vec(),
                    delimiter: Some('.'),
                },
            ],
        };
        assert_eq!(namespaces.kind_of(b"INBOX.Sent"), NamespaceKind::Personal);
        assert_eq!(namespaces.kind_of(b"user.bob.Sent"), NamespaceKind::OtherUsers);
        assert_eq!(namespaces.kind_of(b"shared.all"), NamespaceKind::Shared);
        // Only the empty shared prefix matches.
        assert_eq!(namespaces.kind_of(b"elsewhere"), NamespaceKind::Shared);
        // No namespace at all matches: personal.
        assert_eq!(Namespaces::default().kind_of(b"x"), NamespaceKind::Personal);
    }
}
