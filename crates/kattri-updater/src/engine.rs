//! Managed media engine (libmpv) staging, activation and rollback with provenance.
//!
//! Engine updates are separate from app updates: the app artifact keeps its GitHub
//! release and SHA-256 sidecar flow. This module handles only the media runtime the
//! player loads.
//!
//! Trust:
//! - A manifest is trusted only after [`open_engine_envelope`] checks the Ed25519
//!   envelope with the compiled-in [`Keyring`], the same policy as app updates.
//!   An empty keyring refuses every manifest with [`UpdateError::NoTrustedKeys`].
//! - Bytes are staged only after their size and SHA-256 match that manifest.
//! - Activation re-verifies the staged envelope and the staged bytes before it
//!   replaces anything, and keeps the old engine for rollback.
//! - Rollback re-verifies the kept previous engine's envelope before it restores it.
//!
//! Nothing here downloads or installs anything on its own: the caller supplies the
//! envelope text and a reader for bytes it already obtained.
//!
//! Layout under the engine directory:
//! - `active/<library file>` and `engine-manifest.json`: the engine to prefer.
//! - `previous/<library file>` and `previous/engine-manifest.json`: the rollback copy.
//! - `staging/<library file>`, `staged-engine.json`, `staged-envelope.json`: verified
//!   bytes waiting for activation.
//! - `engine-state.json`: committed active/previous records and failed targets.
//! - `engine-journal.json`: an activation or rollback that may not have finished.
//!
//! Every metadata write goes to a synced sibling temp file and is atomically
//! replaced. A crash leaves either the old file or the new one, and a pending
//! journal is reconciled by [`FsEngineStore::recover`] before another operation.
//!
//! A local writer who can rewrite the engine folder can also rewrite its state and
//! files. The digest checks here detect corruption and partial writes; they do not
//! defend against a malicious local administrator. The signed manifest re-check is
//! still the best available authentication of a kept engine.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::UpdateError;
use crate::keyring::Keyring;
use crate::verify::{MAX_ENVELOPE_BYTES, open_signed_payload, to_hex};
use crate::version::parse_version;

/// The only engine manifest schema this client understands.
pub const ENGINE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Largest engine library file accepted. The player maps it into memory, so this is
/// well below the 2 GiB app artifact cap.
pub const MAX_ENGINE_BYTES: u64 = 512 * 1024 * 1024;

/// Largest engine state file accepted.
pub const MAX_ENGINE_STATE_BYTES: u64 = 16 * 1024;

/// Largest engine journal accepted.
pub const MAX_ENGINE_JOURNAL_BYTES: u64 = 16 * 1024;

/// Largest signed engine manifest envelope accepted.
pub const MAX_ENGINE_MANIFEST_BYTES: u64 = MAX_ENVELOPE_BYTES as u64;

/// The engine name the manifest must carry.
pub const ENGINE_NAME: &str = "libmpv";

const STATE_VERSION: u32 = 1;
const JOURNAL_VERSION: u32 = 1;
const MAX_FAILED_TARGETS: usize = 16;

const STATE_FILE: &str = "engine-state.json";
const MANIFEST_FILE: &str = "engine-manifest.json";
const JOURNAL_FILE: &str = "engine-journal.json";
const STAGED_RECORD_FILE: &str = "staged-engine.json";
const STAGED_ENVELOPE_FILE: &str = "staged-envelope.json";
const PENDING_PREFIX: &str = "pending-";
const PENDING_ENVELOPE_FILE: &str = "pending-engine-manifest.json";

const ACTIVE_DIR: &str = "active";
const PREVIOUS_DIR: &str = "previous";
const STAGING_DIR: &str = "staging";

/// Library file names the player may load on each platform.
///
/// The dynamic loader in `proofs/mpv-render/src/library.rs` tries the same names.
/// Keep the two lists in step: a name accepted here but not there would install an
/// engine the player cannot load.
pub fn engine_library_names(platform: &str) -> &'static [&'static str] {
    match platform {
        "windows" => &["mpv-2.dll", "libmpv-2.dll", "mpv.dll"],
        "macos" => &["libmpv.2.dylib", "libmpv.dylib"],
        "linux" | "android" => &["libmpv.so.2", "libmpv.so"],
        _ => &[],
    }
}

/// Every library name, for cleanup of app-owned folders.
const ALL_LIBRARY_NAMES: [&str; 7] = [
    "mpv-2.dll",
    "libmpv-2.dll",
    "mpv.dll",
    "libmpv.2.dylib",
    "libmpv.dylib",
    "libmpv.so.2",
    "libmpv.so",
];

/// The OS and CPU a manifest must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineHost {
    pub platform: &'static str,
    pub arch: &'static str,
}

impl EngineHost {
    /// The running build's names, or `None` on an unsupported OS or CPU.
    pub fn current() -> Option<Self> {
        let platform = match std::env::consts::OS {
            "windows" => "windows",
            "macos" => "macos",
            "linux" => "linux",
            "android" => "android",
            _ => return None,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        Some(Self { platform, arch })
    }

    fn matches(self, manifest: &EngineManifest) -> bool {
        self.platform == manifest.platform
            && (self.arch == manifest.arch
                || (self.platform == "macos" && manifest.arch == "universal"))
    }
}

/// The payload the engine update server signs. It is only trusted after
/// [`open_engine_envelope`] has checked its envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineManifest {
    pub schema_version: u32,
    /// Always [`ENGINE_NAME`].
    pub engine: String,
    /// Semver of the media engine build.
    pub version: String,
    /// `windows`, `macos`, `linux` or `android`.
    pub platform: String,
    /// `x64`, `arm64`, or `universal` (macOS only).
    pub arch: String,
    /// The shared library file name inside the engine folder.
    pub file_name: String,
    /// HTTPS source of the library file, kept for provenance.
    pub url: String,
    /// Lowercase hex SHA-256 of the library file.
    pub sha256: String,
    /// Exact byte count of the library file.
    pub size_bytes: u64,
    /// Release date as `YYYY-MM-DD`. Informational only.
    pub published: String,
    #[serde(default)]
    pub notes_url: Option<String>,
    /// Oldest app version this engine is meant for. Advisory.
    #[serde(default)]
    pub minimum_app_version: Option<String>,
}

