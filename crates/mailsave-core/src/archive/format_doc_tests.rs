//! Keeps `docs/ARCHIVE_FORMAT.md` honest.
//!
//! The format document is normative and ships with every release (AF-4).
//! These tests fail when the code and the document drift apart in the places
//! where drift would mislead someone reading an archive by hand: the schema,
//! the manifest example, the journal examples and the published limits.

use super::journal::Entry;
use super::manifest::Manifest;
use super::schema;

const DOCUMENT: &str = include_str!("../../../../docs/ARCHIVE_FORMAT.md");

/// The fenced code blocks of the document with the given language tag.
fn code_blocks(language: &str) -> Vec<&'static str> {
    let opening = format!("```{language}\n");
    DOCUMENT
        .split(opening.as_str())
        .skip(1)
        .filter_map(|rest| rest.split("\n```").next())
        .collect()
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_documented_schema_is_the_schema() {
    let documented = code_blocks("sql")
        .into_iter()
        .find(|block| block.contains("CREATE TABLE archive_meta"))
        .unwrap();
    assert_eq!(squeeze(documented), squeeze(schema::MIGRATION_1));
}

#[test]
fn the_documented_manifest_is_valid() {
    let example = code_blocks("json")
        .into_iter()
        .find(|block| block.contains("\"format\""))
        .unwrap();
    let manifest = Manifest::parse(example.as_bytes()).unwrap();
    // The document shows the exact bytes the writer produces.
    assert_eq!(manifest.to_json().trim(), example.trim());
}

#[test]
fn the_documented_journal_lines_are_valid_and_cover_every_type() {
    let block = code_blocks("json")
        .into_iter()
        .find(|block| block.contains("\"run_begin\""))
        .unwrap();
    let mut kinds = Vec::new();
    for example in block.split("\n\n") {
        let entry: Entry = serde_json::from_str(example).unwrap();
        assert_eq!(entry.validate(), Ok(()), "{example}");
        // The example must use the writer's own field order and spelling.
        assert_eq!(serde_json::to_string(&entry).unwrap(), example.replace("\n ", ""));
        kinds.push(match entry {
            Entry::RunBegin(_) => "run_begin",
            Entry::Folder(_) => "folder",
            Entry::ScanBegin(_) => "scan_begin",
            Entry::Message(_) => "message",
            Entry::Flags(_) => "flags",
            Entry::ScanEnd(_) => "scan_end",
            Entry::RunEnd(_) => "run_end",
        });
    }
    assert_eq!(
        kinds,
        [
            "run_begin",
            "folder",
            "scan_begin",
            "message",
            "flags",
            "scan_end",
            "run_end"
        ]
    );
}

#[test]
fn the_documented_limits_are_the_limits() {
    use super::{
        MAX_ACCOUNT_FIELD_BYTES, MAX_FLAG_BYTES, MAX_FLAGS, MAX_FOLDER_NAME_BYTES, MAX_JOURNAL_LINE_BYTES,
        MAX_MANIFEST_BYTES, MAX_MESSAGE_ID_HINT_BYTES, MAX_NOTE_BYTES, MAX_WARNINGS,
    };
    assert_eq!(MAX_MANIFEST_BYTES, 65_536);
    assert_eq!(MAX_FOLDER_NAME_BYTES, 4_096);
    assert_eq!((MAX_FLAG_BYTES, MAX_FLAGS), (255, 256));
    assert_eq!(MAX_MESSAGE_ID_HINT_BYTES, 1_024);
    assert_eq!(MAX_ACCOUNT_FIELD_BYTES, 1_024);
    assert_eq!((MAX_NOTE_BYTES, MAX_WARNINGS), (2_000, 1_000));
    assert_eq!(MAX_JOURNAL_LINE_BYTES, 16 * 1024 * 1024);
    for row in [
        "| `manifest.json` | 65,536 bytes |",
        "| Folder wire name, folder display name | 4,096 bytes each |",
        "| One flag, keyword or folder attribute | 255 bytes",
        "| Flags on one message, attributes on one folder | 256 |",
        "| Message-ID hint | 1,024 bytes |",
        "| One warning or error text | 2,000 bytes |",
        "| Warnings on one run | 1,000 |",
        "| One journal line | 16 MiB |",
    ] {
        assert!(DOCUMENT.contains(row), "{row}");
    }
}

#[test]
fn the_document_follows_the_house_rules() {
    // No product name in the format's own document body beyond none at all,
    // no em or en dashes, and blank lines around every heading.
    assert!(!DOCUMENT.to_lowercase().contains(&crate::PRODUCT_NAME.to_lowercase()));
    assert!(!DOCUMENT.contains('\u{2014}') && !DOCUMENT.contains('\u{2013}'));
    let lines: Vec<&str> = DOCUMENT.lines().collect();
    let mut in_code = false;
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("```") {
            in_code = !in_code;
        }
        if !in_code && line.starts_with('#') {
            assert!(i == 0 || lines[i - 1].is_empty(), "no blank line before: {line}");
            assert!(
                lines.get(i + 1).is_none_or(|next| next.is_empty()),
                "no blank line after: {line}"
            );
        }
    }
}
