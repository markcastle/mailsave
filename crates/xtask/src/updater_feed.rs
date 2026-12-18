//! `cargo xtask latest-json`: the desktop updater's feed.
//!
//! The installed desktop app (through `tauri-plugin-updater`) reads
//! `https://github.com/markcastle/mailsave/releases/latest/download/latest.json`
//! to learn whether something newer exists. That file names the version,
//! the notes, and for each platform where to download the update and its
//! signature. Task Rail gets it from `tauri-action`; MailSave builds its
//! installers with `scripts/build-installer.sh` instead (the same script CI
//! uses), so this command writes it.
//!
//! The build jobs upload each update bundle with its `.sig` file, signed
//! by `tauri build` with the updater key. The publish job downloads the
//! `.sig` files and runs this command, which refuses unless every platform
//! is there, so a release can never go out that some installed copies
//! cannot update from.
//!
//! The layout is Tauri's "static JSON" format. Each bundle is listed under
//! the plain `{os}-{arch}` key and also the `{os}-{arch}-{installer}` key
//! the updater looks for first, as `tauri-action` writes them. The Linux
//! entry is the AppImage only: a DEB install is updated by installing the
//! new package (spec UP-10).

use crate::changelog::REPO_URL;
use crate::version::Version;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The feed's file name on the release.
pub const FILE: &str = "latest.json";

/// One update bundle and the feed keys that point at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bundle {
    /// The release asset the updater downloads.
    pub asset: &'static str,
    /// The feed keys it is listed under.
    pub keys: &'static [&'static str],
}

/// Every update bundle a release must carry. The names match
/// `scripts/build-installer.sh` and the publish job in `release.yml`.
pub const BUNDLES: [Bundle; 3] = [
    Bundle {
        asset: "MailSave-windows-x64-setup.exe",
        keys: &["windows-x86_64", "windows-x86_64-nsis"],
    },
    Bundle {
        // One universal app serves Apple silicon and Intel Macs.
        asset: "MailSave-macos-universal.app.tar.gz",
        keys: &[
            "darwin-aarch64",
            "darwin-x86_64",
            "darwin-aarch64-app",
            "darwin-x86_64-app",
        ],
    },
    Bundle {
        asset: "MailSave-linux-x64.AppImage",
        keys: &["linux-x86_64", "linux-x86_64-appimage"],
    },
];

/// Why the feed was not written.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// A bundle's `.sig` file is not among the release's files.
    #[error("There is no {0}.sig, so installed copies on that platform could not update. Check the build job for it.")]
    Missing(String),
    /// A `.sig` file is empty or is not the base64 text `tauri build` writes.
    #[error("{0}.sig is not a signature from `tauri build` (it should be one line of base64). Rebuild that installer.")]
    NotASignature(String),
}

/// Checks a `.sig` file's text and returns it trimmed.
fn signature(asset: &str, text: &str) -> Result<String, FeedError> {
    let text = text.trim();
    let base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    if text.is_empty() || !text.chars().all(base64) {
        return Err(FeedError::NotASignature(asset.to_string()));
    }
    Ok(text.to_string())
}

/// The feed for `version`, with `notes` (the changelog section) and
/// `pub_date` (`2026-12-18T16:05:09Z`). `signatures` maps each bundle's
/// asset name to the text of its `.sig` file.
///
/// # Errors
///
/// [`FeedError`] when a bundle's signature is missing or malformed.
pub fn render(
    version: Version,
    notes: &str,
    pub_date: &str,
    signatures: &BTreeMap<String, String>,
) -> Result<String, FeedError> {
    let mut platforms = Map::new();
    for bundle in BUNDLES {
        let text = signatures
            .get(bundle.asset)
            .ok_or_else(|| FeedError::Missing(bundle.asset.to_string()))?;
        let entry = json!({
            "signature": signature(bundle.asset, text)?,
            // The versioned address, not `latest/download`: the feed must
            // point at exactly the file that was signed.
            "url": format!("{REPO_URL}/releases/download/v{version}/{}", bundle.asset),
        });
        for key in bundle.keys {
            platforms.insert((*key).to_string(), entry.clone());
        }
    }
    let feed = json!({
        "version": version.to_string(),
        "notes": notes,
        "pub_date": pub_date,
        "platforms": Value::Object(platforms),
    });
    // Pretty, so a person reading the release can check it by eye.
    Ok(format!("{feed:#}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signatures() -> BTreeMap<String, String> {
        BUNDLES
            .iter()
            .enumerate()
            .map(|(i, b)| (b.asset.to_string(), format!("dW50cnVzdGVk{i}==\n")))
            .collect()
    }

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn every_platform_is_listed_with_its_signature_and_exact_address() {
        let text = render(
            v("0.3.0"),
            "### Fixed\n\n- A thing.",
            "2026-12-18T16:05:09Z",
            &signatures(),
        )
        .unwrap();
        let feed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(feed["version"], "0.3.0");
        assert_eq!(feed["notes"], "### Fixed\n\n- A thing.");
        assert_eq!(feed["pub_date"], "2026-12-18T16:05:09Z");
        let platforms = feed["platforms"].as_object().unwrap();
        assert_eq!(platforms.len(), 8);
        assert_eq!(
            platforms["windows-x86_64"]["url"],
            "https://github.com/markcastle/mailsave/releases/download/v0.3.0/MailSave-windows-x64-setup.exe"
        );
        assert_eq!(platforms["windows-x86_64-nsis"], platforms["windows-x86_64"]);
        assert_eq!(platforms["darwin-aarch64"], platforms["darwin-x86_64"]);
        assert_eq!(platforms["darwin-x86_64-app"]["signature"], "dW50cnVzdGVk1==");
        assert_eq!(
            platforms["linux-x86_64-appimage"]["url"],
            "https://github.com/markcastle/mailsave/releases/download/v0.3.0/MailSave-linux-x64.AppImage"
        );
        assert!(
            !platforms.contains_key("linux-x86_64-deb"),
            "DEB installs update by package"
        );
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn a_missing_or_odd_signature_stops_the_feed() {
        let mut sigs = signatures();
        sigs.remove("MailSave-linux-x64.AppImage");
        let err = render(v("0.3.0"), "", "", &sigs).unwrap_err();
        assert_eq!(err, FeedError::Missing("MailSave-linux-x64.AppImage".into()));
        assert!(err.to_string().contains("could not update"), "{err}");

        for odd in ["", "  \n", "not base64!", "two\nlines"] {
            let mut sigs = signatures();
            sigs.insert("MailSave-windows-x64-setup.exe".into(), odd.into());
            let err = render(v("0.3.0"), "", "", &sigs).unwrap_err();
            assert_eq!(
                err,
                FeedError::NotASignature("MailSave-windows-x64-setup.exe".into()),
                "{odd:?}"
            );
        }
    }
}
