//! Per-download manifest on disk.
//!
//! The manifest holds only identifiers, offsets, names and status. It has no URL, header,
//! token, `api_key`, or server origin. The struct has no such fields, and the sanitizer
//! and the test in `tests/manifest_no_secrets.rs` back that up.
//!
//! The denylist is shared with the settings crate (`kattri_settings::guard`), so the
//! two places that keep secrets out of disk files use the same markers.
//!
//! Atomic write: write a sibling temp file, fsync it, then rename over the
//! target. A crash leaves either the old manifest or the new one.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path};

use kattri_client_core::downloads::{DownloadSnapshot, DownloadState};
use kattri_settings::guard::is_secret_like_value;
use serde::{Deserialize, Serialize};

use crate::verify::{ContentDigest, Verification};

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Manifests are a few hundred bytes; a larger file is refused rather than allocated.
const MAX_MANIFEST_READ_BYTES: u64 = 1024 * 1024;
/// Longest title kept for display (characters, not bytes).
pub const MAX_TITLE_CHARS: usize = 200;
pub(crate) const MAX_SUBTITLE_FORMAT_CHARS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManifestVerification {
    Verified,
    Unverified,
    Failed,
}

impl From<Verification> for ManifestVerification {
    fn from(value: Verification) -> Self {
        match value {
            Verification::Verified => Self::Verified,
            Verification::Unverified => Self::Unverified,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    pub schema_version: u32,
    /// Server association by ID, never by URL.
    pub server_id: String,
    pub item_id: String,
    /// Display only. Sanitized; omitted when the raw title looks like a URL or credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub state: String,
    pub durable_offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_name: Option<String>,
    /// `None` until the file is committed or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<ManifestVerification>,
    /// Optional local SHA-256 of the complete file. Absent in older manifests and when no
    /// digest was recorded. This is not a server checksum and never an `ETag`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<ContentDigest>,
    /// Unix seconds when the download was added.
    pub added_at: u64,
    /// External text subtitle files. Names and languages only, no URLs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitles: Vec<SubtitleEntry>,
}

impl Manifest {
    fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err("unsupported manifest version");
        }
        if !is_safe_identifier(&self.server_id) || !is_safe_identifier(&self.item_id) {
            return Err("invalid manifest identifier");
        }
        if !matches!(
            self.state.as_str(),
            "queued"
                | "negotiating"
                | "downloading"
                | "verifying"
                | "committed"
                | "paused"
                | "cancelled"
                | "failed"
                | "needsAuth"
        ) {
            return Err("invalid manifest state");
        }
        if let Some(digest) = &self.content_digest {
            digest
                .validate()
                .map_err(|_| "invalid manifest content digest")?;
            // The digest covers the complete file, so it must agree with both the recorded
            // offset and the total. A partial-file digest is refused.
            if Some(digest.size()) != self.total_length || digest.size() != self.durable_offset {
                return Err("content digest does not cover the recorded file");
            }
        }
        if self
            .title
            .as_deref()
            .is_some_and(|title| title.chars().count() > MAX_TITLE_CHARS || !is_safe_text(title))
        {
            return Err("invalid manifest title");
        }
        if self
            .temp_name
            .as_deref()
            .is_some_and(|name| !is_safe_temp_name(name))
        {
            return Err("invalid manifest temporary name");
        }
        if self
            .final_name
            .as_deref()
            .is_some_and(|name| !is_safe_leaf_name(name))
        {
            return Err("invalid manifest final name");
        }
        for subtitle in &self.subtitles {
            if subtitle.index < 0
                || subtitle.format.is_empty()
                || subtitle.format.len() > MAX_SUBTITLE_FORMAT_CHARS
                || !subtitle
                    .format
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
                || subtitle.language.as_deref().is_some_and(|language| {
                    language.chars().count() > 64 || !is_safe_text(language)
                })
                || subtitle.file_name.as_deref().is_some_and(|name| {
                    !is_safe_leaf_name(name)
                        || name != format!("{}.{}", subtitle.index, subtitle.format)
                })
            {
                return Err("invalid subtitle manifest entry");
            }
        }
        Ok(())
    }
}

