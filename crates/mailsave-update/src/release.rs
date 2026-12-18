//! What GitHub says the latest release is, and whether it is newer.

use crate::error::UpdateError;
use crate::web::Web;
use crate::{REPO, latest_release_url};

/// One file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// Its name, such as `mailsave-linux-x64`.
    pub name: String,
    /// Its API address, which serves the file itself when asked for
    /// `application/octet-stream`.
    pub url: String,
}

/// A published release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The version, without the tag's leading `v`.
    pub version: String,
    /// The release's page, where its notes are.
    pub page: String,
    /// The files attached to it.
    pub assets: Vec<Asset>,
}

impl Release {
    /// The attached file called `name`, if there is one.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// The answer to "is there anything newer?".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// The running version is the latest, or newer than it.
    UpToDate {
        /// The latest release's version, for the one-line log.
        latest: String,
    },
    /// A strictly higher release exists.
    Available(Release),
}

/// Reads GitHub's answer for the latest release.
///
/// # Errors
///
/// [`UpdateError::Unexpected`] when it is not JSON or has no tag.
pub fn parse_release(json: &str) -> Result<Release, UpdateError> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| UpdateError::Unexpected(e.to_string()))?;
    let text = |value: &serde_json::Value, key: &str| value.get(key).and_then(|x| x.as_str()).map(str::to_string);
    let tag = text(&v, "tag_name").ok_or_else(|| UpdateError::Unexpected("no tag_name".into()))?;
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: text(a, "name")?,
                        url: text(a, "url")?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        page: text(&v, "html_url").unwrap_or_else(|| format!("https://github.com/{REPO}/releases")),
        assets,
    })
}

/// Is `candidate` strictly higher than `current`? Both are
/// `major.minor.patch`, compared as numbers, so 0.10.0 comes after 0.9.0.
/// Anything unreadable is never newer, so an odd tag cannot trigger an
/// update (spec UP-7: only ever move up).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fn numbers(v: &str) -> Option<[u64; 3]> {
        let mut parts = v.trim().trim_start_matches('v').split('.').map(|p| {
            (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse::<u64>().ok())
                .flatten()
        });
        let out = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(out)
    }
    matches!((numbers(candidate), numbers(current)), (Some(a), Some(b)) if a > b)
}

/// Asks GitHub whether a release newer than `current` exists.
///
/// # Errors
///
/// Whatever [`Web::text`] or [`parse_release`] gives back.
pub fn check(web: &dyn Web, current: &str) -> Result<Check, UpdateError> {
    let release = parse_release(&web.text(&latest_release_url())?)?;
    if is_newer(&release.version, current) {
        Ok(Check::Available(release))
    } else {
        Ok(Check::UpToDate {
            latest: release.version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Answers(Result<String, ()>);

    impl Web for Answers {
        fn text(&self, url: &str) -> Result<String, UpdateError> {
            assert_eq!(url, "https://api.github.com/repos/markcastle/mailsave/releases/latest");
            self.0.clone().map_err(|()| UpdateError::NotFound)
        }
        fn bytes(&self, _: &str) -> Result<Vec<u8>, UpdateError> {
            unreachable!("checking downloads nothing")
        }
    }

    fn latest(tag: &str) -> Answers {
        Answers(Ok(format!(
            r#"{{"tag_name": "{tag}", "html_url": "https://github.com/markcastle/mailsave/releases/tag/{tag}", "assets": []}}"#
        )))
    }

    #[test]
    fn a_higher_release_is_offered_and_nothing_else_is() {
        let Check::Available(release) = check(&latest("v0.3.0"), "0.2.5").unwrap() else {
            panic!("expected an update");
        };
        assert_eq!(release.version, "0.3.0");
        assert_eq!(
            release.page,
            "https://github.com/markcastle/mailsave/releases/tag/v0.3.0"
        );
        assert_eq!(release.asset("SHA256SUMS"), None);

        let same = check(&latest("v0.3.0"), "0.3.0").unwrap();
        assert_eq!(same, Check::UpToDate { latest: "0.3.0".into() });
        assert!(
            matches!(check(&latest("v0.3.0"), "0.4.0").unwrap(), Check::UpToDate { .. }),
            "never move down"
        );
        assert!(
            matches!(check(&latest("nightly"), "0.1.0").unwrap(), Check::UpToDate { .. }),
            "an odd tag is not an update"
        );
        assert!(matches!(check(&Answers(Err(())), "0.1.0"), Err(UpdateError::NotFound)));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.99.0"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.9.0", "0.10.0"));
        for odd in ["", "1.2", "1.2.3.4", "one.two.three", "1.2.3-beta", "+1.2.3", "1.-2.3"] {
            assert!(!is_newer(odd, "0.0.1"), "{odd}");
            assert!(!is_newer("9.9.9", odd), "{odd}");
        }
    }

    #[test]
    fn odd_replies_from_github_do_not_crash() {
        assert!(matches!(
            parse_release("<html>rate limited</html>"),
            Err(UpdateError::Unexpected(_))
        ));
        assert!(matches!(parse_release("{}"), Err(UpdateError::Unexpected(_))));
        let bare =
            parse_release(r#"{"tag_name":"v1.2.3","assets":[{"name":"x"},{"url":"y"},{"name":"ok","url":"u"}]}"#)
                .unwrap();
        assert_eq!(bare.version, "1.2.3");
        assert_eq!(bare.page, "https://github.com/markcastle/mailsave/releases");
        assert_eq!(
            bare.assets,
            [Asset {
                name: "ok".into(),
                url: "u".into()
            }]
        );
        assert_eq!(bare.asset("ok").map(|a| a.url.as_str()), Some("u"));
        assert!(parse_release(r#"{"tag_name":"v1.2.3"}"#).unwrap().assets.is_empty());
    }
}
