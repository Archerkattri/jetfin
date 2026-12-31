//! GitHub Releases lookup and self-update download/launch.
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub(crate) const API_URL: &str = "https://api.github.com/repos/Archerkattri/jetfin/releases/latest";
pub(crate) const API_RELEASES_URL: &str =
    "https://api.github.com/repos/Archerkattri/jetfin/releases?per_page=20";
pub(crate) const RELEASE_PAGE_URL: &str = "https://github.com/Archerkattri/jetfin/releases";
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/Archerkattri/jetfin/releases/download/";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_RELEASES_LIST_BYTES: usize = 1024 * 1024;

pub(crate) fn is_prerelease_version(version: &str) -> bool {
    semver::Version::parse(version.trim_start_matches('v'))
        .is_ok_and(|parsed| !parsed.pre.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseCheckError {
    Network,
    HttpStatus,
    TooLarge,
    InvalidResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseCheckResult {
    Current {
        latest_version: String,
    },
    Newer {
        latest_version: String,
        download_url: Option<String>,
        sha256_url: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseInstallError {
    InvalidUrl,
    Network,
    HttpStatus,
    TooLarge,
    ChecksumMissing,
    ChecksumMismatch,
    Io,
    LaunchFailed,
}

impl ReleaseInstallError {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::InvalidUrl => "The release download address was rejected.",
            Self::Network => "Could not download the update from GitHub.",
            Self::HttpStatus => "GitHub returned an error while downloading the update.",
            Self::TooLarge => "The downloaded update exceeded the size limit.",
            Self::ChecksumMissing => "This release has no matching SHA-256 checksum.",
            Self::ChecksumMismatch => "The downloaded update failed SHA-256 verification.",
            Self::Io => "Could not save the downloaded update to disk.",
            Self::LaunchFailed => "Could not start the downloaded installer.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseInstallStage {
    CheckingChecksum,
    Downloading {
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    Verifying,
    Installing,
}

impl ReleaseInstallStage {
    // Progress uses try_send. Some stages may be skipped under backpressure.
    pub(super) fn can_follow(&self, previous: &Self) -> bool {
        match (previous, self) {
            (
                Self::Downloading {
                    downloaded_bytes: old,
                    ..
                },
                Self::Downloading {
                    downloaded_bytes: new,
                    ..
                },
            ) => new >= old,
            (Self::CheckingChecksum, _) | (_, Self::Installing) => true,
            (Self::Downloading { .. }, Self::Verifying) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseInstallOutcome {
    pub(crate) version: String,
    pub(crate) should_exit: bool,
    pub(crate) launched_installer: bool,
}

#[derive(Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

fn select_platform_asset_url(
    assets: &[GithubReleaseAsset],
    os: &str,
    arch: &str,
) -> (Option<String>, Option<String>) {
    let suffixes: &[&str] = match (os, arch) {
        ("windows", "x86_64") => &["-x64.msi", "-universal.msi", "-x64-portable.zip"],
        ("windows", "aarch64") => &["-arm64.msi", "-universal.msi", "-arm64-portable.zip"],
        ("macos", "aarch64" | "x86_64") => &["-macos-universal.dmg", "-universal.pkg", ".pkg"],
        ("linux", "x86_64") => &[
            "-linux-x64.AppImage",
            "_amd64.deb",
            "-amd64.deb",
            ".x86_64.rpm",
            "-x86_64.rpm",
            "-linux-x64.flatpak",
        ],
        ("linux", "aarch64") => &[
            "-linux-arm64.AppImage",
            "_arm64.deb",
            "-arm64.deb",
            ".aarch64.rpm",
            "-aarch64.rpm",
            "-linux-arm64.flatpak",
        ],
        _ => return (None, None),
    };
    for suffix in suffixes {
        for asset in assets.iter().filter(|asset| {
            !asset.name.ends_with(".sha256")
                && asset.name.ends_with(suffix)
                && asset
                    .browser_download_url
                    .starts_with(RELEASE_DOWNLOAD_PREFIX)
                && sanitize_asset_filename(&asset.browser_download_url).as_deref()
                    == Some(asset.name.as_str())
        }) {
            let sha_name = format!("{}.sha256", asset.name);
            let sha_url = assets
                .iter()
                .find(|candidate| {
                    candidate.name == sha_name
                        && candidate.browser_download_url.strip_suffix(".sha256")
                            == Some(asset.browser_download_url.as_str())
                })
                .map(|candidate| candidate.browser_download_url.clone());
            if let Some(sha_url) = sha_url {
                return (Some(asset.browser_download_url.clone()), Some(sha_url));
            }
        }
    }
    (None, None)
}

fn validate_release_candidate(
    release: &GithubRelease,
    allow_prerelease: bool,
) -> Option<semver::Version> {
    if release.draft {
        return None;
    }
    if release.html_url != RELEASE_PAGE_URL
        && release.html_url != format!("{RELEASE_PAGE_URL}/tag/{}", release.tag_name)
    {
        return None;
    }
    let version = release.tag_name.strip_prefix('v')?;
    let parsed = semver::Version::parse(version).ok()?;
    if !allow_prerelease && (release.prerelease || !parsed.pre.is_empty()) {
        return None;
    }
    Some(parsed)
}

fn compare_release(
    release: &GithubRelease,
    parsed: semver::Version,
    current_version: &str,
    channel: kattri_settings::UpdateChannel,
) -> Result<ReleaseCheckResult, ReleaseCheckError> {
    let current =
        semver::Version::parse(current_version).map_err(|_| ReleaseCheckError::InvalidResponse)?;
    let latest_version = parsed.to_string();
    let offer_switch = channel == kattri_settings::UpdateChannel::Stable
        && !current.pre.is_empty()
        && parsed.pre.is_empty();
    if parsed.cmp_precedence(&current).is_gt() || offer_switch {
        let (download_url, sha256_url) = select_platform_asset_url(
            &release.assets,
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
        Ok(ReleaseCheckResult::Newer {
            latest_version,
            download_url,
            sha256_url,
        })
    } else {
        Ok(ReleaseCheckResult::Current { latest_version })
    }
}

/// True when a release offer moves from a pre-release build to a stable release
/// whose version is not newer than the running build.
pub(crate) fn is_channel_switch(version: &str, current_version: &str) -> bool {
    let Ok(target) = semver::Version::parse(version.trim_start_matches('v')) else {
        return false;
    };
    let Ok(current) = semver::Version::parse(current_version.trim_start_matches('v')) else {
        return false;
    };
    target.cmp_precedence(&current).is_lt() && target.pre.is_empty() && !current.pre.is_empty()
}

pub(crate) fn parse_latest_release(
    bytes: &[u8],
    current_version: &str,
) -> Result<ReleaseCheckResult, ReleaseCheckError> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(ReleaseCheckError::TooLarge);
    }
    let release: GithubRelease =
        serde_json::from_slice(bytes).map_err(|_| ReleaseCheckError::InvalidResponse)?;
    let parsed =
        validate_release_candidate(&release, false).ok_or(ReleaseCheckError::InvalidResponse)?;
    compare_release(
        &release,
        parsed,
        current_version,
        kattri_settings::UpdateChannel::Stable,
    )
}

pub(crate) fn parse_nightly_releases(
    bytes: &[u8],
    current_version: &str,
) -> Result<ReleaseCheckResult, ReleaseCheckError> {
    if bytes.len() > MAX_RELEASES_LIST_BYTES {
        return Err(ReleaseCheckError::TooLarge);
    }
    let releases: Vec<GithubRelease> =
        serde_json::from_slice(bytes).map_err(|_| ReleaseCheckError::InvalidResponse)?;
    let mut best: Option<(semver::Version, &GithubRelease)> = None;
    for release in &releases {
        let Some(parsed) = validate_release_candidate(release, true) else {
            continue;
        };
        let replace = best
            .as_ref()
            .is_none_or(|(best_version, _)| parsed.cmp_precedence(best_version).is_gt());
        if replace {
            best = Some((parsed, release));
        }
    }
    let (parsed, release) = best.ok_or(ReleaseCheckError::InvalidResponse)?;
    compare_release(
        release,
        parsed,
        current_version,
        kattri_settings::UpdateChannel::Nightly,
    )
}

pub(crate) async fn fetch_latest(
    current_version: &str,
    channel: kattri_settings::UpdateChannel,
) -> Result<ReleaseCheckResult, ReleaseCheckError> {
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Kattri/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| ReleaseCheckError::Network)?;
    let (url, limit) = match channel {
        kattri_settings::UpdateChannel::Stable => (API_URL, MAX_RESPONSE_BYTES),
        kattri_settings::UpdateChannel::Nightly => (API_RELEASES_URL, MAX_RELEASES_LIST_BYTES),
    };
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| ReleaseCheckError::Network)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(ReleaseCheckError::HttpStatus);
    }
    let body = super::body::read_bounded(response, limit)
        .await
        .map_err(|e| match e {
            super::body::BodyError::Network => ReleaseCheckError::Network,
            super::body::BodyError::TooLarge => ReleaseCheckError::TooLarge,
        })?;
    match channel {
        kattri_settings::UpdateChannel::Stable => parse_latest_release(&body, current_version),
        kattri_settings::UpdateChannel::Nightly => parse_nightly_releases(&body, current_version),
    }
}

const MAX_SHA256_SIDECAR_BYTES: usize = 4 * 1024;
const MAX_INSTALLER_BYTES: usize = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);

fn build_download_client() -> Result<reqwest::Client, ReleaseInstallError> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if is_release_asset_redirect(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("untrusted release asset redirect refused")
        }
    });
    reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .redirect(redirect)
        .user_agent(concat!("Jetfin/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| ReleaseInstallError::Network)
}

fn is_release_asset_redirect(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("release-assets.githubusercontent.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn sanitize_asset_filename(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let segment = parsed.path_segments()?.next_back()?;
    let clean: String = segment
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if clean.is_empty() || clean.starts_with('.') || clean.contains("..") {
        None
    } else {
        Some(clean)
    }
}

fn parse_sha256_digest(text: &str) -> Option<[u8; 32]> {
    let token = text.split_whitespace().next()?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in token.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[idx] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

async fn fetch_expected_sha256(
    client: &reqwest::Client,
    sha256_url: &str,
) -> Result<[u8; 32], ReleaseInstallError> {
    if !sha256_url.starts_with(RELEASE_DOWNLOAD_PREFIX) {
        return Err(ReleaseInstallError::InvalidUrl);
    }
    let response = client
        .get(sha256_url)
        .send()
        .await
        .map_err(|_| ReleaseInstallError::Network)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(ReleaseInstallError::HttpStatus);
    }
    let body = super::body::read_bounded(response, MAX_SHA256_SIDECAR_BYTES)
        .await
        .map_err(|e| match e {
            super::body::BodyError::Network => ReleaseInstallError::Network,
            super::body::BodyError::TooLarge => ReleaseInstallError::TooLarge,
        })?;
    let text = std::str::from_utf8(&body).map_err(|_| ReleaseInstallError::ChecksumMismatch)?;
    parse_sha256_digest(text).ok_or(ReleaseInstallError::ChecksumMismatch)
}

const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(80);

pub(crate) async fn download_and_launch_release(
    version: &str,
    download_url: &str,
    sha256_url: Option<&str>,
    profile_name: Option<&str>,
    mut on_progress: impl FnMut(ReleaseInstallStage),
) -> Result<ReleaseInstallOutcome, ReleaseInstallError> {
    if !download_url.starts_with(RELEASE_DOWNLOAD_PREFIX) {
        return Err(ReleaseInstallError::InvalidUrl);
    }
    let sha256_url = sha256_url.ok_or(ReleaseInstallError::ChecksumMissing)?;
    if sha256_url.strip_suffix(".sha256") != Some(download_url) {
        return Err(ReleaseInstallError::InvalidUrl);
    }
    let filename = sanitize_asset_filename(download_url).ok_or(ReleaseInstallError::InvalidUrl)?;
    let client = build_download_client()?;
    on_progress(ReleaseInstallStage::CheckingChecksum);
    let expected_sha256 = fetch_expected_sha256(&client, sha256_url).await?;
    let mut response = client
        .get(download_url)
        .send()
        .await
        .map_err(|_| ReleaseInstallError::Network)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(ReleaseInstallError::HttpStatus);
    }
    let total_bytes = response.content_length();
    if total_bytes.is_some_and(|length| length > MAX_INSTALLER_BYTES as u64) {
        return Err(ReleaseInstallError::TooLarge);
    }
    let dest_dir = std::env::temp_dir().join(format!("jetfin-update-{}", uuid::Uuid::new_v4()));
    let directory = tokio::fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    directory
        .create(&dest_dir)
        .await
        .map_err(|_| ReleaseInstallError::Io)?;
    let dest_path = dest_dir.join(&filename);
    let result = write_verified_installer(
        &mut response,
        &dest_path,
        expected_sha256,
        total_bytes,
        &mut on_progress,
    )
    .await
    .and_then(|()| {
        on_progress(ReleaseInstallStage::Installing);
        launch_downloaded_installer(&dest_path, profile_name)
    });
    let (should_exit, launched_installer) = match result {
        Ok(disposition) => (disposition.should_exit, disposition.launched_installer),
        Err(error) => {
            let _ = tokio::fs::remove_file(&dest_path).await;
            let _ = tokio::fs::remove_dir(&dest_dir).await;
            return Err(error);
        }
    };
    Ok(ReleaseInstallOutcome {
        version: version.to_owned(),
        should_exit,
        launched_installer,
    })
}

async fn write_verified_installer(
    response: &mut reqwest::Response,
    path: &Path,
    expected_sha256: [u8; 32],
    total_bytes: Option<u64>,
    on_progress: &mut impl FnMut(ReleaseInstallStage),
) -> Result<(), ReleaseInstallError> {
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(|_| ReleaseInstallError::Io)?;
    let mut hasher = Sha256::new();
    let mut total: usize = 0;
    let mut last_emit = Instant::now();
    let mut last_emit_bytes: u64 = 0;
    on_progress(ReleaseInstallStage::Downloading {
        downloaded_bytes: 0,
        total_bytes,
    });
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ReleaseInstallError::Network)?
    {
        total = total
            .checked_add(chunk.len())
            .ok_or(ReleaseInstallError::TooLarge)?;
        if total > MAX_INSTALLER_BYTES {
            return Err(ReleaseInstallError::TooLarge);
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|_| ReleaseInstallError::Io)?;
        let downloaded = total as u64;
        if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
            on_progress(ReleaseInstallStage::Downloading {
                downloaded_bytes: downloaded,
                total_bytes,
            });
            last_emit = Instant::now();
            last_emit_bytes = downloaded;
        }
    }
    let downloaded = total as u64;
    if downloaded != last_emit_bytes || total_bytes.is_none() {
        on_progress(ReleaseInstallStage::Downloading {
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.or(Some(downloaded)),
        });
    }
    on_progress(ReleaseInstallStage::Verifying);
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != expected_sha256 {
        return Err(ReleaseInstallError::ChecksumMismatch);
    }
    file.flush().await.map_err(|_| ReleaseInstallError::Io)
}

struct LaunchDisposition {
    should_exit: bool,
    launched_installer: bool,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl LaunchDisposition {
    fn installer(should_exit: bool) -> Self {
        Self {
            should_exit,
            launched_installer: true,
        }
    }

    fn opened_externally() -> Self {
        Self {
            should_exit: false,
            launched_installer: false,
        }
    }
}

fn launch_downloaded_installer(
    path: &Path,
    profile_name: Option<&str>,
) -> Result<LaunchDisposition, ReleaseInstallError> {
    #[cfg(not(target_os = "windows"))]
    let _ = profile_name;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    #[cfg(target_os = "windows")]
    {
        if ext == "msi" {
            launch_windows_update(path, profile_name)?;
            return Ok(LaunchDisposition::installer(true));
        }
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|_| ReleaseInstallError::LaunchFailed)?;
        Ok(LaunchDisposition::opened_externally())
    }
    #[cfg(target_os = "macos")]
    {
        if ext == "dmg"
            && let Ok(exe) = std::env::current_exe()
            && let Some(app_bundle) = exe
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .filter(|p| p.extension().is_some_and(|e| e == "app"))
        {
            let pid = std::process::id().to_string();
            let script = r#"
set -eu
pid="$1"
dmg="$2"
dest_app="$3"
launch_app="$dest_app"
case "$dest_app" in
  */Jellyfin\ Kattri.app) launch_app="$(dirname "$dest_app")/Jetfin.app" ;;
esac
log_dir="${HOME:-/tmp}/Library/Logs/Jetfin"
if ! mkdir -p "$log_dir" 2>/dev/null; then log_dir="${TMPDIR:-/tmp}"; fi
log="$log_dir/update.log"
exec >>"$log" 2>&1
echo "--- jetfin update $(date -u +%Y-%m-%dT%H:%M:%SZ)"
notify_failure() {
  if [ -n "${HOME:-}" ] && [ -x /usr/bin/osascript ]; then
    /usr/bin/osascript -e 'display alert "Jetfin update failed" message "See ~/Library/Logs/Jetfin/update.log for details. You can also download the latest release manually." as warning' >/dev/null 2>&1 || true
  fi
}
mnt=""
stage=""
swapped=0
cleanup() {
  status=$?
  if [ "$status" -ne 0 ]; then
    echo "update failed (exit $status)"
    notify_failure
    if [ -n "$stage" ] && [ -d "$stage/Previous.app" ]; then
      if [ "$swapped" -eq 1 ] && [ -e "$launch_app" ]; then mv "$launch_app" "$stage/Failed.app" 2>/dev/null || true; fi
      if [ ! -e "$dest_app" ] && [ ! -L "$dest_app" ]; then
        mv "$stage/Previous.app" "$dest_app" || true
      fi
    fi
    if [ -d "$dest_app" ]; then open -a "$dest_app" >/dev/null 2>&1 || true; fi
  fi
  if [ -n "$mnt" ]; then hdiutil detach "$mnt" >/dev/null 2>&1 || true; rmdir "$mnt" 2>/dev/null || true; fi
  if [ -n "$stage" ]; then
    if [ "$status" -ne 0 ] && [ -d "$stage/Previous.app" ]; then
      echo "restore failed, previous app retained at $stage/Previous.app"
    else
      rm -rf "$stage" 2>/dev/null || true
    fi
  fi
}
trap cleanup EXIT
for tick in $(seq 1 150); do
  kill -0 "$pid" 2>/dev/null || break
  sleep 0.2
done
if kill -0 "$pid" 2>/dev/null; then echo "old app did not exit"; exit 1; fi
mnt=$(mktemp -d /tmp/jetfin-dmg.XXXXXX)
hdiutil attach -nobrowse -readonly -mountpoint "$mnt" "$dmg" >/dev/null
src_app="$mnt/Jetfin.app"
[ -d "$src_app" ]
bundle_id() {
  /usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$1/Contents/Info.plist"
}
source_id=$(bundle_id "$src_app")
installed_id=$(bundle_id "$dest_app")
if [ -z "$source_id" ] || [ "$source_id" != "$installed_id" ]; then echo "bundle identifier mismatch"; exit 1; fi
if [ "$launch_app" != "$dest_app" ] && [ -e "$launch_app" ]; then echo "launch target already exists"; exit 1; fi
stage_parent="$(dirname "$dest_app")"
if [ -w "$stage_parent" ]; then
  stage=$(mktemp -d "$stage_parent/.jetfin-update.XXXXXX")
else
  stage=$(mktemp -d "${TMPDIR:-/tmp}/jetfin-update.XXXXXX")
fi
ditto "$src_app" "$stage/Candidate.app"
codesign --verify --deep --strict "$stage/Candidate.app"
if [ -w "$stage_parent" ]; then
  mv "$dest_app" "$stage/Previous.app"
  mv "$stage/Candidate.app" "$launch_app"
  swapped=1
else
  cat > "$stage/install-root.sh" <<'HELPER'
#!/bin/sh
set -eu
candidate="$1"
dest_app="$2"
launch_app="$3"
parent="$(dirname "$launch_app")"
stage="$(mktemp -d "$parent/.jetfin-update-root.XXXXXX")"
cleanup() {
  status=$?
  if [ "$status" -ne 0 ]; then
    if [ -d "$stage/Previous.app" ]; then
      # The final move failed. A conflicting app may belong to someone else.
      if [ ! -e "$dest_app" ] && [ ! -L "$dest_app" ]; then
        mv "$stage/Previous.app" "$dest_app" || true
      fi
      if [ -d "$stage/Previous.app" ]; then
        echo "restore failed, previous app retained at $stage/Previous.app" >&2
        return "$status"
      fi
    fi
  fi
  rm -rf "$stage" 2>/dev/null || true
}
trap cleanup EXIT
ditto "$candidate" "$stage/Candidate.app"
/usr/bin/codesign --verify --deep --strict "$stage/Candidate.app"
if [ -e "$dest_app" ]; then mv "$dest_app" "$stage/Previous.app"; fi
if [ "$launch_app" != "$dest_app" ] && [ -e "$launch_app" ]; then echo "launch target exists"; exit 1; fi
mv "$stage/Candidate.app" "$launch_app"
HELPER
  chmod 755 "$stage/install-root.sh"
  /usr/bin/osascript \
    -e 'on run argv' \
    -e 'do shell script "/bin/sh " & quoted form of (item 1 of argv) & " " & quoted form of (item 2 of argv) & " " & quoted form of (item 3 of argv) & " " & quoted form of (item 4 of argv) with administrator privileges' \
    -e 'end run' \
    "$stage/install-root.sh" "$stage/Candidate.app" "$dest_app" "$launch_app"
  swapped=1
fi
open -a "$launch_app"
rm -f "$dmg" || true
rmdir "$(dirname "$dmg")" 2>/dev/null || true
"#;
            std::process::Command::new("sh")
                .args(["-c", script, "jetfin-update"])
                .arg(pid)
                .arg(path)
                .arg(app_bundle)
                .spawn()
                .map_err(|_| ReleaseInstallError::LaunchFailed)?;
            return Ok(LaunchDisposition::installer(true));
        }
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|_| ReleaseInstallError::LaunchFailed)?;
        Ok(LaunchDisposition::opened_externally())
    }
    #[cfg(target_os = "linux")]
    {
        if ext == "appimage"
            && let Some(appimage_target) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty())
        {
            replace_appimage(path, Path::new(&appimage_target))?;
            return Ok(LaunchDisposition::installer(true));
        }
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|_| ReleaseInstallError::LaunchFailed)?;
        Ok(LaunchDisposition::opened_externally())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (path, ext);
        Err(ReleaseInstallError::LaunchFailed)
    }
}

