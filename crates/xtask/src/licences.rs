//! The list of other people's work shipped in MailSave, with each licence:
//! `cargo xtask licences`.
//!
//! The desktop app shows it under About, "Open source licences". It is made
//! from what the build really uses, so it cannot drift: every crate the app
//! and the `mailsave` command are built from, read from `cargo metadata`
//! (which follows `Cargo.lock`), and every npm package the app's screens
//! are built from, read from `package-lock.json`. Only what is shipped is
//! listed: a crate used only to build or test, or an npm package marked
//! `dev`, is not.
//!
//! The list is checked in as [`DATA`]. `cargo xtask licences --check` fails
//! in CI when it is out of date with the lock files, so a new dependency
//! cannot ship without being listed.
//!
//! Deciding what is listed is pure ([`rust_crates`], [`npm_packages`],
//! [`render`]), so it is tested with made-up metadata.

use crate::project::{Files, ProjectError, Tools};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Where the list is kept, for the desktop app's About screen to show.
pub const DATA: &str = "ui/src/licences.json";

/// The npm lock file the screens are built from.
pub const NPM_LOCK: &str = "package-lock.json";

/// The workspace's packages that are shipped: the desktop app and the
/// `mailsave` command.
pub const SHIPPED: &[&str] = &["mailsave-app", "mailsave-cli"];

/// Why the list could not be made.
#[derive(Debug, thiserror::Error)]
pub enum LicenceError {
    /// A file or `cargo metadata` let us down.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// `cargo metadata` or `package-lock.json` was not shaped as expected.
    #[error("{0}")]
    Shape(String),
    /// A dependency declares no licence, so it cannot be listed honestly.
    #[error("{name} {version} declares no licence. Find out what it is before shipping it.")]
    NoLicence {
        /// The package.
        name: String,
        /// Its version.
        version: String,
    },
}

type Result<T> = std::result::Result<T, LicenceError>;

/// One piece of other people's work.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    /// The package's name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// As its authors declare it, an SPDX expression such as
    /// `MIT OR Apache-2.0`.
    pub licence: String,
    /// Where to find it and its licence.
    pub home: String,
}

fn list<'v>(value: &'v Value, field: &str) -> Result<&'v Vec<Value>> {
    value
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| LicenceError::Shape(format!("cargo metadata gave no {field}")))
}

