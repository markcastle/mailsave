//! Reading and setting the version in the files that carry it.
//!
//! MailSave keeps its version in up to three files, and they must agree or
//! the updater compares the wrong numbers:
//!
//! | File | Why |
//! | --- | --- |
//! | `Cargo.toml`, `[workspace.package]` | Every crate inherits it, so `mailsave --version` and the desktop app report it |
//! | `package.json` | The screens' package, for npm |
//! | `src-tauri/tauri.conf.json` | Only if it has a `version` field. Without one, Tauri uses the desktop crate's version, which is the workspace's. That is how Keevoro does it, and it means one fewer number to keep in step |
//!
//! The edits are made to the text, not by parsing and re-serialising, so
//! the files keep their layout and comments. Only the one line or value is
//! changed; dependency versions are never touched.

use crate::version::{NotAVersion, Version};

/// Why a version could not be read or set.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// `Cargo.toml` has no `version = "..."` under `[workspace.package]`.
    #[error("{0} has no version line under [workspace.package]. Add `version = \"0.0.0\"` there.")]
    NoCargoVersion(String),
    /// The version found is not `major.minor.patch`.
    #[error("{file} says its version is something odd: {source}")]
    Odd {
        /// Which file.
        file: String,
        /// What was wrong with the version.
        source: NotAVersion,
    },
    /// A JSON file did not parse, before or after the edit.
    #[error("{file} is not valid JSON ({message}). Fix it by hand before releasing.")]
    BadJson {
        /// Which file.
        file: String,
        /// What the JSON parser said.
        message: String,
    },
}

type Result<T> = std::result::Result<T, ManifestError>;

/// Where the `version = "..."` value sits under `[workspace.package]`, as a
/// byte range of the value between the quotes.
fn cargo_version_span(manifest: &str) -> Option<(usize, usize)> {
    let mut section = "";
    let mut offset = 0;
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        } else if section == "[workspace.package]"
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            let value = value.trim_start();
            if let Some(inner) = value.strip_prefix('"')
                && let Some(end) = inner.find('"')
            {
                // `value` is a slice of `line`, so its distance from the
                // start of the line is where the quote is.
                let start = offset + (value.as_ptr() as usize - line.as_ptr() as usize) + 1;
                return Some((start, start + end));
            }
        }
        offset += line.len();
    }
    None
}

/// The version every crate inherits, from `[workspace.package]`.
///
/// # Errors
///
/// [`ManifestError::NoCargoVersion`] or [`ManifestError::Odd`].
pub fn cargo_version(manifest: &str) -> Result<Version> {
    let (start, end) =
        cargo_version_span(manifest).ok_or_else(|| ManifestError::NoCargoVersion("Cargo.toml".into()))?;
    manifest[start..end].parse().map_err(|source| ManifestError::Odd {
        file: "Cargo.toml".into(),
        source,
    })
}

/// `manifest` with the `[workspace.package]` version set to `version` and
/// nothing else changed.
///
/// # Errors
///
/// [`ManifestError::NoCargoVersion`] when there is no version to set.
pub fn set_cargo_version(manifest: &str, version: Version) -> Result<String> {
    let (start, end) =
        cargo_version_span(manifest).ok_or_else(|| ManifestError::NoCargoVersion("Cargo.toml".into()))?;
    Ok(format!("{}{version}{}", &manifest[..start], &manifest[end..]))
}