impl EngineManifest {
    /// Parse and validate a manifest from JSON.
    ///
    /// This checks no signature. Use [`open_engine_envelope`] for text that came
    /// from anywhere but this process.
    pub fn from_json(text: &str) -> Result<Self, UpdateError> {
        let manifest: Self =
            serde_json::from_str(text).map_err(|error| UpdateError::Json(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Check every field. Returns the first violation.
    pub fn validate(&self) -> Result<(), UpdateError> {
        if self.schema_version != ENGINE_MANIFEST_SCHEMA_VERSION {
            return Err(invalid(
                "schema_version",
                "unsupported engine schema version",
            ));
        }
        if self.engine != ENGINE_NAME {
            return Err(invalid("engine", "must be libmpv"));
        }
        parse_version(&self.version)?;
        let names = engine_library_names(&self.platform);
        if names.is_empty() {
            return Err(invalid(
                "platform",
                "must be windows, macos, linux or android",
            ));
        }
        let arch_ok = match self.arch.as_str() {
            "x64" | "arm64" => true,
            "universal" => self.platform == "macos",
            _ => false,
        };
        if !arch_ok {
            return Err(invalid(
                "arch",
                "must be x64 or arm64 (universal for macos only)",
            ));
        }
        if !names.contains(&self.file_name.as_str()) {
            return Err(invalid(
                "file_name",
                "is not a library name for this platform",
            ));
        }
        if !self.url.starts_with("https://") {
            return Err(invalid("url", "must be an https:// URL"));
        }
        if !is_sha256(&self.sha256) {
            return Err(invalid("sha256", "must be 64 lowercase hex characters"));
        }
        if self.size_bytes == 0 || self.size_bytes > MAX_ENGINE_BYTES {
            return Err(invalid(
                "size_bytes",
                "must be between 1 byte and the engine size limit",
            ));
        }
        if !is_iso_date(&self.published) {
            return Err(invalid("published", "must be YYYY-MM-DD"));
        }
        if let Some(url) = &self.notes_url
            && !url.starts_with("https://")
        {
            return Err(invalid("notes_url", "must be an https:// URL"));
        }
        if let Some(minimum) = &self.minimum_app_version {
            parse_version(minimum)?;
        }
        Ok(())
    }
}

/// A manifest whose envelope and fields have passed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedEngineManifest {
    manifest: EngineManifest,
    kid: String,
    payload_sha256: [u8; 32],
}

impl VerifiedEngineManifest {
    pub fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    /// The key id that signed it.
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// SHA-256 of the signed payload bytes.
    pub fn payload_sha256(&self) -> &[u8; 32] {
        &self.payload_sha256
    }
}

/// Verify a signed engine manifest envelope for `host`.
///
/// An empty keyring fails closed with [`UpdateError::NoTrustedKeys`] before
/// parsing anything. The release keyring stays empty until the owner
/// provisions a release key, so a production build refuses every engine
/// manifest, like it refuses every app update manifest.
pub fn open_engine_envelope(
    keyring: &Keyring,
    envelope_text: &str,
    host: EngineHost,
) -> Result<VerifiedEngineManifest, EngineError> {
    if keyring.is_empty() {
        return Err(UpdateError::NoTrustedKeys.into());
    }
    let signed = open_signed_payload(keyring, envelope_text)?;
    let text = std::str::from_utf8(&signed.payload)
        .map_err(|_| UpdateError::Json("engine manifest is not UTF-8".to_owned()))?;
    let manifest = EngineManifest::from_json(text)?;
    if !host.matches(&manifest) {
        return Err(EngineError::PlatformMismatch {
            expected: format!("{}-{}", host.platform, host.arch),
            found: format!("{}-{}", manifest.platform, manifest.arch),
        });
    }
    Ok(VerifiedEngineManifest {
        manifest,
        kid: signed.kid,
        payload_sha256: signed.payload_sha256,
    })
}

/// Check engine bytes against the verified manifest. Staging and activation must
/// not run unless this is `Ok`.
pub fn verify_engine_bytes(manifest: &EngineManifest, bytes: &[u8]) -> Result<(), EngineError> {
    let actual = u64::try_from(bytes.len()).map_err(|_| EngineError::TooLarge {
        limit: MAX_ENGINE_BYTES,
    })?;
    if actual > MAX_ENGINE_BYTES {
        return Err(EngineError::TooLarge {
            limit: MAX_ENGINE_BYTES,
        });
    }
    if actual != manifest.size_bytes {
        return Err(EngineError::SizeMismatch {
            expected: manifest.size_bytes,
            actual,
        });
    }
    if to_hex(&Sha256::digest(bytes)) != manifest.sha256 {
        return Err(EngineError::DigestMismatch);
    }
    Ok(())
}

/// Check engine bytes from a bounded stream without buffering the whole library.
pub fn verify_engine_reader(
    manifest: &EngineManifest,
    reader: impl Read,
) -> Result<(), EngineError> {
    if manifest.size_bytes > MAX_ENGINE_BYTES {
        return Err(EngineError::TooLarge {
            limit: MAX_ENGINE_BYTES,
        });
    }
    let (size, digest) = hash_reader(reader, manifest.size_bytes)?;
    if size != manifest.size_bytes {
        return Err(EngineError::SizeMismatch {
            expected: manifest.size_bytes,
            actual: size,
        });
    }
    if digest != manifest.sha256 {
        return Err(EngineError::DigestMismatch);
    }
    Ok(())
}

/// One verified engine kept in a slot: where it came from and what it must hash to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineRecord {
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub file_name: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// The signed manifest's source URL, kept for provenance.
    pub source_url: String,
    /// Key id that signed the manifest.
    pub kid: String,
}

impl EngineRecord {
    fn from_verified(verified: &VerifiedEngineManifest) -> Self {
        let manifest = verified.manifest();
        Self {
            version: manifest.version.clone(),
            platform: manifest.platform.clone(),
            arch: manifest.arch.clone(),
            file_name: manifest.file_name.clone(),
            sha256: manifest.sha256.clone(),
            size_bytes: manifest.size_bytes,
            source_url: manifest.url.clone(),
            kid: verified.kid.clone(),
        }
    }

    fn matches_verified(&self, verified: &VerifiedEngineManifest) -> bool {
        let manifest = verified.manifest();
        self.version == manifest.version
            && self.platform == manifest.platform
            && self.arch == manifest.arch
            && self.file_name == manifest.file_name
            && self.sha256 == manifest.sha256
            && self.size_bytes == manifest.size_bytes
            && self.kid == verified.kid
    }