fn is_safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && is_safe_text(value)
}

fn is_safe_text(value: &str) -> bool {
    !value.chars().any(char::is_control) && !is_secret_like_value(value)
}

fn is_safe_temp_name(value: &str) -> bool {
    value.len() == 21
        && value.ends_with(".part")
        && value.as_bytes()[..16].iter().all(u8::is_ascii_hexdigit)
}

fn is_safe_leaf_name(value: &str) -> bool {
    if value.is_empty() || value.contains(['/', '\\', ':']) || !is_safe_text(value) {
        return false;
    }
    let mut components = Path::new(value).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubtitleStatus {
    Committed,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SubtitleEntry {
    pub index: i32,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// `<index>.<format>` under the item's `subtitles` folder, when committed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    pub status: SubtitleStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<ManifestVerification>,
}

/// Inputs for a manifest, taken from a job snapshot and the caller's metadata.
pub struct ManifestInput<'a> {
    pub server_id: &'a str,
    pub item_id: &'a str,
    pub raw_title: Option<&'a str>,
    pub snapshot: &'a DownloadSnapshot,
    pub temp_name: Option<&'a str>,
    pub final_name: Option<&'a str>,
    pub verification: Option<Verification>,
    pub content_digest: Option<&'a ContentDigest>,
    pub failed: bool,
    pub added_at: u64,
}

impl Manifest {
    pub fn build(input: &ManifestInput<'_>) -> Self {
        let verification = if input.failed {
            Some(ManifestVerification::Failed)
        } else {
            input.verification.map(ManifestVerification::from)
        };
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION,
            server_id: input.server_id.to_owned(),
            item_id: input.item_id.to_owned(),
            title: input.raw_title.and_then(sanitize_title),
            state: state_name(input.snapshot.state).to_owned(),
            durable_offset: input.snapshot.durable_offset,
            total_length: input.snapshot.expected_total_length,
            temp_name: input.temp_name.map(str::to_owned),
            final_name: input.final_name.map(str::to_owned),
            verification,
            content_digest: input.content_digest.cloned(),
            added_at: input.added_at,
            subtitles: Vec::new(),
        }
    }
}

fn state_name(state: DownloadState) -> &'static str {
    match state {
        DownloadState::Queued => "queued",
        DownloadState::Negotiating => "negotiating",
        DownloadState::Downloading => "downloading",
        DownloadState::Verifying => "verifying",
        DownloadState::Committed => "committed",
        DownloadState::Paused => "paused",
        DownloadState::Cancelled => "cancelled",
        DownloadState::Failed => "failed",
        DownloadState::NeedsAuth => "needsAuth",
    }
}

/// Title for display, or `None`.
///
/// Control characters are removed, whitespace is trimmed, and the result is cut to
/// [`MAX_TITLE_CHARS`]. A title that matches the settings denylist (a URL, a credential-key
/// assignment, or a token assignment) is refused entirely (`None`), not partly kept.
pub fn sanitize_title(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || is_secret_like_value(trimmed) {
        return None;
    }
    Some(trimmed.chars().take(MAX_TITLE_CHARS).collect())
}

/// Validates and writes the manifest atomically through an exclusive sibling temp file.
pub fn write_atomic(path: &Path, manifest: &Manifest) -> io::Result<()> {
    manifest
        .validate()
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let bytes = serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_MANIFEST_READ_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "download manifest is larger than the limit",
        ));
    }
    crate::fs::write_atomic(path, &bytes)
}

