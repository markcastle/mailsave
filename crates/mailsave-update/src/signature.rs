//! Checking that a downloaded `mailsave` program is one MailSave released.
//!
//! A checksum only proves the download arrived as it was uploaded. The
//! signature proves who uploaded it: the publish job signs each
//! command-line build with MailSave's release key, the same minisign key
//! the desktop app's updater trusts (see `docs/developing.md`, "The
//! updater key"), and puts `<asset>.minisig` beside it on the release.
//! This program carries the public half, [`RELEASE_PUBLIC_KEY`], and
//! refuses anything that does not verify against it (spec UP-8).
//!
//! The signature is made by `tauri signer sign --app-version <version>`,
//! whose trusted comment (covered by the signature) records the file name
//! and the version. Both are checked, so a genuine signature cannot be
//! moved onto another file, nor an old release's build passed off as a
//! newer one. That mirrors `tauri-plugin-updater`'s `requireSignedVersion`.

use crate::error::UpdateError;
use minisign_verify::{PublicKey, Signature};

/// What [`RELEASE_PUBLIC_KEY`] holds until the owner generates the release
/// key. While it is this, `mailsave update` refuses to install anything.
pub const PLACEHOLDER: &str = "MAILSAVE-RELEASE-KEY-NOT-SET";

/// MailSave's release signing key, public half: the minisign key line that
/// starts `RW`.
///
/// PLACEHOLDER: replace with the second line of the decoded updater public
/// key once it exists (`base64 -d ~/.tauri/mailsave.key.pub | sed -n 2p`),
/// the same key that goes in `src-tauri/tauri.conf.json`. The publish job
/// refuses to release while this is still the placeholder.
pub const RELEASE_PUBLIC_KEY: &str = "RWTAj836Z2BCOoG7VduiT4gPR5VpISRaE5FVOqUNcM07vKfTFXI7VYsQ";

/// The signature file's name for a release asset.
pub fn signature_name(asset: &str) -> String {
    format!("{asset}.minisig")
}

/// Checks that `program` is `asset` of release `version`, signed with
/// `public_key` (a minisign key line), given the text of its `.minisig`.
///
/// # Errors
///
/// [`UpdateError::KeyNotConfigured`] while `public_key` is the
/// placeholder, before anything else is looked at, and
/// [`UpdateError::BadSignature`] for any signature that does not verify or
/// that names another file or version.
pub fn verify(program: &[u8], minisig: &str, public_key: &str, asset: &str, version: &str) -> Result<(), UpdateError> {
    let key = release_key(public_key)?;
    let bad = |why: &str| UpdateError::BadSignature(why.to_string());
    let signature = Signature::decode(minisig).map_err(|_| bad("the signature file is not a minisign signature"))?;
    // Legacy (not pre-hashed) signatures are refused: tauri's signer never
    // makes them.
    key.verify(program, &signature, false)
        .map_err(|e| UpdateError::BadSignature(e.to_string()))?;
    // Only now is the trusted comment trustworthy: the check above covers it.
    let fields: Vec<&str> = signature.trusted_comment().split('\t').collect();
    if !fields.contains(&format!("file:{asset}").as_str()) {
        return Err(bad("it was made for a different file"));
    }
    if !fields.contains(&format!("version:{version}").as_str()) {
        return Err(bad("it was not made for this version"));
    }
    Ok(())
}

/// The key to check against, refusing the placeholder.
///
/// # Errors
///
/// [`UpdateError::KeyNotConfigured`] for the placeholder and
/// [`UpdateError::BadSignature`] for a key that does not decode, which is a
/// mistake in this build rather than in the download.
pub fn release_key(public_key: &str) -> Result<PublicKey, UpdateError> {
    if public_key == PLACEHOLDER {
        return Err(UpdateError::KeyNotConfigured);
    }
    PublicKey::from_base64(public_key)
        .map_err(|_| UpdateError::BadSignature("the release key built into this copy is not a minisign key".into()))
}

#[cfg(test)]
pub(crate) mod vectors {
    //! Signatures made once with a throwaway key whose private half was
    //! never saved, over [`PROGRAM`], by the same `minisign` crate and in
    //! the same form as `tauri signer sign --app-version 0.3.0`.