/// Where the string value of the top-level `"version"` key sits in a JSON
/// object, between its quotes. Nested `"version"` keys (a dependency, a
/// bundler setting) are skipped, which a plain search would not do.
fn json_version_span(json: &str) -> Option<(usize, usize)> {
    let bytes = json.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    // A string starting at `i` (on its opening quote): its end, just past
    // the closing quote.
    let string_end = |from: usize| {
        let mut j = from + 1;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => j += 2,
                b'"' => return Some(j + 1),
                _ => j += 1,
            }
        }
        None
    };
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            b'"' => {
                let end = string_end(i)?;
                let is_key = json[end..].trim_start().starts_with(':');
                if depth == 1 && is_key && &json[i..end] == "\"version\"" {
                    let after_colon = end + json[end..].find(':')? + 1;
                    let value_at = after_colon + (json[after_colon..].len() - json[after_colon..].trim_start().len());
                    if bytes.get(value_at) != Some(&b'"') {
                        return None;
                    }
                    let value_end = string_end(value_at)?;
                    return Some((value_at + 1, value_end - 1));
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `json` with its top-level `"version"` set to `version`, or `None` when
/// it has no top-level version to set (which is left alone on purpose).
///
/// # Errors
///
/// [`ManifestError::BadJson`] when the file does not parse before the edit,
/// or (which would be a bug here) after it.
pub fn set_json_version(file: &str, json: &str, version: Version) -> Result<Option<String>> {
    check_json(file, json)?;
    let Some((start, end)) = json_version_span(json) else {
        return Ok(None);
    };
    let out = format!("{}{version}{}", &json[..start], &json[end..]);
    check_json(file, &out)?;
    Ok(Some(out))
}

fn check_json(file: &str, json: &str) -> Result<()> {
    serde_json::from_str::<serde_json::Value>(json)
        .map(drop)
        .map_err(|e| ManifestError::BadJson {
            file: file.into(),
            message: e.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = "[workspace]\nresolver = \"3\"\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace.dependencies]\nserde = { version = \"1\" }\n";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn the_workspace_version_is_found_and_only_it_is_changed() {
        assert_eq!(cargo_version(CARGO).unwrap(), v("0.1.0"));
        let bumped = set_cargo_version(CARGO, v("0.2.0")).unwrap();
        assert!(bumped.contains("version = \"0.2.0\"\nedition"));
        assert!(
            bumped.contains("serde = { version = \"1\" }"),
            "dependency versions are left alone"
        );
        assert_eq!(set_cargo_version(CARGO, v("0.1.0")).unwrap(), CARGO);
    }

    #[test]
    fn a_version_elsewhere_in_cargo_toml_is_not_the_workspace_version() {
        // A version in [package] above, and spacing that differs.
        let text = "[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nversion=\"0.3.1\"\n";
        assert_eq!(cargo_version(text).unwrap(), v("0.3.1"));
        assert_eq!(
            set_cargo_version(text, v("0.4.0")).unwrap(),
            "[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nversion=\"0.4.0\"\n"
        );
        for missing in [
            "[workspace]\n",
            "[workspace.package]\nversion.workspace = true\n",
            "[workspace.package]\nversion = 1\n",
            "[workspace.package]\nversion = \"0.1.0\n",
        ] {
            let err = cargo_version(missing).unwrap_err();
            assert!(matches!(err, ManifestError::NoCargoVersion(_)), "{missing}");
            assert!(set_cargo_version(missing, v("1.0.0")).is_err());
        }
        let odd = cargo_version("[workspace.package]\nversion = \"one\"\n").unwrap_err();
        assert!(odd.to_string().contains("something odd"), "{odd}");
    }

    #[test]
    fn the_top_level_json_version_is_set_and_nested_ones_are_not() {
        let package = "{\n  \"name\": \"mailsave\",\n  \"private\": true,\n  \"version\": \"0.1.0\",\n  \"devDependencies\": { \"x\": { \"version\": \"5.0.0\" } }\n}\n";
        let out = set_json_version("package.json", package, v("0.2.0")).unwrap().unwrap();
        assert_eq!(out, package.replace("\"version\": \"0.1.0\"", "\"version\": \"0.2.0\""));

        // Nested first, top level after: only the top level counts.
        let nested_first =
            r#"{"bundle": {"wix": {"version": "1.0.0"}}, "list": ["version"], "a\"b": "c", "version" : "0.5.0"}"#;
        let out = set_json_version("tauri.conf.json", nested_first, v("0.6.0"))
            .unwrap()
            .unwrap();
        assert!(out.contains("\"version\" : \"0.6.0\""), "{out}");
        assert!(out.contains("\"wix\": {\"version\": \"1.0.0\"}"), "{out}");
    }

    #[test]
    fn a_json_file_without_a_version_is_left_alone() {
        let tauri = r#"{"productName": "MailSave", "bundle": {"version": "2.0.0"}}"#;
        assert_eq!(set_json_version("tauri.conf.json", tauri, v("0.2.0")).unwrap(), None);
        // A version that is not a string is not one this tool sets.
        assert_eq!(
            set_json_version("x.json", r#"{"version": 3}"#, v("0.2.0")).unwrap(),
            None
        );
    }

    #[test]
    fn broken_or_odd_json_stops_the_release() {
        let err = set_json_version("package.json", "{ not json", v("0.1.0")).unwrap_err();
        assert!(matches!(err, ManifestError::BadJson { .. }));
        assert!(err.to_string().starts_with("package.json is not valid JSON"), "{err}");
        assert!(set_json_version("package.json", "[", v("0.1.0")).is_err());
    }
}