/// Every third-party crate the `shipped` packages are built from, found by
/// following their normal dependencies (not those only for building or
/// testing) through `cargo metadata`'s resolved graph.
///
/// # Errors
///
/// [`LicenceError::Shape`] when the metadata is not as cargo writes it or
/// does not list every shipped package, and [`LicenceError::NoLicence`].
pub fn rust_crates(metadata: &Value, shipped: &[&str]) -> Result<Vec<Entry>> {
    let packages: HashMap<&str, &Value> = list(metadata, "packages")?
        .iter()
        .filter_map(|p| Some((p.get("id")?.as_str()?, p)))
        .collect();
    let members: HashSet<&str> = list(metadata, "workspace_members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let resolve = metadata
        .get("resolve")
        .ok_or_else(|| LicenceError::Shape("cargo metadata gave no resolved graph".into()))?;
    let nodes: HashMap<&str, &Value> = list(resolve, "nodes")?
        .iter()
        .filter_map(|n| Some((n.get("id")?.as_str()?, n)))
        .collect();
    let mut todo: Vec<&str> = members
        .iter()
        .copied()
        .filter(|id| {
            packages
                .get(id)
                .and_then(|p| p.get("name")?.as_str())
                .is_some_and(|name| shipped.contains(&name))
        })
        .collect();
    if todo.len() != shipped.len() {
        return Err(LicenceError::Shape(format!(
            "cargo metadata does not list all of {}. Is every one a member of the workspace?",
            shipped.join(", ")
        )));
    }
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(id) = todo.pop() {
        let Some(node) = nodes.get(id) else { continue };
        for dep in node.get("deps").and_then(Value::as_array).into_iter().flatten() {
            let normal = dep
                .get("dep_kinds")
                .and_then(Value::as_array)
                .is_some_and(|kinds| kinds.iter().any(|k| k.get("kind").is_none_or(Value::is_null)));
            let Some(pkg) = dep.get("pkg").and_then(Value::as_str) else {
                continue;
            };
            if normal && seen.insert(pkg) {
                todo.push(pkg);
            }
        }
    }
    let mut found = BTreeSet::new();
    for id in seen.into_iter().filter(|id| !members.contains(id)) {
        let package = packages
            .get(id)
            .ok_or_else(|| LicenceError::Shape(format!("{id} is not among the packages")))?;
        let text = |field: &str| package.get(field).and_then(Value::as_str).unwrap_or_default();
        let licence = match (text("license"), text("license_file")) {
            ("", "") => {
                return Err(LicenceError::NoLicence {
                    name: text("name").into(),
                    version: text("version").into(),
                });
            }
            ("", _) => "See its licence file".to_string(),
            (licence, _) => licence.to_string(),
        };
        found.insert(Entry {
            name: text("name").to_string(),
            version: text("version").to_string(),
            licence,
            home: match text("repository") {
                "" => format!("https://crates.io/crates/{}", text("name")),
                repository => repository.to_string(),
            },
        });
    }
    Ok(found.into_iter().collect())
}

/// Every npm package in `package-lock.json` that the app's screens are
/// built from: everything not marked as for development only.
///
/// # Errors
///
/// [`LicenceError::Shape`] for a lock file older than version 2, and
/// [`LicenceError::NoLicence`].
pub fn npm_packages(lock: &Value) -> Result<Vec<Entry>> {
    let packages = lock.get("packages").and_then(Value::as_object).ok_or_else(|| {
        LicenceError::Shape("package-lock.json has no packages (it needs lockfileVersion 2 or later)".into())
    })?;
    let mut found = BTreeSet::new();
    for (path, package) in packages {
        let yes = |field: &str| package.get(field).and_then(Value::as_bool).unwrap_or(false);
        // The root is MailSave itself.
        if path.is_empty() || yes("dev") || yes("devOptional") || yes("link") {
            continue;
        }
        let text = |field: &str| package.get(field).and_then(Value::as_str).unwrap_or_default();
        let name = match text("name") {
            "" => path.rsplit("node_modules/").next().unwrap_or(path),
            name => name,
        };
        let licence = match text("license") {
            "" => {
                return Err(LicenceError::NoLicence {
                    name: name.into(),
                    version: text("version").into(),
                });
            }
            licence => licence,
        };
        found.insert(Entry {
            name: name.to_string(),
            version: text("version").to_string(),
            licence: licence.to_string(),
            home: format!("https://www.npmjs.com/package/{name}"),
        });
    }
    Ok(found.into_iter().collect())
}

/// The list as it is kept: JSON, one entry to a line, so a change to one
/// dependency is a change to one line.
pub fn render(rust: &[Entry], npm: &[Entry]) -> String {
    let lines = |entries: &[Entry]| {
        entries
            .iter()
            .map(|e| {
                // Written field by field, so the order never depends on how
                // serde_json happens to be built.
                let quoted = |text: &str| Value::String(text.to_string()).to_string();
                format!(
                    "    {{\"name\": {}, \"version\": {}, \"licence\": {}, \"home\": {}}}",
                    quoted(&e.name),
                    quoted(&e.version),
                    quoted(&e.licence),
                    quoted(&e.home)
                )
            })
            .collect::<Vec<_>>()
            .join(",\n")
    };
    format!(
        "{{\n  \"rust\": [\n{}\n  ],\n  \"npm\": [\n{}\n  ]\n}}\n",
        lines(rust),
        lines(npm)
    )
}

/// The list as it should be now, worked out from the project.
///
/// # Errors
///
/// Any [`LicenceError`], including when `cargo metadata` fails or
/// `package-lock.json` is missing.
pub fn generate(files: &dyn Files, tools: &dyn Tools) -> Result<String> {
    let out = tools.cargo(&["metadata", "--format-version", "1", "--locked"])?;
    let metadata: Value = serde_json::from_str(&out)
        .map_err(|e| LicenceError::Shape(format!("cargo metadata gave something unreadable: {e}")))?;
    let lock: Value = serde_json::from_str(&files.require(NPM_LOCK)?)
        .map_err(|e| LicenceError::Shape(format!("{NPM_LOCK} is not JSON: {e}")))?;
    Ok(render(&rust_crates(&metadata, SHIPPED)?, &npm_packages(&lock)?))
}

/// True when the list kept in the project is the one [`generate`] makes.
/// Line endings are not counted, so a checkout on Windows agrees.
///
/// # Errors
///
/// Any [`LicenceError`] from [`generate`].
pub fn is_up_to_date(files: &dyn Files, tools: &dyn Tools) -> Result<bool> {
    let kept = files.read(DATA)?.unwrap_or_default();
    Ok(kept.replace('\r', "") == generate(files, tools)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    fn package(id: &str, licence: &str) -> Value {
        let (name, version) = id.split_once('@').unwrap();
        json!({ "id": id, "name": name, "version": version, "license": licence, "repository": null })
    }

    fn dep(pkg: &str, kind: Option<&str>) -> Value {
        json!({ "pkg": pkg, "dep_kinds": [{ "kind": kind, "target": null }] })
    }

    /// The app depends on a library of ours, which depends on `serde`;
    /// `cc` is only for building, `tempfile` only for testing, and the
    /// xtask, which is not shipped, depends on `regex`.
    fn metadata() -> Value {
        json!({
            "packages": [
                package("mailsave-app@1.0.0", "MIT OR Apache-2.0"),
                package("mailsave-cli@1.0.0", "MIT OR Apache-2.0"),
                package("mailsave-core@1.0.0", "MIT OR Apache-2.0"),
                package("xtask@1.0.0", "MIT OR Apache-2.0"),
                package("serde@1.0.1", "MIT OR Apache-2.0"),
                package("serde_derive@1.0.1", "MIT OR Apache-2.0"),
                package("cc@1.2.0", "MIT OR Apache-2.0"),
                package("tempfile@3.0.0", "MIT OR Apache-2.0"),
                package("regex@1.0.0", "MIT OR Apache-2.0"),
                package("webpki-roots@1.0.0", "CDLA-Permissive-2.0"),
            ],
            "workspace_members": ["mailsave-app@1.0.0", "mailsave-cli@1.0.0", "mailsave-core@1.0.0", "xtask@1.0.0"],
            "resolve": { "nodes": [
                { "id": "mailsave-app@1.0.0", "deps": [
                    dep("mailsave-core@1.0.0", None), dep("cc@1.2.0", Some("build")), dep("tempfile@3.0.0", Some("dev")),
                ]},
                { "id": "mailsave-cli@1.0.0", "deps": [dep("mailsave-core@1.0.0", None), dep("webpki-roots@1.0.0", None), json!({"dep_kinds": []})] },
                { "id": "mailsave-core@1.0.0", "deps": [dep("serde@1.0.1", None)] },
                { "id": "serde@1.0.1", "deps": [dep("serde_derive@1.0.1", None)] },
                { "id": "serde_derive@1.0.1", "deps": [] },
                { "id": "cc@1.2.0", "deps": [] },
                { "id": "tempfile@3.0.0", "deps": [] },
                { "id": "webpki-roots@1.0.0" },
                { "id": "xtask@1.0.0", "deps": [dep("regex@1.0.0", None)] },
                { "id": "regex@1.0.0", "deps": [] },
            ]}
        })
    }

    #[test]
    fn only_crates_the_shipped_programs_are_built_from_are_listed() {
        let found = rust_crates(&metadata(), SHIPPED).unwrap();
        let names: Vec<String> = found
            .iter()
            .map(|e| format!("{} {} {}", e.name, e.version, e.licence))
            .collect();
        assert_eq!(
            names,
            [
                "serde 1.0.1 MIT OR Apache-2.0",
                "serde_derive 1.0.1 MIT OR Apache-2.0",
                "webpki-roots 1.0.0 CDLA-Permissive-2.0",
            ]
        );
        assert_eq!(found[0].home, "https://crates.io/crates/serde");
    }

    #[test]
    fn a_crate_with_no_licence_stops_the_list_being_made() {
        let mut m = metadata();
        m["packages"][4]["license"] = Value::Null;
        let e = rust_crates(&m, SHIPPED).unwrap_err();
        assert_eq!(
            e.to_string(),
            "serde 1.0.1 declares no licence. Find out what it is before shipping it."
        );
        m["packages"][4]["license_file"] = json!("LICENCE");
        m["packages"][4]["repository"] = json!("https://serde.rs");
        let found = rust_crates(&m, SHIPPED).unwrap();
        assert_eq!(found[0].licence, "See its licence file");
        assert_eq!(found[0].home, "https://serde.rs");
        let e = rust_crates(&metadata(), &["mailsave-app", "mailsave-nothing"]).unwrap_err();
        assert!(e.to_string().contains("does not list all"), "{e}");
    }

    #[test]
    fn metadata_of_the_wrong_shape_is_reported() {
        for (field, said) in [
            ("packages", "gave no packages"),
            ("workspace_members", "gave no workspace_members"),
            ("resolve", "no resolved graph"),
        ] {
            let mut m = metadata();
            m.as_object_mut().unwrap().remove(field);
            let e = rust_crates(&m, SHIPPED).unwrap_err().to_string();
            assert!(e.contains(said), "{field}: {e}");
        }
        let mut m = metadata();
        m["packages"].as_array_mut().unwrap().remove(4);
        let e = rust_crates(&m, SHIPPED).unwrap_err().to_string();
        assert_eq!(e, "serde@1.0.1 is not among the packages");
    }

    #[test]
    fn only_npm_packages_not_for_development_are_listed() {
        let lock = json!({ "lockfileVersion": 3, "packages": {
            "": { "name": "mailsave", "license": "MIT OR Apache-2.0" },
            "node_modules/react": { "version": "19.0.0", "license": "MIT" },
            "node_modules/@tauri-apps/api": { "version": "2.0.0", "license": "Apache-2.0 OR MIT" },
            "node_modules/vite": { "version": "8.0.0", "license": "MIT", "dev": true },
            "node_modules/fsevents": { "version": "2.0.0", "license": "MIT", "devOptional": true },
            "node_modules/a/node_modules/b": { "version": "1.0.0", "license": "ISC" },
            "packages/linked": { "link": true },
        }});
        let found: Vec<String> = npm_packages(&lock)
            .unwrap()
            .into_iter()
            .map(|e| format!("{} {} {} {}", e.name, e.version, e.licence, e.home))
            .collect();
        assert_eq!(
            found,
            [
                "@tauri-apps/api 2.0.0 Apache-2.0 OR MIT https://www.npmjs.com/package/@tauri-apps/api",
                "b 1.0.0 ISC https://www.npmjs.com/package/b",
                "react 19.0.0 MIT https://www.npmjs.com/package/react",
            ]
        );
        let unsaid = json!({ "packages": { "node_modules/x": { "version": "1.0.0" } } });
        assert_eq!(
            npm_packages(&unsaid).unwrap_err().to_string(),
            "x 1.0.0 declares no licence. Find out what it is before shipping it."
        );
        let old = npm_packages(&json!({ "lockfileVersion": 1 })).unwrap_err().to_string();
        assert!(old.contains("lockfileVersion 2 or later"), "{old}");
    }

    #[test]
    fn the_list_is_one_entry_to_a_line_and_reads_back_as_json() {
        let one = Entry {
            name: "serde".into(),
            version: "1.0.1".into(),
            licence: "MIT OR Apache-2.0".into(),
            home: "https://serde.rs".into(),
        };
        let text = render(std::slice::from_ref(&one), &[one.clone(), one.clone()]);
        assert_eq!(text.lines().count(), 9, "{text}");
        assert!(
            text.contains(r#"{"name": "serde", "version": "1.0.1", "licence""#),
            "{text}"
        );
        let back: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["npm"][1]["licence"], "MIT OR Apache-2.0");
        assert_eq!(back["rust"][0]["home"], "https://serde.rs");
    }

    /// A project whose `cargo metadata` and lock files are made up.
    struct Fake {
        files: RefCell<BTreeMap<String, String>>,
        metadata: String,
    }

    impl Files for Fake {
        fn read(&self, path: &str) -> std::result::Result<Option<String>, ProjectError> {
            Ok(self.files.borrow().get(path).cloned())
        }
        fn write(&self, path: &str, text: &str) -> std::result::Result<(), ProjectError> {
            self.files.borrow_mut().insert(path.into(), text.into());
            Ok(())
        }
    }

    impl Tools for Fake {
        fn git(&self, _: &[&str]) -> std::result::Result<String, ProjectError> {
            Ok(String::new())
        }
        fn cargo(&self, args: &[&str]) -> std::result::Result<String, ProjectError> {
            assert_eq!(args, ["metadata", "--format-version", "1", "--locked"]);
            Ok(self.metadata.clone())
        }
    }

    #[test]
    fn the_kept_list_is_compared_with_what_the_lock_files_say() {
        let fake = Fake {
            files: RefCell::default(),
            metadata: metadata().to_string(),
        };
        fake.write(
            NPM_LOCK,
            r#"{"packages": {"node_modules/react": {"version": "19.0.0", "license": "MIT"}}}"#,
        )
        .unwrap();
        assert!(!is_up_to_date(&fake, &fake).unwrap(), "nothing kept yet");
        let made = generate(&fake, &fake).unwrap();
        fake.write(DATA, &made.replace('\n', "\r\n")).unwrap();
        assert!(is_up_to_date(&fake, &fake).unwrap(), "Windows line endings agree");

        fake.write(NPM_LOCK, "not json").unwrap();
        assert!(generate(&fake, &fake).unwrap_err().to_string().contains("is not JSON"));
        let broken = Fake {
            files: RefCell::default(),
            metadata: "warning: something".into(),
        };
        assert!(
            generate(&broken, &broken)
                .unwrap_err()
                .to_string()
                .contains("unreadable")
        );
    }
}
