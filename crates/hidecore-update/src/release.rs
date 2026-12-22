//! What GitHub says of the latest release.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use semver::Version;
use serde::Deserialize;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

/// Where releases are published.
pub const RELEASES_PAGE: &str = "https://github.com/youhide/hideCore/releases";
/// Where to ask for the latest.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub(crate) const LATEST: &str = "https://api.github.com/repos/youhide/hideCore/releases/latest";

/// To connect, and to begin to answer.
const TIMEOUT: Duration = Duration::from_secs(30);
/// For a whole package, on a slow line.
const PATIENCE: Duration = Duration::from_secs(2 * 60 * 60);

/// A newer release, and its file for this system if it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub page: String,
    pub package: Option<Package>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub url: String,
    /// Bytes.
    pub size: u64,
    /// In hexadecimal.
    pub sha256: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    /// `sha256:…`
    digest: Option<String>,
}

/// A client for `feed` and what it leads to: over HTTPS only, unless the feed
/// itself is not, as in tests.
pub(crate) fn agent(feed: &str) -> Agent {
    // ring lacks post-quantum key exchange, which public files do not need, and
    // builds everywhere with no tools beyond Rust's.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(feed.starts_with("https://"))
        .http_status_as_error(false)
        .timeout_connect(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        .timeout_recv_body(Some(PATIENCE))
        .user_agent(concat!("hideCore/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

pub(crate) fn latest(feed: &str, current: &Version, suffix: &str) -> io::Result<Option<Release>> {
    let mut answer = agent(feed)
        .get(feed)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| io::Error::other(format!("GitHub does not answer: {error}")))?;
    match answer.status().as_u16() {
        200 => {}
        // There is no release yet.
        404 => return Ok(None),
        403 | 429 => {
            return Err(io::Error::other(
                "GitHub was asked too often from this network: try again in an hour",
            ));
        }
        status => return Err(io::Error::other(format!("GitHub answered {status}"))),
    }
    let json = answer
        .body_mut()
        .read_to_string()
        .map_err(io::Error::other)?;
    newer(&json, current, suffix)
}

/// Reads GitHub's answer: the release, if it is newer than `current`, with
/// the file whose name ends in `suffix`.
fn newer(json: &str, current: &Version, suffix: &str) -> io::Result<Option<Release>> {
    let release: GithubRelease = serde_json::from_str(json)?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = &release.tag_name;
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .map_err(|_| io::Error::other(format!("the latest release, {tag:?}, is no version")))?;
    if version <= *current {
        return Ok(None);
    }
    let package = release.assets.into_iter().find_map(|asset| {
        let sha256 = asset.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
        // The unversioned copy of the same file would do as well.
        asset.name.ends_with(suffix).then_some(Package {
            url: asset.browser_download_url,
            size: asset.size,
            sha256,
        })
    });
    Ok(Some(Release {
        version,
        page: release.html_url,
        package,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, more: &str) -> String {
        format!(
            r#"{{"tag_name": "{tag}", "html_url": "https://example.com/{tag}"{more}, "assets": [
                {{"name": "SHA256SUMS", "browser_download_url": "x", "size": 1, "digest": "sha256:00"}},
                {{"name": "hideCore-9.0.0-macos-universal.dmg", "browser_download_url": "https://example.com/a",
                  "size": 7, "digest": "sha256:ABcd"}},
                {{"name": "hidecore-9.0.0-linux.tar.gz", "browser_download_url": "y", "size": 1, "digest": null}}
            ]}}"#
        )
    }

    #[test]
    fn only_a_newer_release_counts() {
        let current = Version::new(0, 2, 0);
        let newer = |tag: &str, more: &str| newer(&answer(tag, more), &current, "-universal.dmg");
        for old in ["v0.2.0", "0.1.9", "v0.2.0-beta.1"] {
            assert_eq!(newer(old, "").unwrap(), None, "{old}");
        }
        assert_eq!(newer("v1.0.0", r#", "draft": true"#).unwrap(), None);
        assert_eq!(newer("v1.0.0", r#", "prerelease": true"#).unwrap(), None);
        assert!(newer("latest", "").is_err());
        let release = newer("v0.10.0", "").unwrap().unwrap();
        assert_eq!(release.version, Version::new(0, 10, 0));
        assert_eq!(
            release.package,
            Some(Package {
                url: "https://example.com/a".into(),
                size: 7,
                sha256: "abcd".into(),
            })
        );
    }

    /// `cargo test -p hidecore-update -- --ignored`
    #[test]
    #[ignore = "asks GitHub"]
    fn github_answers() {
        latest(LATEST, &Version::new(9999, 0, 0), "").expect("an answer that can be read");
    }

    #[test]
    fn a_file_without_a_checksum_is_none() {
        let release = newer(
            &answer("v9.0.0", ""),
            &Version::new(0, 1, 0),
            "-linux.tar.gz",
        );
        assert_eq!(release.unwrap().unwrap().package, None);
    }
}