/// Reads a manifest back. The read is bounded so a damaged or replaced file cannot be fully
/// allocated.
pub fn read(path: &Path) -> io::Result<Manifest> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MANIFEST_READ_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST_READ_BYTES {
        return Err(io::Error::other(
            "download manifest is larger than the limit",
        ));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    manifest
        .validate()
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_cleaned_and_bounded() {
        assert_eq!(
            sanitize_title("  Episode\u{0007} 1\n"),
            Some("Episode 1".to_owned())
        );
        let long: String = "a".repeat(MAX_TITLE_CHARS + 50);
        assert_eq!(
            sanitize_title(&long).map(|t| t.chars().count()),
            Some(MAX_TITLE_CHARS)
        );
        assert_eq!(sanitize_title("   \t"), None);
    }

    #[test]
    fn titles_that_look_like_urls_or_credentials_are_refused() {
        let url = format!("{}?{}{}abc", "https://host/Videos/1", "api_key", "=");
        let token = format!("Movie {}{}abc", "token", "=");
        assert_eq!(sanitize_title(&url), None);
        assert_eq!(sanitize_title(&token), None);
        assert_eq!(sanitize_title("see http://x"), None);
    }

    #[test]
    fn manifest_build_takes_no_url_and_maps_status() {
        let snapshot = DownloadSnapshot {
            state: DownloadState::Failed,
            validators: Default::default(),
            expected_total_length: Some(10),
            durable_offset: 4,
        };
        let manifest = Manifest::build(&ManifestInput {
            server_id: "srv-1",
            item_id: "item-9",
            raw_title: Some("A Film"),
            snapshot: &snapshot,
            temp_name: Some("0123456789abcdef.part"),
            final_name: None,
            verification: None,
            content_digest: None,
            failed: true,
            added_at: 1_700_000_000,
        });
        assert_eq!(manifest.state, "failed");
        assert_eq!(manifest.verification, Some(ManifestVerification::Failed));
        assert_eq!(manifest.title.as_deref(), Some("A Film"));
        assert_eq!(manifest.durable_offset, 4);
    }

    const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn digest(size: u64) -> ContentDigest {
        ContentDigest::parse("sha256", SHA256_ABC, size).expect("digest")
    }

    /// A committed manifest whose recorded file is three bytes.
    fn complete_manifest(content_digest: Option<&ContentDigest>) -> Manifest {
        let snapshot = DownloadSnapshot {
            state: DownloadState::Committed,
            validators: Default::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        Manifest::build(&ManifestInput {
            server_id: "srv-1",
            item_id: "item-9",
            raw_title: Some("A Film"),
            snapshot: &snapshot,
            temp_name: Some("0123456789abcdef.part"),
            final_name: Some("item-9.mkv"),
            verification: Some(Verification::Unverified),
            content_digest,
            failed: false,
            added_at: 1_700_000_000,
        })
    }

    #[test]
    fn manifest_digest_is_optional_and_does_not_change_verification() {
        let manifest = complete_manifest(Some(&digest(3)));
        assert_eq!(manifest.validate(), Ok(()));
        assert_eq!(
            manifest.verification,
            Some(ManifestVerification::Unverified),
            "a local digest never upgrades the server status"
        );
        assert_eq!(manifest.content_digest.as_ref(), Some(&digest(3)));
        let text = serde_json::to_string(&manifest).expect("json");
        assert!(text.contains("\"contentDigest\""));
        let round_trip: Manifest = serde_json::from_str(&text).expect("read");
        assert_eq!(round_trip, manifest);
    }

    #[test]
    fn older_manifest_without_a_digest_still_parses() {
        let mut value = serde_json::to_value(complete_manifest(Some(&digest(3)))).expect("json");
        value
            .as_object_mut()
            .expect("object")
            .remove("contentDigest");
        let text = serde_json::to_vec(&value).expect("bytes");
        let read_back: Manifest = serde_json::from_slice(&text).expect("old manifest");
        assert_eq!(read_back.content_digest, None);
        assert_eq!(read_back.validate(), Ok(()));
    }

    #[test]
    fn digest_that_does_not_cover_the_recorded_file_is_refused() {
        assert!(complete_manifest(Some(&digest(4))).validate().is_err());
    }

    #[test]
    fn digest_is_never_read_as_an_etag() {
        assert!(ContentDigest::parse("etag", "\"v1\"", 3).is_none());
        let text = serde_json::to_string(&complete_manifest(None)).expect("json");
        assert!(!text.contains("\"etag\""));
        assert!(!text.contains("\"contentDigest\""));
    }
}
