//! Updating the `mailsave` command-line program to the newest release.
//!
//! `mailsave update` asks GitHub for the latest release and, if it is newer
//! than the running copy, downloads the build for this computer, checks it
//! and swaps it in. The desktop app updates itself separately, through
//! `tauri-plugin-updater` and the `latest.json` feed on the same release, so
//! there is one source of truth for "the current version": the latest
//! GitHub Release.
//!
//! Four rules shape this crate:
//!
//! - **Only ever move up** (spec UP-7). A release that is not strictly
//!   higher than the running version is ignored. That is why rolling back a
//!   bad release means publishing the good code under a *higher* number
//!   (see the Roll back workflow), not deleting anything.
//! - **Check twice before swapping** (spec UP-8). The download must match
//!   the release's `SHA256SUMS`, which proves it arrived whole, and its
//!   minisign signature must verify against the key built into this
//!   program, which proves MailSave released it. Without a key built in,
//!   nothing is installed: verification is never skipped.
//! - **Never phone home unasked.** This crate contacts GitHub only when
//!   someone runs `mailsave update`. There is no background check, and the
//!   request carries no identifiers.
//! - **Leave nothing half done.** The swap happens only after every check
//!   passed, and is a single step done by the operating system.
//!
//! The network sits behind the small [`Web`] trait and the swap behind
//! [`Swap`], so the whole flow is tested without either.
//!
//! The pieces: [`release`] (what is latest, and is it newer), [`platform`]
//! (which file belongs on this computer), [`checksum`] and [`signature`]
//! (the two checks), [`download`] (fetching with both checks), [`install`]
//! (the swap) and [`web`] (GitHub over HTTPS).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod checksum;
pub mod download;
pub mod error;
pub mod install;
pub mod platform;
pub mod release;
pub mod signature;
pub mod web;

pub use download::download_cli;
pub use error::UpdateError;
pub use install::{RunningProgram, Swap};
pub use platform::Platform;
pub use release::{Asset, Check, Release, check};
pub use signature::RELEASE_PUBLIC_KEY;
pub use web::{GitHub, Web};

/// The GitHub repository releases come from.
pub const REPO: &str = "markcastle/mailsave";

/// The checksum file every release carries.
pub const SUMS: &str = "SHA256SUMS";

/// GitHub's address for the latest published release of [`REPO`]. Drafts
/// and pre-releases are never "latest", which is how a release that is
/// still building, or one that was rolled back, is never offered.
pub fn latest_release_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

#[cfg(test)]
mod tests {
    #[test]
    fn releases_come_from_mailsaves_own_repository() {
        assert_eq!(
            super::latest_release_url(),
            "https://api.github.com/repos/markcastle/mailsave/releases/latest"
        );
    }
}
