//! Downloading the command-line program and proving it is genuine.

use crate::SUMS;
use crate::checksum::{expected_sum, sha256_hex};
use crate::error::UpdateError;
use crate::platform::Platform;
use crate::release::Release;
use crate::signature::{self, signature_name};
use crate::web::Web;

/// Downloads `platform`'s `mailsave` program from `release` and returns its
/// bytes only once it matches the release's `SHA256SUMS` and its minisign
/// signature verifies against `public_key` for this file and version.
///
/// The key is looked at first, so a copy with no key built in refuses
/// before downloading anything.
///
/// # Errors
///
/// [`UpdateError::KeyNotConfigured`], [`UpdateError::NoBuild`],
/// [`UpdateError::BadChecksum`] (also when the release has no usable
/// `SHA256SUMS`), [`UpdateError::NoSignature`],
/// [`UpdateError::BadSignature`], or whatever [`Web`] gives back.
pub fn download_cli(
    web: &dyn Web,
    release: &Release,
    platform: Platform,
    public_key: &str,
) -> Result<Vec<u8>, UpdateError> {
    signature::release_key(public_key)?;
    let name = platform.cli_asset();
    let asset = release.asset(name).ok_or_else(|| UpdateError::NoBuild {
        version: release.version.clone(),
        platform,
    })?;
    // A release without checksums or a signature is not one this updater
    // will trust, so both are found before the program is downloaded.
    let sums = release.asset(SUMS).ok_or(UpdateError::BadChecksum)?;
    let minisig = release
        .asset(&signature_name(name))
        .ok_or_else(|| UpdateError::NoSignature {
            version: release.version.clone(),
            asset: name.to_string(),
        })?;

    let sums = String::from_utf8(web.bytes(&sums.url)?).map_err(|_| UpdateError::BadChecksum)?;
    let expected = expected_sum(&sums, name).ok_or(UpdateError::BadChecksum)?;
    let program = web.bytes(&asset.url)?;
    if sha256_hex(&program) != expected {
        return Err(UpdateError::BadChecksum);
    }
    let minisig = String::from_utf8(web.bytes(&minisig.url)?)
        .map_err(|_| UpdateError::BadSignature("the signature file is not text".into()))?;
    signature::verify(&program, &minisig, public_key, name, &release.version)?;
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::{Check, check};
    use crate::signature::{PLACEHOLDER, vectors};
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A pretend GitHub holding one latest release, signed for Linux, and
    /// recording which addresses were fetched.
    struct FakeGitHub {
        latest: String,
        files: BTreeMap<String, Vec<u8>>,
        fetched: RefCell<Vec<String>>,
    }

    impl Web for FakeGitHub {
        fn text(&self, _: &str) -> Result<String, UpdateError> {
            Ok(self.latest.clone())
        }
        fn bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
            self.fetched.borrow_mut().push(url.to_string());
            self.files
                .get(url)
                .cloned()
                .ok_or_else(|| UpdateError::Network("gone".into()))
        }
    }

    fn url(name: &str) -> String {
        format!("https://api.github.com/repos/markcastle/mailsave/releases/assets/{name}")
    }

    /// Release 0.3.0 as the publish job leaves it: every build, its
    /// checksum and the Linux build's signature.
    fn github() -> FakeGitHub {
        let mut files = BTreeMap::new();
        let mut sums = String::new();
        let mut assets = Vec::new();
        for platform in Platform::ALL {
            let name = platform.cli_asset();
            files.insert(url(name), vectors::PROGRAM.to_vec());
            sums.push_str(&format!("{}  {name}\n", sha256_hex(vectors::PROGRAM)));
            assets.push(serde_json::json!({ "name": name, "url": url(name) }));
        }
        files.insert(url("mailsave-linux-x64.minisig"), vectors::GOOD.as_bytes().to_vec());
        assets.push(
            serde_json::json!({ "name": "mailsave-linux-x64.minisig", "url": url("mailsave-linux-x64.minisig") }),
        );
        files.insert(url(SUMS), sums.into_bytes());
        assets.push(serde_json::json!({ "name": SUMS, "url": url(SUMS) }));
        FakeGitHub {
            latest: serde_json::json!({ "tag_name": "v0.3.0", "assets": assets }).to_string(),
            files,
            fetched: RefCell::default(),
        }
    }

    fn release(web: &FakeGitHub) -> Release {
        match check(web, "0.2.0").unwrap() {
            Check::Available(release) => release,
            Check::UpToDate { .. } => panic!("expected 0.3.0 to be offered"),
        }
    }

    fn linux(web: &FakeGitHub, release: &Release) -> Result<Vec<u8>, UpdateError> {
        download_cli(web, release, Platform::LinuxX64, vectors::KEY)
    }

    #[test]
    fn a_genuine_download_is_handed_over() {
        let web = github();
        let release = release(&web);
        assert_eq!(linux(&web, &release).unwrap(), vectors::PROGRAM);
    }

    #[test]
    fn without_a_key_nothing_is_even_downloaded() {
        let web = github();
        let release = release(&web);
        let err = download_cli(&web, &release, Platform::LinuxX64, PLACEHOLDER).unwrap_err();
        assert!(matches!(err, UpdateError::KeyNotConfigured));
        assert!(web.fetched.borrow().is_empty());
    }

    #[test]
    fn a_damaged_download_is_thrown_away() {
        let mut web = github();
        let release = release(&web);
        // Cut short on the way down.
        web.files
            .insert(url("mailsave-linux-x64"), vectors::PROGRAM[..10].to_vec());
        let err = linux(&web, &release).unwrap_err();
        assert!(matches!(err, UpdateError::BadChecksum));
        assert!(err.to_string().contains("Nothing was changed"));
    }

    #[test]
    fn a_download_that_matches_its_checksum_but_not_the_signature_is_refused() {
        // Someone able to change the release could change the checksum too;
        // only the signature stops that.
        let mut web = github();
        let release = release(&web);
        let forged = b"a program someone else made".to_vec();
        web.files.insert(
            url(SUMS),
            format!("{}  mailsave-linux-x64\n", sha256_hex(&forged)).into_bytes(),
        );
        web.files.insert(url("mailsave-linux-x64"), forged);
        assert!(matches!(linux(&web, &release), Err(UpdateError::BadSignature(_))));

        let mut odd = github();
        odd.files.insert(url("mailsave-linux-x64.minisig"), vec![0xFF, 0xFE]);
        let err = linux(&odd, &release).unwrap_err();
        assert!(err.to_string().contains("not text"), "{err}");
    }

    #[test]
    fn a_release_without_usable_checksums_or_signature_is_not_trusted() {
        let web = github();
        let mut release = release(&web);

        let mut partial = github();
        partial.files.insert(url(SUMS), b"abc  something-else\n".to_vec());
        assert!(matches!(linux(&partial, &release), Err(UpdateError::BadChecksum)));

        let mut garbage = github();
        garbage.files.insert(url(SUMS), vec![0xFF, 0xFE, 0x00]);
        assert!(matches!(linux(&garbage, &release), Err(UpdateError::BadChecksum)));

        // The Windows build has no signature on this release.
        let err = download_cli(&web, &release, Platform::WindowsX64, vectors::KEY).unwrap_err();
        assert!(matches!(err, UpdateError::NoSignature { .. }));
        assert_eq!(
            err.to_string(),
            "Release 0.3.0 has no signature for mailsave-windows-x64.exe, so it can't be trusted. Nothing was changed"
        );

        release.assets.retain(|a| a.name != SUMS);
        assert!(matches!(linux(&web, &release), Err(UpdateError::BadChecksum)));
    }

    #[test]
    fn a_missing_build_says_which_computer_it_is_missing_for() {
        let web = github();
        let mut release = release(&web);
        release.assets.retain(|a| a.name != "mailsave-macos-universal");
        let err = download_cli(&web, &release, Platform::MacosUniversal, vectors::KEY).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Release 0.3.0 has no macOS universal build (mailsave-macos-universal)"
        );
    }

    #[test]
    fn network_trouble_is_passed_on_plainly() {
        let mut web = github();
        let release = release(&web);
        web.files.clear();
        assert!(matches!(linux(&web, &release), Err(UpdateError::Network(_))));
        // Each file fails in turn: the checksums, the program, the signature.
        for gone in ["mailsave-linux-x64", "mailsave-linux-x64.minisig"] {
            let mut web = github();
            web.files.remove(&url(gone));
            assert!(matches!(linux(&web, &release), Err(UpdateError::Network(_))), "{gone}");
        }
    }
}
