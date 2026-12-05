//! Every dux URL any surface links to, in one place so the terminal UI and the
//! web UI cannot disagree.

/// The marketing/documentation site.
pub const WEBSITE: &str = "https://getdux.app";

/// The generated docs section of the website.
pub const DOCS: &str = "https://getdux.app/docs";

/// `owner/repo`: the one place the coordinates are spelled out.
pub(crate) const REPO_SLUG: &str = "patrickdappollonio/dux";

/// The source repository.
pub(crate) const REPO: &str = "https://github.com/patrickdappollonio/dux";

/// The releases index, and the fallback when no release matches the running
/// version.
pub const RELEASES: &str = "https://github.com/patrickdappollonio/dux/releases";

/// The GitHub REST API root; callers pass it in, so tests can point at a local
/// server instead of the network.
pub const GITHUB_API_BASE: &str = "https://api.github.com";

/// The web page for one release tag, e.g. `v0.6.0`; prefer the API's `html_url`
/// when you have it, as this needs only the version string.
pub fn release_tag(version: &str) -> String {
    format!("{RELEASES}/tag/{version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_url_is_https_and_has_no_trailing_slash() {
        for url in [WEBSITE, DOCS, REPO, RELEASES, GITHUB_API_BASE] {
            assert!(url.starts_with("https://"), "{url} is not https");
            assert!(!url.ends_with('/'), "{url} has a trailing slash");
        }
    }

    #[test]
    fn repo_urls_are_built_from_the_one_slug() {
        assert!(REPO.ends_with(REPO_SLUG), "{REPO} must name {REPO_SLUG}");
        assert_eq!(RELEASES, format!("{REPO}/releases"));
    }

    #[test]
    fn release_tag_points_at_the_versions_own_page() {
        assert_eq!(
            release_tag("v0.6.0"),
            "https://github.com/patrickdappollonio/dux/releases/tag/v0.6.0"
        );
    }
}
