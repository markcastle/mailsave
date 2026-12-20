//! The test-only stopping points of a backup must never reach a shipped
//! program (see `src/backup/hooks.rs` and ADR 0005).
//!
//! Three things keep them out, and this file checks each:
//!
//! 1. No default feature set includes `test-hooks`, so an ordinary build
//!    does not compile them in.
//! 2. Nothing that builds or ships a release names the feature.
//! 3. The engine refuses to compile with the feature in a build without
//!    debug assertions, which is what every release profile is. So even a
//!    release build that asked for the feature by mistake would fail
//!    instead of shipping.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const FEATURE: &str = "test-hooks";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn no_default_feature_set_includes_the_test_hooks() {
    for manifest in ["crates/mailsave-core/Cargo.toml", "crates/mailsave-cli/Cargo.toml"] {
        let text = read(manifest);
        assert!(
            text.contains(&format!("{FEATURE} = [")),
            "{manifest} defines the feature"
        );
        let defaults: Vec<&str> = text
            .lines()
            .filter(|line| line.trim_start().starts_with("default ="))
            .collect();
        assert_eq!(defaults.len(), 1, "{manifest}");
        assert!(!defaults[0].contains(FEATURE), "{manifest}: {}", defaults[0]);
    }
    // The desktop app never asks for it.
    assert!(!read("src-tauri/Cargo.toml").contains(FEATURE));
}

#[test]
fn nothing_that_builds_or_ships_a_release_names_the_test_hooks() {
    for file in [
        "scripts/build-installer.sh",
        ".github/workflows/release.yml",
        ".github/workflows/rollback.yml",
        "install.sh",
        "install.ps1",
        "package.json",
        "src-tauri/tauri.conf.json",
    ] {
        assert!(!read(file).contains(FEATURE), "{file} must not mention {FEATURE}");
    }
    // CI may name it, but only to run tests with it.
    for line in read(".github/workflows/ci.yml")
        .lines()
        .filter(|line| line.contains(FEATURE))
    {
        assert!(
            line.contains("cargo test") || line.trim_start().starts_with('#'),
            "ci.yml uses {FEATURE} for something other than a test: {line}"
        );
    }
}

#[test]
fn a_release_build_with_the_test_hooks_cannot_compile() {
    let hooks = read("crates/mailsave-core/src/backup/hooks.rs");
    let guard = "#[cfg(all(feature = \"test-hooks\", not(debug_assertions)))]\ncompile_error!(";
    assert!(hooks.contains(guard), "the compile-time guard is missing from hooks.rs");
    // The guard relies on release builds having no debug assertions: no
    // profile in the workspace turns them on for a release.
    let workspace = read("Cargo.toml");
    let mut in_release_profile = false;
    for line in workspace.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_release_profile = line.starts_with("[profile.")
                && !line.starts_with("[profile.dev")
                && !line.starts_with("[profile.test");
        }
        assert!(
            !(in_release_profile && line.replace(' ', "").starts_with("debug-assertions=true")),
            "a release-like profile turns debug assertions on, which would let the test hooks into it"
        );
    }
    // And this very test binary was built without them, like any normal build.
    #[cfg(not(feature = "test-hooks"))]
    assert!(!mailsave_core::backup::hooks::compiled_in());
}