    fn validate(&self) -> Result<(), EngineError> {
        if parse_version(&self.version).is_err() {
            return Err(EngineError::CorruptState);
        }
        let names = engine_library_names(&self.platform);
        if names.is_empty() || !names.contains(&self.file_name.as_str()) {
            return Err(EngineError::CorruptState);
        }
        let arch_ok = match self.arch.as_str() {
            "x64" | "arm64" => true,
            "universal" => self.platform == "macos",
            _ => false,
        };
        if !arch_ok {
            return Err(EngineError::CorruptState);
        }
        if !is_sha256(&self.sha256)
            || self.size_bytes == 0
            || self.size_bytes > MAX_ENGINE_BYTES
            || !self.source_url.starts_with("https://")
            || self.kid.is_empty()
            || self.kid.len() > 64
        {
            return Err(EngineError::CorruptState);
        }
        Ok(())
    }
}

/// The committed engine slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineState {
    pub version: u32,
    #[serde(default)]
    pub active: Option<EngineRecord>,
    #[serde(default)]
    pub previous: Option<EngineRecord>,
    /// Versions rolled back or abandoned. They are not offered again.
    #[serde(default)]
    pub failed_targets: Vec<String>,
    #[serde(default)]
    pub installed_at_unix: Option<u64>,
}

impl Default for EngineState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            active: None,
            previous: None,
            failed_targets: Vec::new(),
            installed_at_unix: None,
        }
    }
}

impl EngineState {
    fn validate(&self) -> Result<(), EngineError> {
        if self.version != STATE_VERSION || self.failed_targets.len() > MAX_FAILED_TARGETS {
            return Err(EngineError::CorruptState);
        }
        for target in &self.failed_targets {
            if parse_version(target).is_err() {
                return Err(EngineError::CorruptState);
            }
        }
        match (&self.active, &self.previous) {
            (None, Some(_)) => Err(EngineError::CorruptState),
            (Some(active), previous) => {
                active.validate()?;
                if let Some(previous) = previous {
                    previous.validate()?;
                    if previous == active {
                        return Err(EngineError::CorruptState);
                    }
                }
                Ok(())
            }
            (None, None) => Ok(()),
        }
    }
}

/// An activation or rollback recorded before the files move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EngineOperation {
    Activate {
        target: EngineRecord,
        previous: Option<EngineRecord>,
    },
    Rollback {
        target: EngineRecord,
        replaced: EngineRecord,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineJournal {
    version: u32,
    operation: EngineOperation,
}

/// A verified engine copied into staging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedEngine {
    pub version: String,
    pub file_name: String,
}

/// Result of activating a staged engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineActivation {
    pub version: String,
    pub previous: Option<String>,
}

/// Result of restoring the kept previous engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRollback {
    pub restored: String,
    pub replaced: String,
}

/// What [`FsEngineStore::recover`] did with a pending journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineRecovery {
    None,
    CompletedActivation { version: String },
    AbandonedActivation { version: String },
    CompletedRollback { restored: String },
    AbandonedRollback { version: String },
}

/// How the active engine's trust was re-established for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineVerification {
    NoEngine,
    NoTrustedKeys,
    Verified { kid: String },
    NotVerified { reason: String },
}

/// Read-only facts for the Settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineProvenance {
    pub active: Option<EngineRecord>,
    pub previous: Option<EngineRecord>,
    pub verification: EngineVerification,
    /// The active library file, only when it matches its record.
    pub library_path: Option<PathBuf>,
}

impl EngineProvenance {
    fn none() -> Self {
        Self {
            active: None,
            previous: None,
            verification: EngineVerification::NoEngine,
            library_path: None,
        }
    }
}

/// The host part of a source URL, for display without credentials or query text.
pub fn source_host(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, after_scheme)| after_scheme);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .trim();
    if host.is_empty() {
        "unknown".to_owned()
    } else {
        host.to_owned()
    }
}

/// Errors from engine verification, staging, activation and rollback.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Trust(#[from] UpdateError),
    #[error("the engine manifest is for {found}, but this build is {expected}")]
    PlatformMismatch { expected: String, found: String },
    #[error("engine {offered} is not newer than the active engine {active}")]
    NotNewer { active: String, offered: String },
    #[error("engine {version} was rolled back earlier; install a newer engine")]
    PreviouslyFailed { version: String },
    #[error("no engine is staged")]
    NothingStaged,
    #[error("the staged engine does not match its verified manifest")]
    StagedMismatch,
    #[error("the active engine file does not match its record")]
    ActiveMismatch,
    #[error("no previous engine is kept")]
    NoPrevious,
    #[error("the kept previous engine does not match its verified manifest")]
    PreviousMismatch,
    #[error("an engine operation is pending; restart or run recovery first")]
    PendingOperation,
    #[error("the engine state file is corrupt or has an unsupported version")]
    CorruptState,
    #[error("the engine journal is corrupt or has an unsupported version")]
    CorruptJournal,
    #[error("the engine file digest does not match the verified manifest")]
    DigestMismatch,
    #[error("the engine file is {actual} bytes, the manifest says {expected}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("the engine file is larger than the {limit}-byte limit")]
    TooLarge { limit: u64 },
    #[error("{what} is not a regular file")]
    NotAFile { what: &'static str },
    #[error("{what} is not a plain directory")]
    UnsafeDirectory { what: &'static str },
    #[error("engine file I/O failed while trying to {operation}: {source}")]
    Io {
        operation: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("could not reserve a temporary engine file after repeated name collisions")]
    TemporaryCollision,
    #[error("an engine path has no parent folder")]
    MissingFolder,
}

/// On-disk engine store for one application data folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEngineStore {
    dir: PathBuf,
}