    /// The pretend program every signature below covers.
    pub const PROGRAM: &[u8] = b"pretend this is the mailsave program";
    /// The throwaway key's public half.
    pub const KEY: &str = "RWTSC47hHbQ7SYTST6vAF99/7WL5ZyWVm0N5GHXh8+EPoyJAfnCyBTk9";
    /// Another key, which signed none of these.
    pub const OTHER_KEY: &str = "RWRPeBeW0o9RA3DuCCLf7IEYzlNCOUolJnMbqdopVfSJpsVhMezaHLTx";
    /// `mailsave-linux-x64` of 0.3.0, as the publish job signs it.
    pub const GOOD: &str = "untrusted comment: signature from tauri secret key
RUTSC47hHbQ7SdX2c2WihI/v4HOOfjBYx6sFOH1KWxPTskibBoPNPc7KCPgXhYPNJRN2Ri9eOqAuOIBxlnHrtR0gjrWqPQH0/gk=
trusted comment: timestamp:1797609909\tfile:mailsave-linux-x64\tversion:0.3.0
GBIl8PVIxfm6DWRS1n21auBW1AMKLbgveag80BdQ+/D+klk1xwmdEwybMQu2af8jT6+XV0ep846gKQILq7zOAQ==
";
    /// Signed without a version, as `tauri signer sign` does without
    /// `--app-version`.
    pub const NO_VERSION: &str = "untrusted comment: signature from tauri secret key
RUTSC47hHbQ7SUegA/vXPsR0l4Uj5TCWxpAQygmZ+EQnJ1brb+hPzRe6Maf8YhMuDscS3nXuzWLTnraJDqGHzHQh9/SytjTyeQ4=
trusted comment: timestamp:1797609909\tfile:mailsave-linux-x64
UtHPLcLgjNfooWvdd6Zp2aDkWwN1O3YmddWlbC6gjowG4uXrMjh/wwZdhEnuXnICFLCejckwx8xDvpe9bRbMAg==
";
    /// A genuine signature for the older 0.2.0.
    pub const OLD_VERSION: &str = "untrusted comment: signature from tauri secret key
RUTSC47hHbQ7SaNd5M0E7yUkrctdZq4RTuTrxthzy30Gly/vxZfRIqjyoZ/NWD4XzP7ToCcb44WOr1so0NEK3RZYtV1jMKoQSA0=
trusted comment: timestamp:1797609909\tfile:mailsave-linux-x64\tversion:0.2.0
9wq9u11pOzVpxyAdDA2QIgIwi73hyupIHdCNRBHeA5GR4C40KpqW1OpthEk/YYGt2Jgxm4rtcsiBTLNGqxRDDw==
";
    /// A genuine signature made for the Windows build's name.
    pub const OTHER_FILE: &str = "untrusted comment: signature from tauri secret key
RUTSC47hHbQ7SX9BOW48Q5g+voi/ah7MziK0wKW25WasEhth95FqhkFxhtbPhZnH+Snqqs6Z8MDduvOD+dhHY1STdB4p7tIBSw4=
trusted comment: timestamp:1797609909\tfile:mailsave-windows-x64.exe\tversion:0.3.0
Iuxh6TpyZjeHCfn/oRqzbTsDRYSmW1d7HxLYr0eOIBX19R1JdeG9H+Cuzs/s/PRefi8M3lvRr+2rpYnMH+p0DQ==
";
    /// Made with [`OTHER_KEY`]'s private half.
    pub const BY_OTHER_KEY: &str = "untrusted comment: signature from tauri secret key
RURPeBeW0o9RA/PQUZq0r4AM1fJJ9TDMZYA24JLpXsvpf+cDN0YkCZZ+dF/BWP7Ua19z+4jvgvX+0GiWqkNmETcQ2LGQHMR9zAM=
trusted comment: timestamp:1797609909\tfile:mailsave-linux-x64\tversion:0.3.0
tTmVQ9AMa04dK35OMlVk4AxT9B4njiO0cTs5mx7Pz9waxGpgo8VeUcjuAxgwEup7dpna4JQZ5L35lgV2iECrAQ==
";
}

#[cfg(test)]
mod tests {
    use super::vectors::*;
    use super::*;

    fn check(program: &[u8], minisig: &str, key: &str) -> Result<(), UpdateError> {
        verify(program, minisig, key, "mailsave-linux-x64", "0.3.0")
    }

    fn why(result: Result<(), UpdateError>) -> String {
        match result {
            Err(UpdateError::BadSignature(why)) => why,
            other => panic!("expected a bad signature, got {other:?}"),
        }
    }

    #[test]
    fn a_genuine_signature_for_this_file_and_version_passes() {
        check(PROGRAM, GOOD, KEY).unwrap();
        // Windows line endings, as a download may arrive, do not matter.
        check(PROGRAM, &GOOD.replace('\n', "\r\n"), KEY).unwrap();
        assert_eq!(signature_name("mailsave-linux-x64"), "mailsave-linux-x64.minisig");
    }

    #[test]
    fn anything_else_is_refused_and_says_why() {
        assert!(why(check(b"a changed program", GOOD, KEY)).contains("verification failed"));
        assert!(why(check(PROGRAM, BY_OTHER_KEY, KEY)).contains("different key"));
        assert!(why(check(PROGRAM, GOOD, OTHER_KEY)).contains("different key"));
        assert_eq!(why(check(PROGRAM, OTHER_FILE, KEY)), "it was made for a different file");
        assert_eq!(
            why(check(PROGRAM, OLD_VERSION, KEY)),
            "it was not made for this version"
        );
        assert_eq!(why(check(PROGRAM, NO_VERSION, KEY)), "it was not made for this version");
        assert_eq!(
            why(check(PROGRAM, "not a signature", KEY)),
            "the signature file is not a minisign signature"
        );
        assert!(why(check(PROGRAM, GOOD, "RWnotakey")).contains("not a minisign key"));
    }

    #[test]
    fn the_placeholder_key_refuses_before_looking_at_anything() {
        let err = check(PROGRAM, GOOD, PLACEHOLDER).unwrap_err();
        assert!(matches!(err, UpdateError::KeyNotConfigured));
        assert!(err.to_string().contains("won't install one"), "{err}");
        assert!(matches!(release_key(PLACEHOLDER), Err(UpdateError::KeyNotConfigured)));
        assert!(release_key(KEY).is_ok());
    }
}