#[cfg(target_os = "windows")]
fn windows_update_script() -> &'static str {
    include_str!("windows_update.ps1")
}

#[cfg(target_os = "windows")]
fn launch_windows_update(
    installer: &Path,
    profile_name: Option<&str>,
) -> Result<(), ReleaseInstallError> {
    use std::os::windows::process::CommandExt;

    let executable = std::env::current_exe().map_err(|_| ReleaseInstallError::LaunchFailed)?;
    let parent = installer
        .parent()
        .ok_or(ReleaseInstallError::LaunchFailed)?;
    let script_path = parent.join("update.ps1");
    let script = windows_update_script();
    let cleanup = || {
        let _ = std::fs::remove_file(&script_path);
        let _ = std::fs::remove_file(installer);
        let _ = std::fs::remove_dir(parent);
    };
    if std::fs::write(&script_path, script).is_err() {
        cleanup();
        return Err(ReleaseInstallError::Io);
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(root) = std::env::var_os("SystemRoot") else {
        cleanup();
        return Err(ReleaseInstallError::LaunchFailed);
    };
    let powershell =
        std::path::PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut command = std::process::Command::new(powershell);
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .env("JETFIN_UPDATE_PID", std::process::id().to_string())
        .env("JETFIN_UPDATE_MSI", installer)
        .env("JETFIN_UPDATE_EXE", executable)
        .env("JETFIN_UPDATE_SCRIPT", &script_path)
        .creation_flags(CREATE_NO_WINDOW);
    command.env_remove("JETFIN_UPDATE_PROFILE");
    if let Some(profile) = profile_name.filter(|name| !name.trim().is_empty()) {
        command.env("JETFIN_UPDATE_PROFILE", profile);
    }
    let spawned = command.spawn().is_ok();
    if !spawned {
        cleanup();
        return Err(ReleaseInstallError::LaunchFailed);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn replace_appimage(source: &Path, target: &Path) -> Result<(), ReleaseInstallError> {
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let target = target.canonicalize().map_err(|_| ReleaseInstallError::Io)?;
    let parent = target.parent().ok_or(ReleaseInstallError::Io)?;
    let stage = parent.join(format!(".jetfin-update-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(|_| ReleaseInstallError::Io)?;
    let candidate = stage.join("Candidate.AppImage");
    let previous = stage.join("Previous.AppImage");
    let result = (|| {
        let mut input = fs::File::open(source).map_err(|_| ReleaseInstallError::Io)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&candidate)
            .map_err(|_| ReleaseInstallError::Io)?;
        std::io::copy(&mut input, &mut output).map_err(|_| ReleaseInstallError::Io)?;
        output.sync_all().map_err(|_| ReleaseInstallError::Io)?;
        drop(output);
        fs::hard_link(&target, &previous).map_err(|_| ReleaseInstallError::Io)?;
        fs::rename(&candidate, &target).map_err(|_| ReleaseInstallError::Io)?;
        if std::process::Command::new(&target).spawn().is_err() {
            fs::rename(&previous, &target).map_err(|_| ReleaseInstallError::Io)?;
            return Err(ReleaseInstallError::LaunchFailed);
        }
        Ok(())
    })();
    let _ = fs::remove_file(&candidate);
    if result.is_ok() {
        let _ = fs::remove_file(&previous);
        let _ = fs::remove_file(source);
        if let Some(parent) = source.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
    // Keep the backup if replacement or rollback failed after it was created.
    let _ = fs::remove_dir(&stage);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(tag: &str, draft: bool, prerelease: bool, url: &str) -> Vec<u8> {
        serde_json::json!({"tag_name":tag,"draft":draft,"prerelease":prerelease,"html_url":url})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn detects_current_and_newer_release() {
        assert_eq!(
            parse_latest_release(&response("v1.0.1", false, false, RELEASE_PAGE_URL), "1.0.1"),
            Ok(ReleaseCheckResult::Current {
                latest_version: "1.0.1".into()
            })
        );
        assert_eq!(
            parse_latest_release(&response("v1.0.1", false, false, RELEASE_PAGE_URL), "1.0.0"),
            Ok(ReleaseCheckResult::Newer {
                latest_version: "1.0.1".into(),
                download_url: None,
                sha256_url: None,
            })
        );
        assert_eq!(
            parse_latest_release(
                &response("v1.0.16-dev.1", false, true, RELEASE_PAGE_URL),
                "1.0.15"
            ),
            Err(ReleaseCheckError::InvalidResponse)
        );
    }

    #[test]
    fn stable_offer_property_never_rolls_back_a_stable_build() {
        for target in 0..8 {
            let tag = format!("v1.0.{target}");
            let data = response(&tag, false, false, RELEASE_PAGE_URL);
            for running in 0..8 {
                for suffix in ["", "-dev.4", "+local"] {
                    let current = format!("1.0.{running}{suffix}");
                    let result = parse_latest_release(&data, &current).unwrap();
                    let switch = suffix == "-dev.4" && target < running;
                    assert_eq!(
                        is_channel_switch(&tag, &current),
                        switch,
                        "{current} -> {tag}"
                    );
                    assert_eq!(
                        matches!(result, ReleaseCheckResult::Newer { .. }),
                        target > running || suffix == "-dev.4",
                        "{current} -> {tag}"
                    );
                }
            }
        }
    }

    #[test]
    fn stable_channel_offers_switching_down_from_a_nightly_build() {
        assert_eq!(
            parse_latest_release(
                &response("v1.0.15", false, false, RELEASE_PAGE_URL),
                "1.0.16-dev.4"
            ),
            Ok(ReleaseCheckResult::Newer {
                latest_version: "1.0.15".into(),
                download_url: None,
                sha256_url: None,
            })
        );
        assert!(is_channel_switch("1.0.15", "1.0.16-dev.4"));
        assert!(!is_channel_switch("1.0.16", "1.0.16-dev.4"));
        assert!(!is_channel_switch("1.0.15", "1.0.14"));
    }

    #[test]
    fn nightly_channel_picks_highest_semver_including_prereleases_and_skips_drafts() {
        let list = serde_json::json!([
            {
                "tag_name": "v1.0.17-dev.1",
                "draft": true,
                "prerelease": true,
                "html_url": format!("{RELEASE_PAGE_URL}/tag/v1.0.17-dev.1")
            },
            {
                "tag_name": "v1.0.15",
                "draft": false,
                "prerelease": false,
                "html_url": format!("{RELEASE_PAGE_URL}/tag/v1.0.15")
            },
            {
                "tag_name": "v1.0.16-dev.1",
                "draft": false,
                "prerelease": true,
                "html_url": format!("{RELEASE_PAGE_URL}/tag/v1.0.16-dev.1")
            }
        ])
        .to_string()
        .into_bytes();

        assert_eq!(
            parse_nightly_releases(&list, "1.0.15"),
            Ok(ReleaseCheckResult::Newer {
                latest_version: "1.0.16-dev.1".into(),
                download_url: None,
                sha256_url: None,
            })
        );
        assert!(is_prerelease_version("1.0.16-dev.1"));
        assert!(!is_prerelease_version("1.0.16"));
        assert_eq!(
            parse_nightly_releases(&list, "1.0.16-dev.1"),
            Ok(ReleaseCheckResult::Current {
                latest_version: "1.0.16-dev.1".into()
            })
        );

        let with_stable = serde_json::json!([
            {
                "tag_name": "v1.0.16-dev.2",
                "draft": false,
                "prerelease": true,
                "html_url": format!("{RELEASE_PAGE_URL}/tag/v1.0.16-dev.2")
            },
            {
                "tag_name": "v1.0.16",
                "draft": false,
                "prerelease": false,
                "html_url": format!("{RELEASE_PAGE_URL}/tag/v1.0.16")
            }
        ])
        .to_string()
        .into_bytes();
        assert_eq!(
            parse_nightly_releases(&with_stable, "1.0.16-dev.2"),
            Ok(ReleaseCheckResult::Newer {
                latest_version: "1.0.16".into(),
                download_url: None,
                sha256_url: None,
            })
        );
    }

    #[test]
    fn selects_matching_platform_asset_and_rejects_foreign_urls() {
        let assets = vec![
            GithubReleaseAsset {
                name: "JellyfinKattri-1.0.7-x64.msi.sha256".into(),
                browser_download_url: format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v1.0.7/JellyfinKattri-1.0.7-x64.msi.sha256"
                ),
            },
            GithubReleaseAsset {
                name: "JellyfinKattri-1.0.7-x64.msi".into(),
                browser_download_url: format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v1.0.7/JellyfinKattri-1.0.7-x64.msi"
                ),
            },
            GithubReleaseAsset {
                name: "kattri-1.0.7-macos-universal.dmg".into(),
                browser_download_url: format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v1.0.7/kattri-1.0.7-macos-universal.dmg"
                ),
            },
            GithubReleaseAsset {
                name: "kattri-1.0.7-linux-x64.AppImage".into(),
                browser_download_url: "https://evil.example/kattri.AppImage".into(),
            },
        ];
        assert_eq!(
            select_platform_asset_url(&assets, "windows", "x86_64"),
            (
                Some(format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v1.0.7/JellyfinKattri-1.0.7-x64.msi"
                )),
                Some(format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v1.0.7/JellyfinKattri-1.0.7-x64.msi.sha256"
                )),
            )
        );
        assert_eq!(
            select_platform_asset_url(&assets, "macos", "aarch64"),
            (None, None)
        );
        assert_eq!(
            select_platform_asset_url(&assets, "linux", "x86_64"),
            (None, None)
        );
    }

    #[tokio::test]
    async fn rejects_missing_or_unrelated_checksum_before_network_access() {
        let installer = format!("{RELEASE_DOWNLOAD_PREFIX}v1.0.11/Jetfin-x64.msi");
        assert_eq!(
            download_and_launch_release("1.0.11", &installer, None, None, |_| {}).await,
            Err(ReleaseInstallError::ChecksumMissing),
        );
        assert_eq!(
            download_and_launch_release(
                "1.0.11",
                &installer,
                Some("https://github.com/another/release.sha256"),
                None,
                |_| {},
            )
            .await,
            Err(ReleaseInstallError::InvalidUrl),
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_update_script_runs_silently_and_relaunches_on_success() {
        let script = windows_update_script();
        assert!(script.contains("'/qn'"), "should use quiet MSI mode");
        assert!(
            !script.contains("'/passive'"),
            "must not show external Windows Installer passive UI"
        );
        assert!(
            script.contains("Start-JetfinRelaunch $relaunchExe $profileArg"),
            "must relaunch Jetfin after upgrade"
        );
        assert!(
            script.contains("if ($success)"),
            "must handle successful upgrade relaunch explicitly"
        );
        assert!(
            script.contains("$options.Verb = 'RunAs'") && script.contains("ALLUSERS=1"),
            "must support elevation for per-machine installs"
        );
        assert!(
            script.contains("msi-update.log"),
            "must capture MSI verbose log"
        );
    }

    #[test]
    fn restricts_update_redirects_to_the_github_release_asset_host() {
        for (url, expected) in [
            ("https://release-assets.githubusercontent.com/asset", true),
            ("http://release-assets.githubusercontent.com/asset", false),
            (
                "https://release-assets.githubusercontent.com:8443/asset",
                false,
            ),
            (
                "https://user@release-assets.githubusercontent.com/asset",
                false,
            ),
            (
                "https://release-assets.githubusercontent.com.example.net/asset",
                false,
            ),
        ] {
            assert_eq!(
                is_release_asset_redirect(&reqwest::Url::parse(url).expect("valid test URL")),
                expected,
            );
        }
    }

    #[test]
    fn parses_sha256_sidecar_and_sanitizes_filename() {
        let digest = parse_sha256_digest(
            "7186d6a674363ce2e90f130d28cba2bc484544fffec1a1e9f408725673e2bdd2  JellyfinKattri-1.0.8-x64.msi\n",
        )
        .expect("valid sha256");
        assert_eq!(digest[0], 0x71);
        assert_eq!(digest[31], 0xd2);
        assert_eq!(parse_sha256_digest("not-hex"), None);
        assert_eq!(
            sanitize_asset_filename(
                "https://github.com/Archerkattri/jetfin/releases/download/v1.0.8/JellyfinKattri-1.0.8-x64.msi"
            ).as_deref(),
            Some("JellyfinKattri-1.0.8-x64.msi")
        );
    }

    #[test]
    fn rejects_oversized_invalid_tag_repository_url_draft_and_prerelease() {
        assert_eq!(
            parse_latest_release(&vec![b' '; MAX_RESPONSE_BYTES + 1], "1.0.0"),
            Err(ReleaseCheckError::TooLarge)
        );
        assert_eq!(
            parse_latest_release(b"not json", "1.0.0"),
            Err(ReleaseCheckError::InvalidResponse)
        );
        for bytes in [
            response("1.0.1", false, false, RELEASE_PAGE_URL),
            response("v1.0.1-rc.1", false, false, RELEASE_PAGE_URL),
            response("v1.0.1", true, false, RELEASE_PAGE_URL),
            response("v1.0.1", false, true, RELEASE_PAGE_URL),
            response(
                "v1.0.1",
                false,
                false,
                "https://github.com/other/repo/releases",
            ),
        ] {
            assert_eq!(
                parse_latest_release(&bytes, "1.0.0"),
                Err(ReleaseCheckError::InvalidResponse)
            );
        }
    }

    #[test]
    fn selects_published_linux_deb_and_rpm_filenames() {
        let deb_url = "https://github.com/Archerkattri/jetfin/releases/download/v1.0.13/kattri_1.0.13-1_amd64.deb";
        let deb_sha_url = "https://github.com/Archerkattri/jetfin/releases/download/v1.0.13/kattri_1.0.13-1_amd64.deb.sha256";
        let deb_assets = [
            GithubReleaseAsset {
                name: "kattri_1.0.13-1_amd64.deb".to_owned(),
                browser_download_url: deb_url.to_owned(),
            },
            GithubReleaseAsset {
                name: "kattri_1.0.13-1_amd64.deb.sha256".to_owned(),
                browser_download_url: deb_sha_url.to_owned(),
            },
        ];
        let (url, sha) = select_platform_asset_url(&deb_assets, "linux", "x86_64");
        assert_eq!(url.as_deref(), Some(deb_url));
        assert_eq!(sha.as_deref(), Some(deb_sha_url));

        let rpm_url = "https://github.com/Archerkattri/jetfin/releases/download/v1.0.13/kattri-1.0.13-1.x86_64.rpm";
        let rpm_sha_url = "https://github.com/Archerkattri/jetfin/releases/download/v1.0.13/kattri-1.0.13-1.x86_64.rpm.sha256";
        let rpm_assets = [
            GithubReleaseAsset {
                name: "kattri-1.0.13-1.x86_64.rpm".to_owned(),
                browser_download_url: rpm_url.to_owned(),
            },
            GithubReleaseAsset {
                name: "kattri-1.0.13-1.x86_64.rpm.sha256".to_owned(),
                browser_download_url: rpm_sha_url.to_owned(),
            },
        ];
        let (url, sha) = select_platform_asset_url(&rpm_assets, "linux", "x86_64");
        assert_eq!(url.as_deref(), Some(rpm_url));
        assert_eq!(sha.as_deref(), Some(rpm_sha_url));
    }
}