impl FsEngineStore {
    /// Open the store, creating the engine folders if needed.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, EngineError> {
        let dir = dir.into();
        for name in [ACTIVE_DIR, PREVIOUS_DIR, STAGING_DIR] {
            fs::create_dir_all(dir.join(name))
                .map_err(|error| io_error("create the engine folders", error))?;
        }
        let store = Self { dir };
        store.check_layout()?;
        Ok(store)
    }

    /// Inspect an existing folder without creating anything. Reads fail closed
    /// when the folder or state is missing or damaged.
    pub fn inspect(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The engine folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn active_dir(&self) -> PathBuf {
        self.dir.join(ACTIVE_DIR)
    }

    fn previous_dir(&self) -> PathBuf {
        self.dir.join(PREVIOUS_DIR)
    }

    fn staging_dir(&self) -> PathBuf {
        self.dir.join(STAGING_DIR)
    }

    fn manifest_path(&self) -> PathBuf {
        self.dir.join(MANIFEST_FILE)
    }

    fn check_layout(&self) -> Result<(), EngineError> {
        for (name, what) in [
            (ACTIVE_DIR, "the active engine folder"),
            (PREVIOUS_DIR, "the previous engine folder"),
            (STAGING_DIR, "the engine staging folder"),
        ] {
            let path = self.dir.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if !metadata.is_dir() || is_redirect(&metadata) {
                        return Err(EngineError::UnsafeDirectory { what });
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(io_error("inspect the engine folders", error)),
            }
        }
        Ok(())
    }

    /// The committed engine state, or the empty default when none was written.
    pub fn state(&self) -> Result<EngineState, EngineError> {
        let Some(raw) = read_bounded(&self.dir.join(STATE_FILE), MAX_ENGINE_STATE_BYTES)? else {
            return Ok(EngineState::default());
        };
        let state: EngineState =
            serde_json::from_slice(&raw).map_err(|_| EngineError::CorruptState)?;
        state.validate()?;
        Ok(state)
    }

    fn write_state(&self, state: &EngineState) -> Result<(), EngineError> {
        state.validate()?;
        let raw = serde_json::to_vec_pretty(state).map_err(|_| EngineError::CorruptState)?;
        if raw.len() as u64 > MAX_ENGINE_STATE_BYTES {
            return Err(EngineError::TooLarge {
                limit: MAX_ENGINE_STATE_BYTES,
            });
        }
        write_atomic(&self.dir.join(STATE_FILE), &raw)
    }

    fn journal(&self) -> Result<Option<EngineOperation>, EngineError> {
        let Some(raw) = read_bounded(&self.dir.join(JOURNAL_FILE), MAX_ENGINE_JOURNAL_BYTES)?
        else {
            return Ok(None);
        };
        let journal: EngineJournal =
            serde_json::from_slice(&raw).map_err(|_| EngineError::CorruptJournal)?;
        if journal.version != JOURNAL_VERSION {
            return Err(EngineError::CorruptJournal);
        }
        match &journal.operation {
            EngineOperation::Activate { target, previous } => {
                target.validate().map_err(|_| EngineError::CorruptJournal)?;
                if let Some(previous) = previous {
                    previous
                        .validate()
                        .map_err(|_| EngineError::CorruptJournal)?;
                }
            }
            EngineOperation::Rollback { target, replaced } => {
                target.validate().map_err(|_| EngineError::CorruptJournal)?;
                replaced
                    .validate()
                    .map_err(|_| EngineError::CorruptJournal)?;
            }
        }
        Ok(Some(journal.operation))
    }

    fn write_journal(&self, operation: &EngineOperation) -> Result<(), EngineError> {
        let journal = EngineJournal {
            version: JOURNAL_VERSION,
            operation: operation.clone(),
        };
        let raw = serde_json::to_vec_pretty(&journal).map_err(|_| EngineError::CorruptJournal)?;
        if raw.len() as u64 > MAX_ENGINE_JOURNAL_BYTES {
            return Err(EngineError::TooLarge {
                limit: MAX_ENGINE_JOURNAL_BYTES,
            });
        }
        write_atomic(&self.dir.join(JOURNAL_FILE), &raw)
    }

    fn clear_journal(&self) -> Result<(), EngineError> {
        remove_regular(&self.dir.join(JOURNAL_FILE))
    }

    /// The active library path, without re-hashing it. `None` when no engine is
    /// recorded or the recorded file is missing.
    pub fn active_library_path(&self) -> Option<PathBuf> {
        let state = self.state().ok()?;
        let active = state.active?;
        let path = self.active_dir().join(active.file_name);
        is_regular_file(&path).then_some(path)
    }

    /// Re-establish the active engine's provenance for display. Never writes.
    pub fn provenance(&self, keyring: &Keyring) -> EngineProvenance {
        match self.provenance_inner(keyring) {
            Ok(provenance) => provenance,
            Err(error) => EngineProvenance {
                active: None,
                previous: None,
                verification: EngineVerification::NotVerified {
                    reason: error.to_string(),
                },
                library_path: None,
            },
        }
    }

    fn provenance_inner(&self, keyring: &Keyring) -> Result<EngineProvenance, EngineError> {
        let state = self.state()?;
        let Some(active) = state.active.clone() else {
            return Ok(EngineProvenance::none());
        };
        let library_path = self.active_dir().join(&active.file_name);
        if file_identity(&library_path)? != Some((active.size_bytes, active.sha256.clone())) {
            return Ok(EngineProvenance {
                active: Some(active),
                previous: state.previous,
                verification: EngineVerification::NotVerified {
                    reason: "the active engine file does not match its record".to_owned(),
                },
                library_path: None,
            });
        }
        let verification = if keyring.is_empty() {
            EngineVerification::NoTrustedKeys
        } else {
            match EngineHost::current() {
                None => EngineVerification::NotVerified {
                    reason: "this platform is not supported".to_owned(),
                },
                Some(host) => match read_bounded(&self.manifest_path(), MAX_ENGINE_MANIFEST_BYTES)?
                {
                    None => EngineVerification::NotVerified {
                        reason: "no signed engine manifest is stored".to_owned(),
                    },
                    Some(raw) => match String::from_utf8(raw) {
                        Err(_) => EngineVerification::NotVerified {
                            reason: "the stored engine manifest is not text".to_owned(),
                        },
                        Ok(text) => match open_engine_envelope(keyring, &text, host) {
                            Ok(verified) if active.matches_verified(&verified) => {
                                EngineVerification::Verified { kid: verified.kid }
                            }
                            Ok(_) => EngineVerification::NotVerified {
                                reason: "the stored manifest does not describe the active engine"
                                    .to_owned(),
                            },
                            Err(EngineError::Trust(UpdateError::NoTrustedKeys)) => {
                                EngineVerification::NoTrustedKeys
                            }
                            Err(error) => EngineVerification::NotVerified {
                                reason: error.to_string(),
                            },
                        },
                    },
                },
            }
        };
        Ok(EngineProvenance {
            active: Some(active),
            previous: state.previous,
            verification,
            library_path: Some(library_path),
        })
    }

    /// Verify an engine envelope and stage its library bytes.
    ///
    /// Nothing active is touched. The staged copy is re-read at activation.
    pub fn stage(
        &mut self,
        keyring: &Keyring,
        envelope_text: &str,
        host: EngineHost,
        reader: impl Read,
    ) -> Result<StagedEngine, EngineError> {
        self.check_layout()?;
        let verified = open_engine_envelope(keyring, envelope_text, host)?;
        if self.journal()?.is_some() {
            return Err(EngineError::PendingOperation);
        }
        let state = self.state()?;
        let manifest = verified.manifest();
        check_newer(state.active.as_ref(), &manifest.version)?;
        if state
            .failed_targets
            .iter()
            .any(|version| version == &manifest.version)
        {
            return Err(EngineError::PreviouslyFailed {
                version: manifest.version.clone(),
            });
        }

        self.clear_staging()?;
        write_stream_verified(
            &self.staging_dir().join(&manifest.file_name),
            reader,
            manifest.size_bytes,
            &manifest.sha256,
        )?;
        let record = EngineRecord::from_verified(&verified);
        self.write_staged(&record, envelope_text)?;
        Ok(StagedEngine {
            version: record.version,
            file_name: record.file_name,
        })
    }

    fn write_staged(&self, record: &EngineRecord, envelope_text: &str) -> Result<(), EngineError> {
        let raw = serde_json::to_vec_pretty(record).map_err(|_| EngineError::CorruptState)?;
        write_atomic(&self.staging_dir().join(STAGED_RECORD_FILE), &raw)?;
        write_atomic(
            &self.staging_dir().join(STAGED_ENVELOPE_FILE),
            envelope_text.as_bytes(),
        )
    }

    fn staged_record(&self) -> Result<Option<EngineRecord>, EngineError> {
        let Some(raw) = read_bounded(
            &self.staging_dir().join(STAGED_RECORD_FILE),
            MAX_ENGINE_STATE_BYTES,
        )?
        else {
            return Ok(None);
        };
        let record: EngineRecord =
            serde_json::from_slice(&raw).map_err(|_| EngineError::StagedMismatch)?;
        record.validate().map_err(|_| EngineError::StagedMismatch)?;
        Ok(Some(record))
    }

    fn staged_envelope(&self) -> Result<String, EngineError> {
        let Some(raw) = read_bounded(
            &self.staging_dir().join(STAGED_ENVELOPE_FILE),
            MAX_ENGINE_MANIFEST_BYTES,
        )?
        else {
            return Err(EngineError::StagedMismatch);
        };
        String::from_utf8(raw).map_err(|_| EngineError::StagedMismatch)
    }

    /// Discard staged files. App-owned names only; links and unrelated files stay.
    pub fn discard_staged(&mut self) -> Result<(), EngineError> {
        self.clear_staging()
    }

    fn clear_staging(&self) -> Result<(), EngineError> {
        let dir = self.staging_dir();
        for name in [STAGED_RECORD_FILE, STAGED_ENVELOPE_FILE] {
            remove_regular(&dir.join(name))?;
        }
        for name in ALL_LIBRARY_NAMES {
            remove_regular(&dir.join(name))?;
        }
        Ok(())
    }

    /// Activate the staged engine. The old active engine becomes previous.
    ///
    /// Re-verifies the staged envelope with `keyring` and re-hashes the staged
    /// bytes before the journal is written.
    pub fn activate(
        &mut self,
        keyring: &Keyring,
        host: EngineHost,
    ) -> Result<EngineActivation, EngineError> {
        self.check_layout()?;
        if self.journal()?.is_some() {
            return Err(EngineError::PendingOperation);
        }
        let staged = self.staged_record()?.ok_or(EngineError::NothingStaged)?;
        let envelope = self.staged_envelope()?;
        let verified = open_engine_envelope(keyring, &envelope, host)?;
        if !staged.matches_verified(&verified) {
            return Err(EngineError::StagedMismatch);
        }
        let staged_path = self.staging_dir().join(&staged.file_name);
        if file_identity(&staged_path)? != Some((staged.size_bytes, staged.sha256.clone())) {
            return Err(EngineError::StagedMismatch);
        }

        let state = self.state()?;
        check_newer(state.active.as_ref(), &staged.version)?;
        if state
            .failed_targets
            .iter()
            .any(|version| version == &staged.version)
        {
            return Err(EngineError::PreviouslyFailed {
                version: staged.version,
            });
        }

        let previous = state.active.clone();
        self.write_journal(&EngineOperation::Activate {
            target: staged.clone(),
            previous: previous.clone(),
        })?;
        if let Some(previous) = &previous {
            self.stage_previous_copy(previous)?;
        }
        self.replace_active(&staged_path, &staged)?;
        write_atomic(&self.manifest_path(), envelope.as_bytes())?;
        if let Some(previous) = &previous {
            self.commit_previous_copy(previous)?;
        }

        let mut next = state;
        next.active = Some(staged.clone());
        next.previous = previous.clone();
        next.installed_at_unix = Some(now_unix());
        self.write_state(&next)?;
        self.clear_journal()?;
        self.clear_staging()?;
        Ok(EngineActivation {
            version: staged.version,
            previous: previous.map(|record| record.version),
        })
    }

    /// Copy the active engine into pending previous files, verifying its digest.
    fn stage_previous_copy(&self, previous: &EngineRecord) -> Result<(), EngineError> {
        let source = self.active_dir().join(&previous.file_name);
        if file_identity(&source)? != Some((previous.size_bytes, previous.sha256.clone())) {
            return Err(EngineError::ActiveMismatch);
        }
        copy_verified(
            &source,
            &self
                .previous_dir()
                .join(format!("{PENDING_PREFIX}{}", previous.file_name)),
            previous.size_bytes,
            &previous.sha256,
        )?;
        let pending_envelope = self.previous_dir().join(PENDING_ENVELOPE_FILE);
        remove_regular(&pending_envelope)?;
        if let Some(envelope) = read_bounded(&self.manifest_path(), MAX_ENGINE_MANIFEST_BYTES)? {
            write_atomic(&pending_envelope, &envelope)?;
        }
        Ok(())
    }

    fn commit_previous_copy(&self, previous: &EngineRecord) -> Result<(), EngineError> {
        let pending = self
            .previous_dir()
            .join(format!("{PENDING_PREFIX}{}", previous.file_name));
        let pending_envelope = self.previous_dir().join(PENDING_ENVELOPE_FILE);
        if is_regular_file(&pending) {
            if !is_regular_file(&pending_envelope) {
                // The active manifest was already missing, so nothing described the
                // engine that is becoming previous. Drop any older kept manifest:
                // the previous slot must never pair one engine's bytes with another
                // engine's manifest. Rollback then refuses with `PreviousMismatch`.
                //
                // This runs before the pending library is renamed, so a crash and
                // recovery repeat it instead of deleting a manifest committed earlier.
                remove_regular(&self.previous_dir().join(MANIFEST_FILE))?;
            }
            replace_file(&pending, &self.previous_dir().join(&previous.file_name))
                .map_err(|error| io_error("commit the previous engine", error))?;
        }
        if is_regular_file(&pending_envelope) {
            replace_file(&pending_envelope, &self.previous_dir().join(MANIFEST_FILE))
                .map_err(|error| io_error("commit the previous engine manifest", error))?;
        }
        let keep = [previous.file_name.as_str(), MANIFEST_FILE];
        for name in ALL_LIBRARY_NAMES {
            if !keep.contains(&name) {
                remove_regular(&self.previous_dir().join(name))?;
            }
        }
        for name in ALL_LIBRARY_NAMES {
            remove_regular(&self.previous_dir().join(format!("{PENDING_PREFIX}{name}")))?;
        }
        Ok(())
    }

    /// Copy `source` over the active slot after verifying it, then drop other
    /// active library files so the loader cannot pick a stale one.
    fn replace_active(&self, source: &Path, record: &EngineRecord) -> Result<(), EngineError> {
        copy_verified(
            source,
            &self.active_dir().join(&record.file_name),
            record.size_bytes,
            &record.sha256,
        )?;
        for name in ALL_LIBRARY_NAMES {
            if name != record.file_name {
                remove_regular(&self.active_dir().join(name))?;
            }
        }
        Ok(())
    }

    /// Restore the kept previous engine after re-verifying its signed envelope.
    ///
    /// The rejected version is recorded so it is not offered again.
    pub fn rollback(
        &mut self,
        keyring: &Keyring,
        host: EngineHost,
    ) -> Result<EngineRollback, EngineError> {
        self.check_layout()?;
        if self.journal()?.is_some() {
            return Err(EngineError::PendingOperation);
        }
        let state = self.state()?;
        let previous = state.previous.clone().ok_or(EngineError::NoPrevious)?;
        let active = state.active.clone().ok_or(EngineError::CorruptState)?;

        // Authenticate the kept engine before touching the active one.
        let previous_envelope = read_bounded(
            &self.previous_dir().join(MANIFEST_FILE),
            MAX_ENGINE_MANIFEST_BYTES,
        )?
        .ok_or(EngineError::PreviousMismatch)?;
        let previous_text =
            String::from_utf8(previous_envelope).map_err(|_| EngineError::PreviousMismatch)?;
        let verified = open_engine_envelope(keyring, &previous_text, host)?;
        if !previous.matches_verified(&verified)
            || file_identity(&self.previous_dir().join(&previous.file_name))?
                != Some((previous.size_bytes, previous.sha256.clone()))
        {
            return Err(EngineError::PreviousMismatch);
        }
        if file_identity(&self.active_dir().join(&active.file_name))?
            != Some((active.size_bytes, active.sha256.clone()))
        {
            return Err(EngineError::ActiveMismatch);
        }

        self.write_journal(&EngineOperation::Rollback {
            target: previous.clone(),
            replaced: active.clone(),
        })?;
        self.replace_active(&self.previous_dir().join(&previous.file_name), &previous)?;
        write_atomic(&self.manifest_path(), previous_text.as_bytes())?;

        let mut next = state;
        next.active = Some(previous.clone());
        next.previous = None;
        remember_failure(&mut next, &active.version);
        next.installed_at_unix = Some(now_unix());
        self.write_state(&next)?;
        self.clear_journal()?;
        self.clear_previous()?;
        Ok(EngineRollback {
            restored: previous.version,
            replaced: active.version,
        })
    }

    fn clear_previous(&self) -> Result<(), EngineError> {
        let dir = self.previous_dir();
        for name in ALL_LIBRARY_NAMES {
            remove_regular(&dir.join(name))?;
            remove_regular(&dir.join(format!("{PENDING_PREFIX}{name}")))?;
        }
        remove_regular(&dir.join(MANIFEST_FILE))?;
        remove_regular(&dir.join(PENDING_ENVELOPE_FILE))?;
        Ok(())
    }

    fn remove_pending_previous(&self) -> Result<(), EngineError> {
        let dir = self.previous_dir();
        for name in ALL_LIBRARY_NAMES {
            remove_regular(&dir.join(format!("{PENDING_PREFIX}{name}")))?;
        }
        remove_regular(&dir.join(PENDING_ENVELOPE_FILE))
    }

    /// Reconcile a journal left by an interrupted activation or rollback.
    ///
    /// Completes when the files already match the journal target; abandons when
    /// they still match the old slot; refuses to guess otherwise.
    pub fn recover(&mut self) -> Result<EngineRecovery, EngineError> {
        self.check_layout()?;
        let Some(operation) = self.journal()? else {
            return Ok(EngineRecovery::None);
        };
        match operation {
            EngineOperation::Activate { target, previous } => {
                self.recover_activate(&target, previous.as_ref())
            }
            EngineOperation::Rollback { target, replaced } => {
                self.recover_rollback(&target, &replaced)
            }
        }
    }

    fn recover_activate(
        &mut self,
        target: &EngineRecord,
        previous: Option<&EngineRecord>,
    ) -> Result<EngineRecovery, EngineError> {
        let current = self.active_current()?;
        if matches_record(current.as_ref(), target) {
            let envelope = self.staged_envelope()?;
            write_atomic(&self.manifest_path(), envelope.as_bytes())?;
            if let Some(previous) = previous {
                self.commit_previous_copy(previous)?;
            }
            let mut state = self.state()?;
            state.active = Some(target.clone());
            state.previous = previous.cloned();
            state.installed_at_unix = Some(now_unix());
            self.write_state(&state)?;
            self.clear_journal()?;
            self.clear_staging()?;
            Ok(EngineRecovery::CompletedActivation {
                version: target.version.clone(),
            })
        } else if matches_previous(current.as_ref(), previous) {
            self.remove_pending_previous()?;
            self.clear_journal()?;
            self.clear_staging()?;
            Ok(EngineRecovery::AbandonedActivation {
                version: target.version.clone(),
            })
        } else {
            Err(EngineError::PendingOperation)
        }
    }

    fn recover_rollback(
        &mut self,
        target: &EngineRecord,
        replaced: &EngineRecord,
    ) -> Result<EngineRecovery, EngineError> {
        let current = self.active_current()?;
        if matches_record(current.as_ref(), target) {
            if let Some(envelope) = read_bounded(
                &self.previous_dir().join(MANIFEST_FILE),
                MAX_ENGINE_MANIFEST_BYTES,
            )? {
                write_atomic(&self.manifest_path(), &envelope)?;
            }
            let mut state = self.state()?;
            state.active = Some(target.clone());
            state.previous = None;
            remember_failure(&mut state, &replaced.version);
            state.installed_at_unix = Some(now_unix());
            self.write_state(&state)?;
            self.clear_journal()?;
            self.clear_previous()?;
            Ok(EngineRecovery::CompletedRollback {
                restored: target.version.clone(),
            })
        } else if matches_record(current.as_ref(), replaced) {
            self.clear_journal()?;
            Ok(EngineRecovery::AbandonedRollback {
                version: target.version.clone(),
            })
        } else {
            Err(EngineError::PendingOperation)
        }
    }

    /// The single regular engine file in the active folder, as (name, size, digest).
    fn active_current(&self) -> Result<Option<(String, u64, String)>, EngineError> {
        let files = regular_engine_files(&self.active_dir())?;
        match files.as_slice() {
            [] => Ok(None),
            [(name, path)] => {
                let (size, digest) = file_identity(path)?.ok_or(EngineError::ActiveMismatch)?;
                Ok(Some((name.clone(), size, digest)))
            }
            _ => Err(EngineError::ActiveMismatch),
        }
    }
}

