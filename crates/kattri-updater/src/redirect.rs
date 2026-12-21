//! Bounded, HTTPS-only redirect allow-listing for manifest and artifact transports.
//!
//! By default, transports refuse all redirects (`allowed_redirect_hosts` is empty). When a caller
//! configures an explicit allow-list (for example GitHub Releases redirecting to
//! `release-assets.githubusercontent.com`), at most [`MAX_REDIRECT_HOPS`] HTTPS redirects are
//! followed, and every hop must remain HTTPS without userinfo on the configured origin or an
//! allow-listed host.

use reqwest::Url;
use reqwest::redirect::Policy;

use crate::UpdateError;

/// Maximum number of HTTP redirects followed when an explicit allow-list is configured.
pub const MAX_REDIRECT_HOPS: usize = 3;

/// Default HTTPS redirect hosts used by GitHub Releases asset downloads.
pub const GITHUB_RELEASE_REDIRECT_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Validate and normalize a caller-supplied list of allow-listed HTTPS redirect hostnames.
pub(crate) fn normalize_redirect_hosts(
    hosts: &[&str],
    origin_error: &UpdateError,
) -> Result<Vec<String>, UpdateError> {
    let mut normalized = Vec::with_capacity(hosts.len());
    for raw in hosts {
        let host = raw.trim().to_ascii_lowercase();
        if host.is_empty()
            || host.contains('*')
            || host.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, '/' | '\\' | ':' | '@' | '?' | '#')
            })
        {
            return Err(origin_error.clone());
        }
        let probe = Url::parse(&format!("https://{host}/")).map_err(|_| origin_error.clone())?;
        if probe.host_str() != Some(host.as_str()) {
            return Err(origin_error.clone());
        }
        if !normalized.contains(&host) {
            normalized.push(host);
        }
    }
    Ok(normalized)
}

/// True when `url` is `https://` with a host, no userinfo, and no fragment.
pub(crate) fn is_https_no_userinfo(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && !has_raw_userinfo(url)
        && url.fragment().is_none()
}

fn has_raw_userinfo(url: &Url) -> bool {
    let Some((_, authority_and_path)) = url.as_str().split_once("://") else {
        return true;
    };
    let authority = authority_and_path
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    authority.contains('@')
}

/// Check whether `url` is on `allowed_origin` or one of `allowed_hosts` over HTTPS without userinfo.
pub(crate) fn is_allowed_target(url: &Url, allowed_origin: &Url, allowed_hosts: &[String]) -> bool {
    if !is_https_no_userinfo(url) {
        return false;
    }
    if url.origin() == allowed_origin.origin() {
        return true;
    }
    url.host_str().is_some_and(|host| {
        allowed_hosts
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(host))
    })
}

/// Build a reqwest redirect policy: `Policy::none()` when `allowed_hosts` is empty, otherwise
/// up to [`MAX_REDIRECT_HOPS`] HTTPS redirects restricted to `allowed_origin` and `allowed_hosts`.
pub(crate) fn build_redirect_policy(allowed_origin: Url, allowed_hosts: Vec<String>) -> Policy {
    if allowed_hosts.is_empty() {
        return Policy::none();
    }
    Policy::custom(move |attempt| {
        if attempt.previous().len() > MAX_REDIRECT_HOPS {
            return attempt.stop();
        }
        if is_allowed_target(attempt.url(), &allowed_origin, &allowed_hosts) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Validate the final response URL, redirect flag, and HTTP status against the redirect policy.
pub(crate) fn validate_final_response(
    initial_url: &Url,
    allowed_origin: &Url,
    allowed_hosts: &[String],
    final_url: &Url,
    redirected: bool,
    status: u16,
    is_manifest: bool,
) -> Result<(), UpdateError> {
    let origin_error = if is_manifest {
        UpdateError::ManifestOrigin
    } else {
        UpdateError::ArtifactOrigin
    };
    let redirect_error = if is_manifest {
        UpdateError::ManifestRedirect
    } else {
        UpdateError::ArtifactRedirect
    };
    if allowed_hosts.is_empty() {
        if final_url.origin() != allowed_origin.origin() {
            return Err(origin_error);
        }
        if redirected || final_url.as_str() != initial_url.as_str() || (300..400).contains(&status)
        {
            return Err(redirect_error);
        }
        return Ok(());
    }

    if (300..400).contains(&status) {
        return Err(redirect_error);
    }
    if !is_allowed_target(final_url, allowed_origin, allowed_hosts) {
        return Err(origin_error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rejects_wildcards_schemes_ports_and_userinfo() {
        for bad in [
            "",
            "*.githubusercontent.com",
            "https://github.com",
            "github.com:443",
            "github.com/path",
            "user@github.com",
        ] {
            assert_eq!(
                normalize_redirect_hosts(&[bad], &UpdateError::ArtifactOrigin),
                Err(UpdateError::ArtifactOrigin),
                "expected {bad:?} to be rejected"
            );
        }
        assert_eq!(
            normalize_redirect_hosts(GITHUB_RELEASE_REDIRECT_HOSTS, &UpdateError::ArtifactOrigin),
            Ok(vec![
                "github.com".to_owned(),
                "objects.githubusercontent.com".to_owned(),
                "release-assets.githubusercontent.com".to_owned(),
            ])
        );
    }

    #[test]
    fn validate_final_response_allows_github_cdn_only_when_allowlisted() {
        let initial =
            Url::parse("https://github.com/Archerkattri/jetfin/releases/download/v1.0.7/app.msi")
                .expect("initial");
        let origin = Url::parse("https://github.com/").expect("origin");
        let cdn = Url::parse(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123",
        )
        .expect("cdn");

        // Strict default (empty allow-list) rejects cross-origin redirect.
        assert_eq!(
            validate_final_response(&initial, &origin, &[], &cdn, true, 200, false),
            Err(UpdateError::ArtifactOrigin)
        );

        let hosts =
            normalize_redirect_hosts(GITHUB_RELEASE_REDIRECT_HOSTS, &UpdateError::ArtifactOrigin)
                .expect("hosts");
        assert_eq!(
            validate_final_response(&initial, &origin, &hosts, &cdn, true, 200, false),
            Ok(())
        );

        // Non-allowlisted host, HTTP downgrade, or unfollowed 302 remain rejected.
        let evil = Url::parse("https://evil.example/app.msi").expect("evil");
        assert_eq!(
            validate_final_response(&initial, &origin, &hosts, &evil, true, 200, false),
            Err(UpdateError::ArtifactOrigin)
        );
        let http_cdn =
            Url::parse("http://release-assets.githubusercontent.com/app.msi").expect("http");
        assert_eq!(
            validate_final_response(&initial, &origin, &hosts, &http_cdn, true, 200, false),
            Err(UpdateError::ArtifactOrigin)
        );
        assert_eq!(
            validate_final_response(&initial, &origin, &hosts, &initial, true, 302, false),
            Err(UpdateError::ArtifactRedirect)
        );
    }
}
