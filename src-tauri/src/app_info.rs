//! What the About part of Settings shows: name, version, licence, the commit
//! the build came from, and how this copy is updated. Everything here is
//! fixed when the binary is built, so nothing is guessed at run time.

use serde::Serialize;

use crate::update::InstallRoute;

/// Facts about this build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AppInfo {
    /// Always "MailSave".
    pub name: String,
    /// The running version, from the workspace `Cargo.toml`.
    pub version: String,
    /// SPDX licence expression, for example `MIT OR Apache-2.0`.
    pub licence: String,
    /// Short git commit of the build, or `unknown` outside a checkout.
    pub commit: String,
    /// The project's home on GitHub.
    pub repository: String,
    /// How this copy receives updates.
    pub install_route: InstallRoute,
}

impl AppInfo {
    /// The facts for this binary, given its version and install route.
    pub fn for_this_build(version: String, install_route: InstallRoute) -> Self {
        Self {
            name: "MailSave".into(),
            version,
            licence: env!("CARGO_PKG_LICENSE").into(),
            commit: env!("MAILSAVE_COMMIT").into(),
            repository: env!("CARGO_PKG_REPOSITORY").into(),
            install_route,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_workspace_licence_and_repository() {
        let info = AppInfo::for_this_build("0.1.0".into(), InstallRoute::Development);
        assert_eq!(info.name, "MailSave");
        assert_eq!(info.licence, "MIT OR Apache-2.0");
        assert_eq!(info.repository, "https://github.com/markcastle/mailsave");
        assert!(!info.commit.is_empty());
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["installRoute"], "development");
        assert_eq!(json["version"], "0.1.0");
    }
}