fn matches_record(current: Option<&(String, u64, String)>, record: &EngineRecord) -> bool {
    current.is_some_and(|(name, size, digest)| {
        name == &record.file_name && *size == record.size_bytes && digest == &record.sha256
    })
}

fn matches_previous(
    current: Option<&(String, u64, String)>,
    previous: Option<&EngineRecord>,
) -> bool {
    match previous {
        Some(previous) => matches_record(current, previous),
        None => current.is_none(),
    }
}

fn check_newer(active: Option<&EngineRecord>, offered: &str) -> Result<(), EngineError> {
    let Some(active) = active else {
        return Ok(());
    };
    let offered_version = parse_version(offered)?;
    let active_version = parse_version(&active.version).map_err(|_| EngineError::CorruptState)?;
    if offered_version.cmp_precedence(&active_version).is_le() {
        return Err(EngineError::NotNewer {
            active: active.version.clone(),
            offered: offered.to_owned(),
        });
    }
    Ok(())
}

/// Record a rejected version, keeping the list bounded so a state write cannot fail
/// after a slot swap just because the list grew.
fn remember_failure(state: &mut EngineState, version: &str) {
    if state.failed_targets.iter().any(|target| target == version) {
        return;
    }
    if state.failed_targets.len() >= MAX_FAILED_TARGETS {
        state.failed_targets.remove(0);
    }
    state.failed_targets.push(version.to_owned());
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn invalid(field: &'static str, reason: &str) -> UpdateError {
    UpdateError::Invalid {
        field,
        reason: reason.to_owned(),
    }
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `YYYY-MM-DD` shape check. Does not validate the calendar.
fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

/// Hash at most `expected + 1` bytes so an oversized stream is detected without
/// buffering it.
fn hash_reader(reader: impl Read, expected: u64) -> Result<(u64, String), EngineError> {
    let mut reader = reader.take(expected.saturating_add(1));
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = match reader.read(&mut buffer) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            result => result.map_err(|error| io_error("read an engine file", error))?,
        };
        if count == 0 {
            break;
        }
        total += count as u64;
        hash.update(&buffer[..count]);
    }
    Ok((total, to_hex(&hash.finalize())))
}

