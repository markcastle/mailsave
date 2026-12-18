//! Which build of MailSave belongs on this computer.
//!
//! Release files carry no version in their names
//! (`mailsave-linux-x64`, not `mailsave-0.3.0-linux-x64`), so the address
//! of "the latest Windows installer" never changes (spec PF-4).

/// A kind of computer MailSave publishes builds for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    /// Windows on 64-bit Intel or AMD.
    WindowsX64,
    /// macOS on Apple silicon or Intel: one universal file serves both.
    MacosUniversal,
    /// Linux on 64-bit Intel or AMD.
    LinuxX64,
}

impl Platform {
    /// Every platform, in the order releases list them.
    pub const ALL: [Platform; 3] = [Platform::WindowsX64, Platform::MacosUniversal, Platform::LinuxX64];

    /// The platform for an `std::env::consts::OS` and `ARCH` pair, or
    /// `None` when MailSave has no build for it.
    pub fn from_os_arch(os: &str, arch: &str) -> Option<Platform> {
        match (os, arch) {
            ("windows", "x86_64") => Some(Platform::WindowsX64),
            ("macos", "aarch64" | "x86_64") => Some(Platform::MacosUniversal),
            ("linux", "x86_64") => Some(Platform::LinuxX64),
            _ => None,
        }
    }

    /// The platform this program was built for, if MailSave publishes one.
    pub fn current() -> Option<Platform> {
        Platform::from_os_arch(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// A short name for people: "Windows x64".
    pub fn name(self) -> &'static str {
        match self {
            Platform::WindowsX64 => "Windows x64",
            Platform::MacosUniversal => "macOS universal",
            Platform::LinuxX64 => "Linux x64",
        }
    }

    /// The `mailsave` command-line program's release file.
    pub fn cli_asset(self) -> &'static str {
        match self {
            Platform::WindowsX64 => "mailsave-windows-x64.exe",
            Platform::MacosUniversal => "mailsave-macos-universal",
            Platform::LinuxX64 => "mailsave-linux-x64",
        }
    }

    /// The desktop app's installer. On Linux this is the AppImage, which
    /// the desktop updater can replace; [`LINUX_DEB`] is the other way to
    /// install there.
    pub fn installer_asset(self) -> &'static str {
        match self {
            Platform::WindowsX64 => "MailSave-windows-x64-setup.exe",
            Platform::MacosUniversal => "MailSave-macos-universal.dmg",
            Platform::LinuxX64 => "MailSave-linux-x64.AppImage",
        }
    }
}

/// The desktop app as a Debian package, for Debian and Ubuntu. Installed
/// this way it is updated by installing the new package (spec UP-10).
pub const LINUX_DEB: &str = "MailSave-linux-x64.deb";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_computer_has_a_build_and_others_do_not() {
        assert_eq!(Platform::from_os_arch("windows", "x86_64"), Some(Platform::WindowsX64));
        assert_eq!(
            Platform::from_os_arch("macos", "aarch64"),
            Some(Platform::MacosUniversal)
        );
        assert_eq!(
            Platform::from_os_arch("macos", "x86_64"),
            Some(Platform::MacosUniversal)
        );
        assert_eq!(Platform::from_os_arch("linux", "x86_64"), Some(Platform::LinuxX64));
        assert_eq!(Platform::from_os_arch("linux", "aarch64"), None);
        assert_eq!(Platform::from_os_arch("windows", "aarch64"), None);
        assert_eq!(Platform::from_os_arch("freebsd", "x86_64"), None);
        // The tests run on a supported computer.
        assert!(Platform::current().is_some());
    }

    #[test]
    fn asset_names_match_the_release_workflow_and_carry_no_version() {
        let names: Vec<_> = Platform::ALL
            .iter()
            .flat_map(|p| [p.cli_asset(), p.installer_asset(), p.name()])
            .collect();
        assert_eq!(
            names,
            [
                "mailsave-windows-x64.exe",
                "MailSave-windows-x64-setup.exe",
                "Windows x64",
                "mailsave-macos-universal",
                "MailSave-macos-universal.dmg",
                "macOS universal",
                "mailsave-linux-x64",
                "MailSave-linux-x64.AppImage",
                "Linux x64",
            ]
        );
        assert_eq!(LINUX_DEB, "MailSave-linux-x64.deb");
    }
}
