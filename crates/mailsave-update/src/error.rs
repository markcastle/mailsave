//! Everything that can stop an update, each in words that say what to do.

use crate::platform::Platform;

/// Why `mailsave update` could not check, download or install.
///
/// None of these leave anything half done: the running program is only
/// replaced after every check has passed, and the replacement itself is
/// one step done by the operating system.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// GitHub has no latest release for the repository (none published yet,
    /// or the repository is not public).
    #[error("Couldn't find a published MailSave release on GitHub")]
    NotFound,
    /// GitHub refused the request. Without a token that almost always means
    /// its limit on requests from one address was reached.
    #[error(
        "GitHub refused the request, which usually means too many requests came from this address. Wait an hour and try again"
    )]
    Refused,
    /// The request did not get an answer.
    #[error("Couldn't reach GitHub ({0}). Check your internet connection and try again")]
    Network(String),
    /// GitHub answered with something this program does not understand.
    #[error("GitHub sent something unexpected ({0})")]
    Unexpected(String),
    /// This computer is not one MailSave publishes a program for.
    #[error("There is no MailSave program for this kind of computer ({os}, {arch})")]
    UnsupportedPlatform {
        /// `std::env::consts::OS`.
        os: String,
        /// `std::env::consts::ARCH`.
        arch: String,
    },
    /// The release does not carry the build for this platform.
    #[error("Release {version} has no {} build ({})", platform.name(), platform.cli_asset())]
    NoBuild {
        /// The release's version.
        version: String,
        /// The platform asked for.
        platform: Platform,
    },
    /// The download does not match `SHA256SUMS`, or the release has no
    /// usable `SHA256SUMS`.
    #[error("The download didn't match the release's checksum, so it was thrown away. Nothing was changed. Try again")]
    BadChecksum,
    /// The release has no signature for the build.
    #[error("Release {version} has no signature for {asset}, so it can't be trusted. Nothing was changed")]
    NoSignature {
        /// The release's version.
        version: String,
        /// The build that is unsigned.
        asset: String,
    },
    /// The signature does not verify against MailSave's release key, or it
    /// was made for another file or version.
    #[error("The download's signature didn't check out ({0}), so it was thrown away. Nothing was changed")]
    BadSignature(String),
    /// This build of MailSave was made before the release signing key
    /// existed, so it has nothing to check a signature against.
    #[error(
        "This copy of MailSave has no release signing key built in, so it can't check that a download is genuine and won't install one. Reinstall from the latest release instead; see the README"
    )]
    KeyNotConfigured,
    /// Every check passed but the program could not be put in place.
    #[error(
        "Couldn't replace the installed copy ({0}). Check you can write to the folder it is in, or reinstall with the install script"
    )]
    Install(String),
}