fn write_stream_verified(
    target: &Path,
    reader: impl Read,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), EngineError> {
    if expected_size > MAX_ENGINE_BYTES {
        return Err(EngineError::TooLarge {
            limit: MAX_ENGINE_BYTES,
        });
    }
    write_atomic_with(target, |file| {
        let mut hash = Sha256::new();
        let mut total = 0u64;
        let mut reader = reader.take(expected_size.saturating_add(1));
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = match reader.read(&mut buffer) {
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                result => result.map_err(|error| io_error("read an engine file", error))?,
            };
            if count == 0 {
                break;
            }
            total += count as u64;
            hash.update(&buffer[..count]);
            file.write_all(&buffer[..count])
                .map_err(|error| io_error("write an engine file", error))?;
        }
        if total != expected_size {
            return Err(EngineError::SizeMismatch {
                expected: expected_size,
                actual: total,
            });
        }
        if to_hex(&hash.finalize()) != expected_sha256 {
            return Err(EngineError::DigestMismatch);
        }
        Ok(())
    })
}

fn copy_verified(
    source: &Path,
    target: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), EngineError> {
    let file = open_regular(source, "the engine source")?;
    write_stream_verified(target, file, expected_size, expected_sha256)
}

/// Size and SHA-256 of a regular file, or `None` when it does not exist.
fn file_identity(path: &Path) -> Result<Option<(u64, String)>, EngineError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("inspect an engine file", error)),
    };
    if !metadata.file_type().is_file() {
        return Err(EngineError::NotAFile {
            what: "an engine slot",
        });
    }
    let file = File::open(path).map_err(|error| io_error("open an engine file", error))?;
    let (size, digest) = hash_reader(file, MAX_ENGINE_BYTES)?;
    if size > MAX_ENGINE_BYTES {
        return Err(EngineError::TooLarge {
            limit: MAX_ENGINE_BYTES,
        });
    }
    Ok(Some((size, digest)))
}

fn open_regular(path: &Path, what: &'static str) -> Result<File, EngineError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| io_error("inspect an engine file", error))?;
    if !metadata.file_type().is_file() {
        return Err(EngineError::NotAFile { what });
    }
    File::open(path).map_err(|error| io_error("open an engine file", error))
}

/// True for an existing regular file. Links and directories are not engine files.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

/// Known engine library names present as regular files in `dir`.
fn regular_engine_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, EngineError> {
    let mut files = Vec::new();
    for name in ALL_LIBRARY_NAMES {
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                files.push((name.to_owned(), path));
            }
            Ok(_) => {
                return Err(EngineError::NotAFile {
                    what: "an engine slot",
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("inspect an engine slot", error)),
        }
    }
    Ok(files)
}

/// Read at most `limit` bytes. A missing file is `None`; a larger file is refused
/// instead of truncated, and links are refused instead of followed.
fn read_bounded(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, EngineError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => {
            return Err(EngineError::NotAFile {
                what: "an engine metadata file",
            });
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("inspect an engine metadata file", error)),
    }
    let file = File::open(path).map_err(|error| io_error("open an engine metadata file", error))?;
    let mut raw = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|error| io_error("read an engine metadata file", error))?;
    if raw.len() as u64 > limit {
        return Err(EngineError::TooLarge { limit });
    }
    Ok(Some(raw))
}

fn remove_regular(path: &Path) -> Result<(), EngineError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::remove_file(path).map_err(|error| io_error("remove an engine file", error))
        }
        Ok(_) => Err(EngineError::NotAFile {
            what: "an engine path to remove",
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error("inspect an engine file", error)),
    }
}

fn io_error(operation: &'static str, source: io::Error) -> EngineError {
    EngineError::Io { operation, source }
}

const TEMP_CREATE_ATTEMPTS: usize = 32;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    write_atomic_with(target, |file| {
        file.write_all(bytes)
            .map_err(|error| io_error("write an engine metadata file", error))
    })
}

fn write_atomic_with(
    target: &Path,
    write: impl FnOnce(&mut File) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let dir = target.parent().ok_or(EngineError::MissingFolder)?;
    let (temp, mut file) = create_temp_sibling(target)?;
    let mut renamed = false;
    let result = (|| -> Result<(), EngineError> {
        write(&mut file)?;
        file.sync_all()
            .map_err(|error| io_error("sync an engine file", error))?;
        drop(file);
        replace_file(&temp, target).map_err(|error| io_error("replace an engine file", error))?;
        renamed = true;
        sync_dir(dir)
    })();
    if result.is_err() && !renamed {
        // This path was exclusively created by this call; collisions are never cleaned up.
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Create a unique sibling without following or truncating an existing path.
fn create_temp_sibling(target: &Path) -> Result<(PathBuf, File), EngineError> {
    let name = target.file_name().ok_or(EngineError::MissingFolder)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for _ in 0..TEMP_CREATE_ATTEMPTS {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut candidate_name = name.to_os_string();
        candidate_name.push(format!(
            ".tmp-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        let candidate = target.with_file_name(candidate_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error("create a temporary engine file", error)),
        }
    }
    Err(EngineError::TemporaryCollision)
}

#[cfg(windows)]
fn replace_file(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both buffers are NUL-terminated UTF-16 strings alive for the call.
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), EngineError> {
    File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| io_error("sync an engine folder", error))
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<(), EngineError> {
    Ok(())
}

fn is_redirect(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> EngineManifest {
        EngineManifest {
            schema_version: ENGINE_MANIFEST_SCHEMA_VERSION,
            engine: ENGINE_NAME.to_owned(),
            version: "2.0.0".to_owned(),
            platform: "windows".to_owned(),
            arch: "x64".to_owned(),
            file_name: "libmpv-2.dll".to_owned(),
            url: "https://updates.example.org/engine/libmpv-2.dll".to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            size_bytes: 1024,
            published: "2026-12-19".to_owned(),
            notes_url: None,
            minimum_app_version: None,
        }
    }

    #[test]
    fn every_platform_has_a_bounded_library_name_list() {
        for platform in ["windows", "macos", "linux", "android"] {
            let names = engine_library_names(platform);
            assert!(!names.is_empty(), "{platform}");
            for name in names {
                assert!(!name.contains(['/', '\\']), "{name}");
                assert!(ALL_LIBRARY_NAMES.contains(name), "{name}");
            }
        }
        assert!(engine_library_names("plan9").is_empty());
    }

    #[test]
    fn manifest_validation_rejects_path_traversal_file_names() {
        for bad in ["../libmpv-2.dll", "sub/libmpv-2.dll", "..", ""] {
            let mut manifest = manifest();
            manifest.file_name = bad.to_owned();
            assert!(manifest.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn manifest_validation_checks_size_digest_and_url() {
        let mut too_large = manifest();
        too_large.size_bytes = MAX_ENGINE_BYTES + 1;
        assert!(too_large.validate().is_err());

        let mut http = manifest();
        http.url = "http://updates.example.org/engine".to_owned();
        assert!(http.validate().is_err());

        let mut bad_digest = manifest();
        bad_digest.sha256 = "ABC".to_owned();
        assert!(bad_digest.validate().is_err());
    }

    #[test]
    fn record_validation_rejects_a_file_name_from_another_platform() {
        let record = EngineRecord {
            version: "2.0.0".to_owned(),
            platform: "windows".to_owned(),
            arch: "x64".to_owned(),
            file_name: "libmpv.so.2".to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            size_bytes: 10,
            source_url: "https://updates.example.org/engine".to_owned(),
            kid: "test-key".to_owned(),
        };
        assert!(matches!(record.validate(), Err(EngineError::CorruptState)));
    }

    #[test]
    fn source_host_drops_credentials_path_and_query() {
        assert_eq!(
            source_host("https://user:secret@updates.example.org:8443/a/b?token=x"),
            "updates.example.org:8443"
        );
        assert_eq!(
            source_host("https://updates.example.org"),
            "updates.example.org"
        );
        assert_eq!(source_host("not a url"), "not a url");
        assert_eq!(source_host("https:///path"), "unknown");
    }

    #[test]
    fn failure_history_stays_bounded() {
        let mut state = EngineState::default();
        for minor in 0..(MAX_FAILED_TARGETS + 2) {
            remember_failure(&mut state, &format!("1.0.{minor}"));
        }
        assert_eq!(state.failed_targets.len(), MAX_FAILED_TARGETS);
        assert!(!state.failed_targets.contains(&"1.0.0".to_owned()));
        remember_failure(&mut state, "1.0.0");
        assert_eq!(state.failed_targets.len(), MAX_FAILED_TARGETS);
        assert_eq!(
            state.failed_targets.last().map(String::as_str),
            Some("1.0.0")
        );
    }
}
