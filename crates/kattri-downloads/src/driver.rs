//! HTTP driver for one download, including range handling for resumed transfers.
//!
//! The driver never sets a job state directly. Every change goes through
//! `DownloadJob` methods, and every response is turned into a `RangeResponse` and
//! handed to `handle_response`. Bytes are written and persisted through
//! `fs::persist_chunk` in coalesced batches, so the durable offset moves only after
//! fsync and a snapshot checkpoint never records more than the synced bytes.
//!
//! Credentials: the auth header is passed in per call as [`RequestAuth`]. It is never
//! stored on the job, the transfer or the file system. The URL is kept in memory only;
//! the manifest never contains it.
//!
//! The HTTP client is built by [`DriverConfig::new`], not by the caller. It follows only
//! same-origin redirects, so the credential is never sent to another host.
//!
//! Download source: [`OriginalFileSource`] is the only way to name the item to download.
//! It holds the validated `/Items/{itemId}/Download` URL and no credential. The auth
//! header travels separately as [`RequestAuth`], so a source or a record cannot carry it.
//!
//! Transport policy: a plain-HTTP base is accepted only for loopback, private-network,
//! link-local, `localhost` and `*.localhost` hosts, mirroring the API client's policy. A
//! public host over plain HTTP is refused unless the caller passes the explicit
//! [`InsecureHttpPolicy::AllowRemote`] opt-in (the API client's
//! `ClientConfig::with_insecure_remote_http` is not reachable here).
//!
//! Not in this module: playback negotiation (downloads never use PlaybackInfo, see
//! decision 0009).

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jellyfin_api::SessionAuthorization;
use kattri_client_core::downloads::{
    DownloadJob, DownloadSnapshot, DownloadState, DownloadTransitionError, RangeDecision,
    RangeResponse, Validators,
};
use kattri_platform::DiskSpace;
use kattri_settings::guard::is_secret_like_value;
use reqwest::Url;
use reqwest::header::{self, HeaderName, HeaderValue};
use reqwest::redirect::Policy;

use crate::fs::{
    ChunkError, FsError, QuarantineOutcome, QuarantineStore, TempFile, TempStore, check_free_space,
    persist_chunk,
};
use crate::messages::Notice;
use crate::persist::{self, PersistedDownload};
use crate::verify::{
    ContentDigest, ServerChecksum, Verification, VerifyError, verify_file_with_digest,
};

/// Early progress checkpoint unit. The first 512 KiB stay at this cadence so a freshly
/// started download becomes resumable quickly.
pub const SYNC_CHUNK_BYTES: usize = 256 * 1024;
/// Once early progress is checkpointed, coalesce data syncs and metadata checkpoints to
/// at most one batch per this many bytes.
pub const SYNC_BATCH_BYTES: usize = 4 * 1024 * 1024;
/// Bytes of early progress checkpointed at the `sync_chunk_bytes` cadence.
const SYNC_EARLY_BYTES: u64 = 2 * SYNC_CHUNK_BYTES as u64;
/// Flush at least every 2 seconds while bytes are arriving.
pub const SYNC_INTERVAL: Duration = Duration::from_secs(2);
/// Poll interval for pause while a request or response body is idle.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Network-level attempts per call before the download fails.
pub const MAX_NETWORK_ATTEMPTS: u32 = 3;
/// Base backoff between network attempts; multiplied by the attempt number.
pub const RETRY_BACKOFF: Duration = Duration::from_millis(200);
/// Most redirects followed for one download request.
pub const MAX_REDIRECTS: usize = 10;
/// Upper bound for waiting on response headers or body progress from one request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_DOWNLOAD_ID_CHARS: usize = 64;

/// Returns whether `target` has the same scheme, host and port as `original`.
pub fn redirect_stays_on_origin(original: &Url, target: &Url) -> bool {
    original.scheme() == target.scheme()
        && original.host_str() == target.host_str()
        && original.port_or_known_default() == target.port_or_known_default()
}

/// Redirect policy for the download client.
///
/// A redirect is followed only when it keeps the scheme, host and port of the
/// original request, and at most [`MAX_REDIRECTS`] are followed. Any other redirect
/// stops at the 3xx response, so the credential is never sent to another origin.
fn download_redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        let previous = attempt.previous();
        let stays = previous
            .first()
            .is_some_and(|original| redirect_stays_on_origin(original, attempt.url()));
        if stays && previous.len() < MAX_REDIRECTS {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Why a request produced no usable response.
enum SendError {
    /// The connection failed or the request could not complete. Retried.
    Network,
    /// A user-requested pause canceled the request before response headers arrived.
    Paused,
    /// The final URL left the original origin while a credential header was sent.
    RedirectRefused,
    /// Plain HTTP targets a public host without explicit opt-in.
    InsecureRemoteTransport,
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("auth header name or value is not valid")]
    InvalidAuthHeader,
    #[error("item ID must be non-empty ASCII letters, digits or '-'")]
    InvalidItemId,
    #[error("base URL must be an absolute HTTP(S) URL with a host")]
    InvalidBaseUrl,
    #[error("base URL must not contain user info, a query, a fragment or credential text")]
    BaseUrlNotPlain,
    #[error("plain HTTP download sources are accepted only for loopback or private-network hosts")]
    InsecureRemoteTransport,
    #[error("subtitle stream index or format is invalid")]
    InvalidSubtitleSelection,
    #[error("HTTP client could not be built")]
    ClientBuild,
}

/// Test hook for a refused terminal checkpoint. Returning `true` makes the write fail as if
/// the disk refused it. Production never sets the hook.
pub trait TerminalCheckpointFault: Send + Sync {
    fn checkpoint(&self) -> bool;
}

impl<F> TerminalCheckpointFault for F
where
    F: Fn() -> bool + Send + Sync,
{
    fn checkpoint(&self) -> bool {
        self()
    }
}

/// Tunables for the driver. Defaults are the production values; tests shorten the backoff.
///
/// The HTTP client is private and built by [`DriverConfig::new`], so every download
/// uses the same-origin redirect policy.
#[derive(Clone)]
pub struct DriverConfig {
    client: reqwest::Client,
    pub store: TempStore,
    pub max_network_attempts: u32,
    pub retry_backoff: Duration,
    /// Unit used for early progress checkpoints and small writes.
    pub sync_chunk_bytes: usize,
    /// Coalesced data-sync and snapshot-checkpoint cadence after early progress.
    pub sync_batch_bytes: usize,
    pub sync_interval: Duration,
    /// When set, the job snapshot is saved here after every durable advance and the
    /// record is removed on commit.
    pub snapshot_path: Option<PathBuf>,
    /// Diagnostic hook: when set, called before each terminal snapshot write (commit and
    /// fail). Returning `true` forces that write to fail as if the disk refused it.
    /// Production leaves this `None`; tests use it to prove recovery is never cleared before
    /// a durable result.
    pub terminal_checkpoint_fault: Option<Arc<dyn TerminalCheckpointFault>>,
    /// Diagnostic hook: when set, called before each non-terminal snapshot write.
    /// Returning `true` forces that write to fail as if the disk refused it. Production
    /// leaves this `None`; tests use it to prove a refused checkpoint keeps recovery state.
    pub checkpoint_fault: Option<Arc<dyn TerminalCheckpointFault>>,
    /// When set, a fresh temp file is refused if the volume cannot hold the full body.
    pub disk_space: Option<Arc<dyn DiskSpace + Send + Sync>>,
    /// Manifest file the app writes for this download. The driver only deletes it, and
    /// only when the download fails (see [`remove_failed_record`]).
    pub manifest_path: Option<PathBuf>,
    /// When set, a corrupt partial file is copied here before its failed record is
    /// cleaned up. Only a checksum mismatch and a damaged partial file are quarantined;
    /// a missing checksum, a transport failure and a storage error are not corruption.
    pub quarantine: Option<QuarantineStore>,
}

impl DriverConfig {
    /// Builds the download client with the same-origin redirect policy and the
    /// default tunables.
    pub fn new(store: TempStore) -> Result<Self, DriverError> {
        let client = reqwest::Client::builder()
            .redirect(download_redirect_policy())
            // Download requests carry the server's Authorization header. A system or
            // environment proxy would receive that credential and could send the body
            // through a third party, so bypass proxies the same way the API client does.
            .no_proxy()
            .connect_timeout(REQUEST_TIMEOUT)
            .read_timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| DriverError::ClientBuild)?;
        Ok(Self {
            client,
            store,
            max_network_attempts: MAX_NETWORK_ATTEMPTS,
            retry_backoff: RETRY_BACKOFF,
            sync_chunk_bytes: SYNC_CHUNK_BYTES,
            sync_batch_bytes: SYNC_BATCH_BYTES,
            sync_interval: SYNC_INTERVAL,
            snapshot_path: None,
            disk_space: None,
            manifest_path: None,
            terminal_checkpoint_fault: None,
            checkpoint_fault: None,
            quarantine: None,
        })
    }
}

/// Credential header for one call. Not `Debug`, and marked sensitive so it is not logged.
pub struct RequestAuth {
    name: HeaderName,
    value: HeaderValue,
}

impl RequestAuth {
    pub fn new(name: &str, value: &str) -> Result<Self, DriverError> {
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| DriverError::InvalidAuthHeader)?;
        let mut value = HeaderValue::from_str(value).map_err(|_| DriverError::InvalidAuthHeader)?;
        value.set_sensitive(true);
        Ok(Self { name, value })
    }
}

/// Policy for a plain-HTTP download source URL.
///
/// Mirrors the API client's transport policy: plain HTTP is accepted only for loopback,
/// private-network, link-local, `localhost` and `*.localhost` hosts. A public host over
/// plain HTTP needs the explicit [`InsecureHttpPolicy::AllowRemote`] opt-in, because every
/// download request carries the server's `Authorization` header. The API client's
/// `ClientConfig::with_insecure_remote_http` is not reachable from this crate, so the
/// opt-in is a separate, typed parameter here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InsecureHttpPolicy {
    /// Accept plain HTTP only for loopback, private-network, link-local and `localhost`
    /// hosts. This is the default.
    LocalNetworkOnly,
    /// Explicit opt-in: also accept plain HTTP for a public host. Prefer HTTPS when the
    /// server supports it.
    AllowRemote,
}

/// Builds the original-file URL for an item under the default plain-HTTP policy.
///
/// Confirmed 2026-10-20 against the official generated SDK `LibraryApi.getDownload`
/// and Jellyfin's `LibraryController.GetDownload`. The server returns the original
/// item file; this route has no playback-profile or transcoding parameters.
pub fn original_file_url(base: &str, item_id: &str) -> Result<String, DriverError> {
    original_file_url_with_policy(base, item_id, InsecureHttpPolicy::LocalNetworkOnly)
}

/// Builds the original-file URL for an item with an explicit plain-HTTP policy.
///
/// The item ID is validated before the base, so a refused item never reaches URL handling.
pub fn original_file_url_with_policy(
    base: &str,
    item_id: &str,
    policy: InsecureHttpPolicy,
) -> Result<String, DriverError> {
    if item_id.is_empty()
        || item_id.len() > MAX_DOWNLOAD_ID_CHARS
        || !item_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(DriverError::InvalidItemId);
    }
    url_for_base_segments_with_policy(base, &["Items", item_id, "Download"], policy)
}

/// Validates the caller's server root under the default plain-HTTP policy and appends
/// encoded path segments. See [`url_for_base_segments_with_policy`].
pub(crate) fn url_for_base_segments(base: &str, segments: &[&str]) -> Result<String, DriverError> {
    url_for_base_segments_with_policy(base, segments, InsecureHttpPolicy::LocalNetworkOnly)
}

/// Validates the caller's server root and appends encoded path segments without
/// allowing a query, fragment, user info or malformed authority to change the route.
///
/// A plain-HTTP base for a public host is refused with
/// [`DriverError::InsecureRemoteTransport`] unless `policy` is
/// [`InsecureHttpPolicy::AllowRemote`].
pub(crate) fn url_for_base_segments_with_policy(
    base: &str,
    segments: &[&str],
    policy: InsecureHttpPolicy,
) -> Result<String, DriverError> {
    let mut url = Url::parse(base).map_err(|_| DriverError::InvalidBaseUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(DriverError::InvalidBaseUrl);
    }

    // Empty user info still leaves an `@` in the authority, while Url::username() is
    // empty. Check the raw authority as well as the parsed fields.
    let Some((raw_scheme, rest)) = base.split_once("://") else {
        return Err(DriverError::InvalidBaseUrl);
    };
    if !raw_scheme.eq_ignore_ascii_case(url.scheme()) {
        return Err(DriverError::InvalidBaseUrl);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let after_scheme = rest;
    if authority.is_empty()
        || authority
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || base.chars().any(char::is_control)
    {
        return Err(DriverError::InvalidBaseUrl);
    }
    // The plain-text checks run before the transport policy, so a request that is not
    // plain is refused for that reason even when the caller opted into remote HTTP.
    if !url.username().is_empty()
        || url.password().is_some()
        || authority.contains('@')
        || url.query().is_some()
        || url.fragment().is_some()
        || is_secret_like_value(after_scheme)
    {
        return Err(DriverError::BaseUrlNotPlain);
    }
    if url.scheme() == "http"
        && policy == InsecureHttpPolicy::LocalNetworkOnly
        && !is_local_host(url.host_str().unwrap_or_default())
    {
        return Err(DriverError::InsecureRemoteTransport);
    }

    {
        let mut path = url
            .path_segments_mut()
            .map_err(|_| DriverError::InvalidBaseUrl)?;
        path.pop_if_empty();
        path.extend(segments.iter().copied());
    }
    Ok(url.to_string())
}

/// Checks a parsed URL against the transfer's transport policy before any request is built.
fn validate_transport(url: &Url, policy: InsecureHttpPolicy) -> Result<(), SendError> {
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(SendError::Network);
    }
    if url.scheme() == "http"
        && policy == InsecureHttpPolicy::LocalNetworkOnly
        && !url.host_str().is_some_and(is_local_host)
    {
        return Err(SendError::InsecureRemoteTransport);
    }
    Ok(())
}

/// Whether `host` names a loopback, private-network, link-local or `localhost` endpoint.
///
/// Mirrors the private `jellyfin_api::is_local_host` policy: `.local` is deliberately not
/// local, because any LAN peer can answer it. IPv6 host strings keep their brackets.
fn is_local_host(host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    // `.localhost` is reserved by RFC 6761 and cannot be claimed by mDNS.
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Ok(IpAddr::V6(address)) => {
            if address.is_loopback() || address.is_unicast_link_local() {
                return true;
            }
            address.segments()[0] & 0xfe00 == 0xfc00
        }
        Err(_) => false,
    }
}

/// The validated download source for one item.
///
/// Holds the original-file URL and nothing else. The credential is a [`RequestAuth`]
/// passed to [`Transfer::run`] per call, so this type has no path to a record or a log.
/// The URL is redacted from `Debug` because it names the upstream server.
#[derive(Clone, PartialEq, Eq)]
pub struct OriginalFileSource {
    url: String,
    policy: InsecureHttpPolicy,
}

impl OriginalFileSource {
    /// Validates the base URL and item ID once under the default plain-HTTP policy. See
    /// [`original_file_url`].
    pub fn new(base: &str, item_id: &str) -> Result<Self, DriverError> {
        Self::new_with_policy(base, item_id, InsecureHttpPolicy::LocalNetworkOnly)
    }

    /// Like [`Self::new`], with an explicit plain-HTTP policy. Only pass
    /// [`InsecureHttpPolicy::AllowRemote`] after a deliberate user opt-in.
    pub fn new_with_policy(
        base: &str,
        item_id: &str,
        policy: InsecureHttpPolicy,
    ) -> Result<Self, DriverError> {
        Ok(Self {
            url: original_file_url_with_policy(base, item_id, policy)?,
            policy,
        })
    }

    /// The URL to request. Used by the driver only; never persist or log it.
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl fmt::Debug for OriginalFileSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OriginalFileSource([REDACTED])")
    }
}

/// One original-file download request: the validated source and the auth header that
/// goes with it. The token exists only inside `auth`, as a sensitive header value; the
/// source holds the URL alone, so neither field can reach a record or a URL.
pub struct OriginalFileRequest {
    pub source: OriginalFileSource,
    pub auth: RequestAuth,
}

impl OriginalFileRequest {
    /// Builds the source for `base` and `item_id`, and the `Authorization` header from the
    /// session's value. The item ID and base are validated before the header is built, so
    /// a refused item sends nothing.
    pub fn new(
        base: &str,
        item_id: &str,
        authorization: &SessionAuthorization,
    ) -> Result<Self, DriverError> {
        Self::new_with_policy(
            base,
            item_id,
            authorization,
            InsecureHttpPolicy::LocalNetworkOnly,
        )
    }

    /// Like [`Self::new`], with an explicit plain-HTTP policy. Only pass
    /// [`InsecureHttpPolicy::AllowRemote`] after a deliberate user opt-in.
    pub fn new_with_policy(
        base: &str,
        item_id: &str,
        authorization: &SessionAuthorization,
        policy: InsecureHttpPolicy,
    ) -> Result<Self, DriverError> {
        let source = OriginalFileSource::new_with_policy(base, item_id, policy)?;
        let auth = RequestAuth::new("Authorization", authorization.header_value())?;
        Ok(Self { source, auth })
    }
}

impl fmt::Debug for OriginalFileRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OriginalFileRequest([REDACTED])")
    }
}

/// Removes everything a failed download left behind: its temp file, its snapshot record
/// and its manifest file. A missing item is not an error.
///
/// The temp file goes first. If it cannot be removed, the records are kept so a later
/// cleanup can retry; deleting the records first would orphan the bytes.
pub fn remove_failed_record(
    store: &TempStore,
    temp_name: Option<&str>,
    snapshot_path: Option<&Path>,
    manifest_path: Option<&Path>,
) -> Result<(), FsError> {
    if let Some(name) = temp_name {
        store.discard_named(name)?;
    }
    if let Some(path) = snapshot_path {
        persist::clear(path)?;
    }
    if let Some(path) = manifest_path {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(FsError::Io(error)),
        }
    }
    Ok(())
}

/// Why a download ended in `Failed`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureReason {
    Model(DownloadTransitionError),
    InsecureRemoteTransport,
    Http(u16),
    DiskFull,
    Storage,
    NetworkExhausted,
    InvalidState,
    ChecksumMismatch,
    RedirectRefused,
}

/// Result of one `run` call. The job state matches the outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The file is complete and committed in the temp location (see `Transfer::temp_name`).
    Committed,
    /// Paused by request; the temp file and durable offset are kept.
    Paused,
    /// The server returned 401; the temp file is kept until the user signs in.
    NeedsAuth,
    Failed(FailureReason),
}

pub(crate) type TransferProgress = Arc<Mutex<Option<DownloadSnapshot>>>;

/// One download: the job, its temp file name and the in-memory URL.
pub struct Transfer {
    job: DownloadJob,
    url: String,
    http_policy: InsecureHttpPolicy,
    temp_name: Option<String>,
    notice: Option<Notice>,
    stop: Arc<AtomicBool>,
    progress: TransferProgress,
    checksum: Option<ServerChecksum>,
    verification: Option<Verification>,
    /// Local SHA-256 of the committed bytes, computed in the verification pass. It is not a
    /// server checksum and never changes `verification`.
    content_digest: Option<ContentDigest>,
    /// Absolute offset just past the last byte the current response promised. Used to tell a
    /// legal short range (ask for the next one) from a truncated body (network failure).
    response_end: Option<u64>,
    /// The durable bytes were found shorter than recorded. The next restart quarantines
    /// the damaged temp file instead of discarding it.
    quarantine_restart: bool,
}

enum Step {
    Done(Outcome),
    Interrupted,
    /// A valid response ended before the whole file; request the next range without
    /// counting a network failure.
    Continue,
}

impl Transfer {
    /// A transfer for an already-built URL.
    ///
    /// Plain HTTP is restricted to local/private hosts. Callers that need the explicit
    /// remote-HTTP opt-in must construct a validated [`OriginalFileSource`] and use
    /// [`Transfer::from_source`].
    pub fn new(url: String) -> Self {
        Self::new_with_policy(url, InsecureHttpPolicy::LocalNetworkOnly)
    }

    fn new_with_policy(url: String, http_policy: InsecureHttpPolicy) -> Self {
        Self {
            job: DownloadJob::new(),
            url,
            http_policy,
            temp_name: None,
            notice: None,
            stop: Arc::new(AtomicBool::new(false)),
            progress: Default::default(),
            checksum: None,
            verification: None,
            content_digest: None,
            response_end: None,
            quarantine_restart: false,
        }
    }

    /// A transfer for a validated item source. Callers that have an
    /// [`OriginalFileSource`] use this instead of [`Transfer::new`].
    pub fn from_source(source: &OriginalFileSource) -> Self {
        Self::new_with_policy(source.url().to_owned(), source.policy)
    }

    /// A transfer rebuilt from a snapshot record after a restart. The caller
    /// supplies the URL again; it is never part of the record.
    pub fn restored(url: String, job: DownloadJob, temp_name: Option<String>) -> Self {
        Self {
            job,
            url,
            http_policy: InsecureHttpPolicy::LocalNetworkOnly,
            temp_name,
            notice: None,
            stop: Arc::new(AtomicBool::new(false)),
            progress: Default::default(),
            checksum: None,
            verification: None,
            content_digest: None,
            response_end: None,
            quarantine_restart: false,
        }
    }

    pub fn job(&self) -> &DownloadJob {
        &self.job
    }

    /// Random temp name (no title or ID). `None` before the first body byte.
    pub fn temp_name(&self) -> Option<&str> {
        self.temp_name.as_deref()
    }

    /// Server-provided checksum to verify against. Without one the download commits as
    /// `Unverified`.
    pub fn with_server_checksum(mut self, checksum: ServerChecksum) -> Self {
        self.checksum = Some(checksum);
        self
    }

    /// Verification status after `Committed` (`None` before commit).
    pub fn verification(&self) -> Option<Verification> {
        self.verification
    }

    /// Local SHA-256 of the committed bytes (`None` before commit or when verification
    /// failed). It is separate from [`Self::verification`] and is never filled from an ETag.
    pub fn content_digest(&self) -> Option<&ContentDigest> {
        self.content_digest.as_ref()
    }

    /// The notice for the current attempt, if any. At most one per attempt.
    pub fn notice(&self) -> Option<Notice> {
        self.notice
    }

    pub(crate) fn progress_handle(&self) -> TransferProgress {
        Arc::clone(&self.progress)
    }

    /// Set to request a pause. The driver flushes, syncs and stops at the next chunk.
    pub fn pause_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Run one download call. Retries network failures up to `max_network_attempts`,
    /// resuming from the durable offset each time. A failed job retains its terminal snapshot
    /// until its owner records the failure; its temp file and manifest are removed afterward.
    pub async fn run(&mut self, cfg: &DriverConfig, auth: Option<&RequestAuth>) -> Outcome {
        let outcome = self.run_attempts(cfg, auth).await;
        // Only a job that reached `Failed` is cleaned up. A call rejected on a committed or
        // in-flight job leaves its state, and its bytes, untouched.
        if matches!(outcome, Outcome::Failed(_))
            && self.job.snapshot().state == DownloadState::Failed
        {
            if cfg.snapshot_path.is_some() {
                let record =
                    PersistedDownload::capture(self.job.snapshot(), self.temp_name.as_deref());
                if !self.save_terminal(cfg, &record) {
                    // A failed failure-checkpoint leaves the previous record and bytes intact.
                    return outcome;
                }
            }
            // Only a proven checksum mismatch is known corruption. A missing checksum
            // commits as unverified, and a transport or storage failure keeps the normal
            // cleanup: those bytes are not known to be bad.
            let quarantined = matches!(outcome, Outcome::Failed(FailureReason::ChecksumMismatch))
                && self.quarantine_corrupt(cfg);
            let temp_name = if quarantined {
                None
            } else {
                self.temp_name.as_deref()
            };
            let _ = remove_failed_record(&cfg.store, temp_name, None, cfg.manifest_path.as_deref());
        }
        outcome
    }

    async fn run_attempts(&mut self, cfg: &DriverConfig, auth: Option<&RequestAuth>) -> Outcome {
        self.notice = None;
        self.quarantine_restart = false;
        match self.job.snapshot().state {
            DownloadState::Queued => {}
            DownloadState::Paused => {
                if self.job.resume().is_err() {
                    return self.fail(FailureReason::InvalidState);
                }
            }
            DownloadState::NeedsAuth => {
                if self.job.credentials_restored().is_err() {
                    return self.fail(FailureReason::InvalidState);
                }
            }
            DownloadState::Verifying => {
                if self.job.restart_verification().is_err() {
                    return self.fail(FailureReason::InvalidState);
                }
            }
            _ => return self.fail(FailureReason::InvalidState),
        }

        let mut network_failures = 0u32;
        let mut last_failed_offset: Option<u64> = None;
        loop {
            let step = if self.stop.load(Ordering::SeqCst) {
                self.pause(cfg)
            } else {
                self.attempt(cfg, auth).await
            };
            match step {
                Step::Done(outcome) => {
                    if matches!(outcome, Outcome::Paused) {
                        self.stop.store(false, Ordering::SeqCst);
                    }
                    return outcome;
                }
                Step::Interrupted => {
                    let offset = self.job.snapshot().durable_offset;
                    if last_failed_offset.is_some_and(|previous| offset > previous) {
                        network_failures = 0;
                    }
                    last_failed_offset = Some(offset);
                    network_failures += 1;
                    if network_failures >= cfg.max_network_attempts {
                        // A complete body is never discarded for a network failure. Keep it
                        // paused at the full offset so a later resume can re-verify and
                        // commit it instead of downloading it again.
                        let complete = {
                            let snapshot = self.job.snapshot();
                            snapshot.durable_offset > 0
                                && snapshot.expected_total_length == Some(snapshot.durable_offset)
                        };
                        if complete {
                            // A failed checkpoint must not turn the complete body into a
                            // terminal failure: the previous durable record still describes
                            // it, and `run` would otherwise replace that record and delete
                            // the bytes once a later terminal write succeeds.
                            let paused = self.job.clone();
                            return match self.checkpoint(cfg) {
                                Ok(()) => Outcome::Paused,
                                Err(outcome) => {
                                    self.job = paused;
                                    outcome
                                }
                            };
                        }
                        return self.fail(FailureReason::NetworkExhausted);
                    }
                    if self.job.resume().is_err() {
                        return self.fail(FailureReason::InvalidState);
                    }
                    tokio::time::sleep(cfg.retry_backoff * network_failures).await;
                }
                // `attempt` consumes Continue internally; treat a stray one as a retry.
                Step::Continue => continue,
            }
        }
    }

    async fn attempt(&mut self, cfg: &DriverConfig, auth: Option<&RequestAuth>) -> Step {
        if let Err(error) = self.job.begin_negotiation() {
            return Step::Done(self.fail(FailureReason::Model(error)));
        }
        self.response_end = None;

        let mut restarted = false;
        loop {
            // Range only when the local file proves the durable bytes are present.
            let offset = self.job.snapshot().durable_offset;
            let mut temp: Option<TempFile> = None;
            let mut range_from = None;
            // After a restart decision the next request is a full GET (no Range).
            if offset > 0 && !restarted {
                let Some(name) = self.temp_name.clone() else {
                    return Step::Done(self.fail(FailureReason::Storage));
                };
                match cfg.store.open_resume(&name, offset) {
                    Ok(file) => {
                        temp = Some(file);
                        range_from = Some(offset);
                    }
                    Err(FsError::Missing) => {
                        // Partial file lost: send a full GET.
                        self.set_notice(Notice::LocalBytesLost);
                    }
                    Err(FsError::LengthMismatch { .. }) => {
                        // Partial file damaged: the restart quarantines it instead of
                        // silently deleting it.
                        self.quarantine_restart = true;
                        self.set_notice(Notice::LocalBytesLost);
                    }
                    Err(_) => return Step::Done(self.fail(FailureReason::Storage)),
                }
            }

            let response = match self.send(cfg, auth, range_from).await {
                Ok(response) => response,
                Err(SendError::Network) => return self.interrupted(),
                Err(SendError::Paused) => return self.pause(cfg),
                Err(SendError::RedirectRefused) => {
                    return Step::Done(self.fail(FailureReason::RedirectRefused));
                }
                Err(SendError::InsecureRemoteTransport) => {
                    return Step::Done(self.fail(FailureReason::InsecureRemoteTransport));
                }
            };
            let status = response.status().as_u16();
            match status {
                401 => {
                    return match self.job.require_auth() {
                        Ok(()) => Step::Done(Outcome::NeedsAuth),
                        Err(error) => Step::Done(self.fail(FailureReason::Model(error))),
                    };
                }
                429 | 500..=599 => return self.interrupted(),
                200 => {
                    let decision = self.job.handle_response(RangeResponse::Ok {
                        content_length: response.content_length(),
                        validators: validators_from(&response),
                    });
                    if let Err(error) = decision {
                        return Step::Done(self.fail(FailureReason::Model(error)));
                    }
                    // A 200 to a range request means the range was ignored.
                    if range_from.is_some() {
                        self.set_notice(Notice::RangesIgnored);
                    }
                    drop(temp);
                    let fresh = match self.start_fresh(cfg) {
                        Ok(file) => file,
                        Err(outcome) => return Step::Done(outcome),
                    };
                    self.response_end = response
                        .content_length()
                        .or(self.job.snapshot().expected_total_length);
                    match self.stream_body(cfg, response, fresh).await {
                        Step::Continue => {
                            if let Err(error) = self.job.begin_negotiation() {
                                return Step::Done(self.fail(FailureReason::Model(error)));
                            }
                            continue;
                        }
                        step => return step,
                    }
                }
                206 => {
                    let Some((start, end_inclusive, total)) = response
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range)
                    else {
                        return Step::Done(self.fail(FailureReason::Model(
                            DownloadTransitionError::InvalidContentRange,
                        )));
                    };
                    let decision = self.job.handle_response(RangeResponse::Partial {
                        start,
                        end_inclusive,
                        total,
                        validators: validators_from(&response),
                    });
                    match decision {
                        Ok(RangeDecision::Append { .. }) => {
                            let file = match temp.take() {
                                Some(file) => file,
                                None if start > 0 => {
                                    return Step::Done(self.fail(FailureReason::Storage));
                                }
                                None => match self.start_fresh(cfg) {
                                    Ok(file) => file,
                                    Err(outcome) => return Step::Done(outcome),
                                },
                            };
                            self.response_end = Some(end_inclusive.saturating_add(1));
                            match self.stream_body(cfg, response, file).await {
                                Step::Continue => {
                                    if let Err(error) = self.job.begin_negotiation() {
                                        return Step::Done(self.fail(FailureReason::Model(error)));
                                    }
                                    continue;
                                }
                                step => return step,
                            }
                        }
                        Err(DownloadTransitionError::ValidatorMismatch) if !restarted => {
                            drop(temp);
                            restarted = true;
                            self.set_notice(Notice::ResourceChanged);
                            // Still Negotiating: send a full GET; its 200 restarts the file.
                            continue;
                        }
                        Err(DownloadTransitionError::MissingTrustedValidator) if !restarted => {
                            drop(temp);
                            restarted = true;
                            self.set_notice(Notice::RangeRejected);
                            continue;
                        }
                        Ok(_) => {
                            return Step::Done(self.fail(FailureReason::InvalidState));
                        }
                        Err(error) => {
                            return Step::Done(self.fail(FailureReason::Model(error)));
                        }
                    }
                }
                416 => {
                    let Some(total) = response
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_unsatisfied_total)
                    else {
                        return Step::Done(self.fail(FailureReason::Model(
                            DownloadTransitionError::InvalidContentRange,
                        )));
                    };
                    let decision = self.job.handle_response(RangeResponse::Unsatisfied {
                        total,
                        validators: validators_from(&response),
                    });
                    match decision {
                        Ok(RangeDecision::VerifyLocalBytes) => {
                            drop(temp);
                            return self.finish_and_commit(cfg);
                        }
                        Ok(RangeDecision::RestartFromZero) if !restarted => {
                            drop(temp);
                            restarted = true;
                            self.set_notice(Notice::RangeRejected);
                            // The model moved to Queued; negotiate again without a range.
                            if let Err(error) = self.job.begin_negotiation() {
                                return Step::Done(self.fail(FailureReason::Model(error)));
                            }
                            continue;
                        }
                        Ok(_) => return Step::Done(self.fail(FailureReason::InvalidState)),
                        Err(error) => return Step::Done(self.fail(FailureReason::Model(error))),
                    }
                }
                other => return Step::Done(self.fail(FailureReason::Http(other))),
            }
        }
    }

    async fn send(
        &self,
        cfg: &DriverConfig,
        auth: Option<&RequestAuth>,
        range_from: Option<u64>,
    ) -> Result<reqwest::Response, SendError> {
        let original = Url::parse(&self.url).map_err(|_| SendError::Network)?;
        validate_transport(&original, self.http_policy)?;
        let mut request = cfg.client.get(&self.url);
        if let Some(range_start) = range_from {
            request = request.header(header::RANGE, format!("bytes={range_start}-"));
        }
        if let Some(auth) = auth {
            request = request.header(auth.name.clone(), auth.value.clone());
        }
        let mut send = Box::pin(request.send());
        let mut stop_poll = Box::pin(tokio::time::sleep(IDLE_POLL_INTERVAL));
        let response = loop {
            tokio::select! {
                biased;
                result = &mut send => break result.map_err(|_| SendError::Network)?,
                () = stop_poll.as_mut() => {
                    if self.stop.load(Ordering::SeqCst) {
                        return Err(SendError::Paused);
                    }
                    stop_poll
                        .as_mut()
                        .reset(tokio::time::Instant::now() + IDLE_POLL_INTERVAL);
                }
            }
        };
        // The redirect policy stops cross-origin redirects before they are followed.
        // This check is a second line of defense: a response whose final URL is on
        // another origin is refused when a credential was sent with the request.
        if auth.is_some() && !redirect_stays_on_origin(&original, response.url()) {
            return Err(SendError::RedirectRefused);
        }
        Ok(response)
    }

    async fn stream_body(
        &mut self,
        cfg: &DriverConfig,
        mut response: reqwest::Response,
        mut temp: TempFile,
    ) -> Step {
        let mut pending: Vec<u8> = Vec::new();
        let mut last_sync = Instant::now();
        let mut idle_poll = Box::pin(tokio::time::sleep(IDLE_POLL_INTERVAL));
        loop {
            if self.stop.load(Ordering::SeqCst) {
                // Flush and record the tail as data, then pause and write one Paused
                // checkpoint instead of a Queued checkpoint followed by a Paused one.
                if let Err(outcome) = self.flush_pending_batch(&mut temp, &mut pending) {
                    return Step::Done(outcome);
                }
                return match self.job.pause() {
                    Ok(()) => match self.checkpoint(cfg) {
                        Ok(()) => Step::Done(Outcome::Paused),
                        Err(outcome) => Step::Done(outcome),
                    },
                    Err(error) => Step::Done(self.fail(FailureReason::Model(error))),
                };
            }
            if !pending.is_empty() && last_sync.elapsed() >= cfg.sync_interval {
                if let Err(outcome) = self.flush_pending_batch(&mut temp, &mut pending) {
                    return Step::Done(outcome);
                }
                if let Err(outcome) = self.checkpoint(cfg) {
                    return Step::Done(outcome);
                }
                last_sync = Instant::now();
            }
            let next_chunk = tokio::select! {
                biased;
                result = response.chunk() => Some(result),
                () = idle_poll.as_mut() => {
                    idle_poll
                        .as_mut()
                        .reset(tokio::time::Instant::now() + IDLE_POLL_INTERVAL);
                    None
                }
            };
            let Some(next_chunk) = next_chunk else {
                // A pause request must be observed even when the server has stalled
                // without closing its response body.
                continue;
            };
            match next_chunk {
                Ok(Some(bytes)) => {
                    pending.extend_from_slice(&bytes);
                    let unit = next_sync_unit(
                        self.job.snapshot().durable_offset,
                        cfg.sync_chunk_bytes,
                        cfg.sync_batch_bytes,
                    );
                    if u64::try_from(pending.len()).is_ok_and(|len| len >= unit) {
                        if let Err(outcome) = self.persist_ready_units(&mut temp, &mut pending, cfg)
                        {
                            return Step::Done(outcome);
                        }
                        last_sync = Instant::now();
                    }
                }
                Ok(None) => break,
                // Connection cut: unflushed bytes are dropped, the durable offset stays.
                Err(_) => return self.interrupted(),
            }
        }
        let had_pending = !pending.is_empty();
        if let Err(outcome) = self.flush_pending_batch(&mut temp, &mut pending) {
            return Step::Done(outcome);
        }
        if had_pending && let Err(outcome) = self.checkpoint(cfg) {
            return Step::Done(outcome);
        }
        drop(temp);
        let snapshot = self.job.snapshot();
        let expected = self.response_end.or(snapshot.expected_total_length);
        if let Some(expected) = expected {
            if snapshot.durable_offset < expected {
                // The body stopped before the range this response promised.
                return self.interrupted();
            }
            if snapshot
                .expected_total_length
                .is_some_and(|total| expected < total)
            {
                // A shorter range than the file is legal (servers may cap range length):
                // ask for the next one without spending the network retry budget.
                return Step::Continue;
            }
        }
        self.finish_and_commit(cfg)
    }

    /// Writes a terminal snapshot. A failed write keeps the previous record in place: the
    /// caller must not clear recovery state it has not proven durable. Returns whether the
    /// terminal result is durable (or no snapshot path is configured). A failed checkpoint
    /// never clears the previous snapshot or the temp bytes.
    fn save_terminal(&self, cfg: &DriverConfig, record: &PersistedDownload) -> bool {
        if cfg
            .terminal_checkpoint_fault
            .as_deref()
            .is_some_and(|fault| fault.checkpoint())
        {
            return false;
        }
        cfg.snapshot_path
            .as_deref()
            .is_none_or(|path| persist::save(path, record).is_ok())
    }

    /// Verifying, then checksum, then Committed. A mismatch fails the job; the failure
    /// cleanup in [`Transfer::run`] then removes the bytes.
    fn finish_and_commit(&mut self, cfg: &DriverConfig) -> Step {
        if self.job.snapshot().state == DownloadState::Downloading
            && let Err(error) = self.job.finish_download()
        {
            return Step::Done(self.fail(FailureReason::Model(error)));
        }
        let Some(name) = self.temp_name.as_deref() else {
            return Step::Done(self.fail(FailureReason::Storage));
        };
        let path = cfg.store.dir().join(name);
        let expected_len = self.job.snapshot().durable_offset;
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() == expected_len => {}
            _ => return Step::Done(self.fail(FailureReason::Storage)),
        }
        match verify_file_with_digest(&path, self.checksum.as_ref()) {
            Ok(evidence) => {
                self.verification = Some(evidence.verification);
                self.content_digest = Some(evidence.content_digest);
            }
            Err(VerifyError::Mismatch) => {
                return Step::Done(self.fail(FailureReason::ChecksumMismatch));
            }
            Err(VerifyError::InvalidDigest(_) | VerifyError::Io(_)) => {
                return Step::Done(self.fail(FailureReason::Storage));
            }
        }
        let mut committed = self.job.clone();
        if let Err(error) = committed.commit_verified() {
            return Step::Done(self.fail(FailureReason::Model(error)));
        }
        let mut terminal =
            PersistedDownload::capture(committed.snapshot(), self.temp_name.as_deref());
        terminal.verification = self.verification;
        if !self.save_terminal(cfg, &terminal) {
            // The job is Failed in memory, but neither the snapshot nor the job list knows
            // that. Cleanup only removes bytes after a durable failure record; a restart
            // will still see the last durable checkpoint and resume from it.
            return Step::Done(self.fail(FailureReason::Storage));
        }
        self.job = committed;
        Step::Done(Outcome::Committed)
    }

    /// Persists complete durability units in `pending`: each unit is one write, one data
    /// fsync, one durable-offset advance and one snapshot checkpoint. Any short tail stays
    /// buffered for the next unit, timer, pause or completion flush.
    fn persist_ready_units(
        &mut self,
        temp: &mut TempFile,
        pending: &mut Vec<u8>,
        cfg: &DriverConfig,
    ) -> Result<(), Outcome> {
        let mut written = 0usize;
        loop {
            let remaining = pending.len() - written;
            let unit = next_sync_unit(
                self.job.snapshot().durable_offset,
                cfg.sync_chunk_bytes,
                cfg.sync_batch_bytes,
            );
            let Ok(unit) = usize::try_from(unit) else {
                break;
            };
            if remaining < unit {
                break;
            }
            let end = written + unit;
            match persist_chunk(temp, &mut self.job, &pending[written..end]) {
                Ok(()) => {
                    written = end;
                    if let Err(outcome) = self.checkpoint(cfg) {
                        pending.drain(..written);
                        return Err(outcome);
                    }
                }
                Err(error) => {
                    pending.drain(..written);
                    return Err(self.map_chunk_error(error));
                }
            }
        }
        pending.drain(..written);
        Ok(())
    }

    /// Writes and syncs every pending byte as one batch. The caller checkpoints once at
    /// the state that follows (Paused, Queued or terminal).
    fn flush_pending_batch(
        &mut self,
        temp: &mut TempFile,
        pending: &mut Vec<u8>,
    ) -> Result<(), Outcome> {
        if pending.is_empty() {
            return Ok(());
        }
        let result = persist_chunk(temp, &mut self.job, pending);
        pending.clear();
        result.map_err(|error| self.map_chunk_error(error))
    }

    fn map_chunk_error(&mut self, error: ChunkError) -> Outcome {
        let reason = match error {
            ChunkError::Io(error) if error.kind() == std::io::ErrorKind::StorageFull => {
                FailureReason::DiskFull
            }
            ChunkError::Io(_) => FailureReason::Storage,
            ChunkError::Job(error) => FailureReason::Model(error),
        };
        self.fail(reason)
    }

    /// Start a new empty temp file. A previous file that was found damaged is
    /// quarantined; any other previous file is discarded by name.
    fn start_fresh(&mut self, cfg: &DriverConfig) -> Result<TempFile, Outcome> {
        if let Some(old) = self.temp_name.take() {
            let damaged = std::mem::take(&mut self.quarantine_restart);
            let quarantined = damaged
                && cfg.quarantine.as_ref().is_some_and(|quarantine| {
                    matches!(
                        quarantine.quarantine(&cfg.store, &old),
                        Ok(QuarantineOutcome::Kept(_) | QuarantineOutcome::Missing)
                    )
                });
            if !quarantined && cfg.store.discard_named(&old).is_err() {
                return Err(self.fail(FailureReason::Storage));
            }
        }
        if cfg.store.ensure_dir().is_err() {
            return Err(self.fail(FailureReason::Storage));
        }
        self.check_free_space(cfg)?;
        let file = match cfg.store.create_fresh() {
            Ok(file) => file,
            Err(_) => return Err(self.fail(FailureReason::Storage)),
        };
        self.temp_name = Some(file.name().to_owned());
        // Record the new (empty) file before any body byte is written, so a kill during
        // the first chunk cannot leave the record pointing at a discarded file.
        self.checkpoint(cfg)?;
        Ok(file)
    }

    /// Refuses a fresh file that cannot hold the whole body plus the spec margin. A failed
    /// space query does not block the download; the write-time `StorageFull` mapping still
    /// applies.
    fn check_free_space(&mut self, cfg: &DriverConfig) -> Result<(), Outcome> {
        let (Some(space), Some(total)) = (
            cfg.disk_space.as_deref(),
            self.job.snapshot().expected_total_length,
        ) else {
            return Ok(());
        };
        match space.available_bytes(cfg.store.dir()) {
            Ok(available) if check_free_space(available, total).is_err() => {
                Err(self.fail(FailureReason::DiskFull))
            }
            _ => Ok(()),
        }
    }

    /// Saves the job snapshot when a snapshot path is configured.
    fn checkpoint(&mut self, cfg: &DriverConfig) -> Result<(), Outcome> {
        let Some(path) = cfg.snapshot_path.as_deref() else {
            return Ok(());
        };
        if cfg
            .checkpoint_fault
            .as_deref()
            .is_some_and(|fault| fault.checkpoint())
        {
            return Err(self.fail(FailureReason::Storage));
        }
        let record = PersistedDownload::capture(self.job.snapshot(), self.temp_name.as_deref());
        match persist::save(path, &record) {
            Ok(()) => {
                if let Ok(mut progress) = self.progress.lock() {
                    *progress = Some(self.job.snapshot().clone());
                }
                Ok(())
            }
            Err(_) => Err(self.fail(FailureReason::Storage)),
        }
    }

    fn interrupted(&mut self) -> Step {
        match self.job.pause() {
            Ok(()) => Step::Interrupted,
            Err(error) => Step::Done(self.fail(FailureReason::Model(error))),
        }
    }

    fn pause(&mut self, cfg: &DriverConfig) -> Step {
        match self.job.pause() {
            Ok(()) => match self.checkpoint(cfg) {
                Ok(()) => Step::Done(Outcome::Paused),
                Err(outcome) => Step::Done(outcome),
            },
            Err(error) => Step::Done(self.fail(FailureReason::Model(error))),
        }
    }

    fn set_notice(&mut self, notice: Notice) {
        if self.notice.is_none() {
            self.notice = Some(notice);
        }
    }

    /// Copies the temp file of a known-corrupt download into quarantine. Returns whether
    /// the bytes are handled (kept or already gone) and must not be deleted.
    fn quarantine_corrupt(&self, cfg: &DriverConfig) -> bool {
        let (Some(quarantine), Some(name)) = (cfg.quarantine.as_ref(), self.temp_name.as_deref())
        else {
            return false;
        };
        matches!(
            quarantine.quarantine(&cfg.store, name),
            Ok(QuarantineOutcome::Kept(_) | QuarantineOutcome::Missing)
        )
    }

    /// Moves the job to Failed (resuming first if paused) and returns the outcome.
    fn fail(&mut self, reason: FailureReason) -> Outcome {
        if self.job.snapshot().state == DownloadState::Paused {
            let _ = self.job.resume();
        }
        let _ = self.job.fail();
        Outcome::Failed(reason)
    }
}

/// Size of the next complete durability unit at `durable_offset`.
///
/// Early progress keeps the existing `sync_chunk_bytes` cadence up to
/// [`SYNC_EARLY_BYTES`] so a new download becomes resumable quickly. Once past that,
/// units end on `sync_batch_bytes` boundaries: one data fsync and one metadata snapshot
/// cover the whole batch instead of repeating both for every small chunk.
fn next_sync_unit(durable_offset: u64, sync_chunk_bytes: usize, sync_batch_bytes: usize) -> u64 {
    let chunk = u64::try_from(sync_chunk_bytes.max(1)).unwrap_or(u64::MAX);
    let batch = u64::try_from(sync_batch_bytes.max(1)).unwrap_or(u64::MAX);
    if durable_offset < SYNC_EARLY_BYTES && batch > chunk {
        let next_chunk = (durable_offset / chunk + 1).saturating_mul(chunk);
        let target = next_chunk.min(SYNC_EARLY_BYTES);
        if target > durable_offset {
            return target - durable_offset;
        }
    }
    let remainder = durable_offset % batch;
    if remainder == 0 {
        batch
    } else {
        batch - remainder
    }
}

fn validators_from(response: &reqwest::Response) -> Validators {
    let text = |name: HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    Validators {
        etag: text(header::ETAG),
        last_modified: text(header::LAST_MODIFIED),
    }
}

fn strip_bytes_range_unit(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let (unit, rest) = trimmed.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    Some(rest.trim_start())
}

/// Parses `bytes START-END/TOTAL`. Returns `None` for `*` or malformed values.
pub fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = strip_bytes_range_unit(value)?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((
        start.trim().parse().ok()?,
        end.trim().parse().ok()?,
        total.trim().parse().ok()?,
    ))
}

/// Parses the total from an unsatisfied range `bytes */TOTAL`.
pub fn parse_unsatisfied_total(value: &str) -> Option<u64> {
    let rest = strip_bytes_range_unit(value)?.strip_prefix("*/")?;
    rest.trim().parse().ok()
}

#[cfg(test)]
mod source_and_cleanup_tests {
    use std::fs;

    use super::*;
    use crate::fs::DurableSink;

    #[test]
    fn source_uses_the_original_file_route_without_a_query() {
        let source = OriginalFileSource::new("http://127.0.0.1:8096/", "abc-1").expect("source");
        assert_eq!(source.url(), "http://127.0.0.1:8096/Items/abc-1/Download");
        assert!(!source.url().contains('?'));
    }

    #[test]
    fn source_debug_output_hides_the_upstream_url() {
        // HTTPS so this test exercises Debug redaction, not the plain-HTTP policy.
        let source = OriginalFileSource::new("https://media.example", "abc-1").expect("source");
        let text = format!("{source:?}");
        assert_eq!(text, "OriginalFileSource([REDACTED])");
        assert!(!text.contains("media.example"));
    }

    #[test]
    fn base_with_a_query_fragment_or_user_info_is_refused() {
        let api_key_base = format!("{}?{}{}abc", "http://h", "api_key", "=");
        let token_path = format!("{}{}{}", "http://h/", "token", "=abc");
        for base in [
            api_key_base.as_str(),
            "http://h/#frag",
            "http://user:pw@h",
            token_path.as_str(),
        ] {
            assert!(
                matches!(
                    OriginalFileSource::new(base, "abc-1"),
                    Err(DriverError::BaseUrlNotPlain)
                ),
                "{base} must be refused"
            );
        }
    }

    #[test]
    fn plain_base_with_a_path_prefix_is_accepted() {
        let source = OriginalFileSource::new("https://media.example/jellyfin/", "abc-1")
            .expect("source with reverse proxy prefix");
        assert_eq!(
            source.url(),
            "https://media.example/jellyfin/Items/abc-1/Download"
        );
    }

    #[test]
    fn base_must_parse_as_an_absolute_http_url_with_a_host() {
        for base in [
            "https:///jellyfin",
            "https:",
            "https:media.example/jellyfin",
            "https:\\\\media.example/jellyfin",
            "https://media example/jellyfin",
            "file:///jellyfin",
            "/jellyfin",
        ] {
            assert!(
                matches!(
                    OriginalFileSource::new(base, "abc-1"),
                    Err(DriverError::InvalidBaseUrl)
                ),
                "{base:?} must be rejected"
            );
        }
    }

    #[test]
    fn item_ids_with_separators_or_empty_text_are_refused() {
        for item in ["", "a/b", "a?b", "a b"] {
            assert!(
                matches!(
                    OriginalFileSource::new("http://h", item),
                    Err(DriverError::InvalidItemId)
                ),
                "{item:?} must be refused"
            );
        }
        let too_long = "a".repeat(MAX_DOWNLOAD_ID_CHARS + 1);
        assert!(matches!(
            OriginalFileSource::new("http://h", &too_long),
            Err(DriverError::InvalidItemId)
        ));
    }

    #[test]
    fn remove_failed_record_removes_temp_snapshot_and_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        let mut temp = store.create_fresh().expect("temp");
        temp.write_all_bytes(b"partial").expect("write");
        let name = temp.name().to_owned();
        let temp_path = temp.path().to_path_buf();
        drop(temp);
        let snapshot = dir.path().join("snapshot.json");
        let manifest = dir.path().join("manifest.json");
        fs::write(&snapshot, b"{}").expect("snapshot");
        fs::write(&manifest, b"{}").expect("manifest");

        remove_failed_record(
            &store,
            Some(name.as_str()),
            Some(snapshot.as_path()),
            Some(manifest.as_path()),
        )
        .expect("cleanup");

        assert!(!temp_path.exists(), "temp file is removed");
        assert!(!snapshot.exists(), "snapshot record is removed");
        assert!(!manifest.exists(), "manifest file is removed");
    }

    #[test]
    fn remove_failed_record_tolerates_files_that_are_already_gone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        let snapshot = dir.path().join("absent-snapshot.json");
        let manifest = dir.path().join("absent-manifest.json");
        let result = remove_failed_record(
            &store,
            Some("0123456789abcdef.part"),
            Some(snapshot.as_path()),
            Some(manifest.as_path()),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn remove_failed_record_with_no_paths_is_a_no_op() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        assert!(remove_failed_record(&store, None, None, None).is_ok());
    }
}

#[cfg(test)]
mod transport_policy_tests {
    use super::*;

    fn source_with(
        base: &str,
        policy: InsecureHttpPolicy,
    ) -> Result<OriginalFileSource, DriverError> {
        OriginalFileSource::new_with_policy(base, "abc-1", policy)
    }

    #[tokio::test]
    async fn raw_public_http_transfer_refuses_before_sending_auth() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = DriverConfig::new(TempStore::new(dir.path().join("tmp"))).expect("config");
        let auth = RequestAuth::new("Authorization", "MediaBrowser Token=secret").expect("auth");
        let transfer = Transfer::new("http://203.0.113.8:8096/Items/abc/Download".to_owned());

        assert!(matches!(
            transfer.send(&cfg, Some(&auth), None).await,
            Err(SendError::InsecureRemoteTransport)
        ));
    }

    #[tokio::test]
    async fn restored_public_http_transfer_refuses_before_sending_auth() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = DriverConfig::new(TempStore::new(dir.path().join("tmp"))).expect("config");
        let auth = RequestAuth::new("Authorization", "MediaBrowser Token=secret").expect("auth");
        let job = DownloadJob::new();
        let transfer = Transfer::restored(
            "http://203.0.113.8:8096/Items/abc/Download".to_owned(),
            job,
            None,
        );
        assert_eq!(transfer.http_policy, InsecureHttpPolicy::LocalNetworkOnly);
        assert!(matches!(
            transfer.send(&cfg, Some(&auth), None).await,
            Err(SendError::InsecureRemoteTransport)
        ));
    }

    #[test]
    fn explicit_remote_http_source_policy_reaches_transfer() {
        let source = source_with("http://media.example", InsecureHttpPolicy::AllowRemote)
            .expect("explicit remote HTTP opt-in");
        let transfer = Transfer::from_source(&source);
        let url = Url::parse(&transfer.url).expect("URL");
        assert_eq!(transfer.http_policy, InsecureHttpPolicy::AllowRemote);
        assert!(validate_transport(&url, transfer.http_policy).is_ok());
    }

    #[test]
    fn loopback_plain_http_is_accepted() {
        for base in [
            "http://127.0.0.1:8096/",
            "http://localhost:8096",
            "http://jellyfin.localhost:8096",
            "http://[::1]:8096",
        ] {
            source_with(base, InsecureHttpPolicy::LocalNetworkOnly).expect(base);
        }
    }

    #[test]
    fn private_and_link_local_plain_http_is_accepted() {
        for base in [
            "http://10.0.0.5:8096",
            "http://172.16.4.2",
            "http://192.168.1.10:8096",
            "http://169.254.10.20:8096",
            "http://[fd00::1]:8096",
            "http://[fe80::1]:8096",
        ] {
            source_with(base, InsecureHttpPolicy::LocalNetworkOnly).expect(base);
        }
    }

    #[test]
    fn public_plain_http_is_refused_by_default() {
        for base in [
            "http://media.example",
            "http://198.51.100.7:8096",
            "http://nas.local",
        ] {
            assert!(
                matches!(
                    source_with(base, InsecureHttpPolicy::LocalNetworkOnly),
                    Err(DriverError::InsecureRemoteTransport)
                ),
                "{base} must be refused"
            );
            assert!(
                matches!(
                    OriginalFileSource::new(base, "abc-1"),
                    Err(DriverError::InsecureRemoteTransport)
                ),
                "{base} must be refused by the default constructor"
            );
        }
    }

    #[test]
    fn public_plain_http_is_accepted_only_with_the_explicit_opt_in() {
        let source = source_with(
            "http://media.example/jellyfin",
            InsecureHttpPolicy::AllowRemote,
        )
        .expect("explicit opt-in");
        assert_eq!(
            source.url(),
            "http://media.example/jellyfin/Items/abc-1/Download"
        );
    }

    #[test]
    fn public_https_is_accepted_without_the_opt_in() {
        let source = source_with(
            "https://media.example/jellyfin",
            InsecureHttpPolicy::LocalNetworkOnly,
        )
        .expect("public HTTPS");
        assert_eq!(
            source.url(),
            "https://media.example/jellyfin/Items/abc-1/Download"
        );
    }

    #[test]
    fn the_opt_in_does_not_allow_user_info_query_or_fragment() {
        let token_base = format!("http://{}@media.example", "token=x");
        let api_key_base = format!("{}?{}{}abc", "http://media.example/", "api_key", "=");
        for base in [
            token_base.as_str(),
            api_key_base.as_str(),
            "http://media.example/#frag",
        ] {
            assert!(
                matches!(
                    source_with(base, InsecureHttpPolicy::AllowRemote),
                    Err(DriverError::BaseUrlNotPlain)
                ),
                "{base} must stay refused under the opt-in"
            );
        }
    }
}

#[cfg(test)]
mod redirect_tests {
    use reqwest::Url;

    use super::redirect_stays_on_origin;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("test URL")
    }

    #[test]
    fn same_scheme_host_and_port_stays_on_origin() {
        let original = url("https://media.example/Items/a/Download");
        assert!(redirect_stays_on_origin(
            &original,
            &url("https://media.example/other")
        ));
        assert!(redirect_stays_on_origin(
            &original,
            &url("https://media.example:443/other")
        ));
    }

    #[test]
    fn different_host_leaves_origin() {
        let original = url("https://media.example/Items/a/Download");
        assert!(!redirect_stays_on_origin(
            &original,
            &url("https://cdn.example/Items/a/Download")
        ));
        assert!(!redirect_stays_on_origin(
            &original,
            &url("https://media.example.evil/Items/a/Download")
        ));
    }

    #[test]
    fn different_port_leaves_origin() {
        let original = url("https://media.example/Items/a/Download");
        assert!(!redirect_stays_on_origin(
            &original,
            &url("https://media.example:8920/Items/a/Download")
        ));
    }

    #[test]
    fn different_scheme_leaves_origin() {
        let original = url("https://media.example/Items/a/Download");
        assert!(!redirect_stays_on_origin(
            &original,
            &url("http://media.example/Items/a/Download")
        ));
    }
}

#[cfg(test)]
mod durability_boundary_tests {
    use super::{SYNC_BATCH_BYTES, SYNC_CHUNK_BYTES, SYNC_EARLY_BYTES, next_sync_unit};

    #[test]
    fn default_cadence_keeps_early_progress_then_batches_on_megabyte_boundaries() {
        assert_eq!(
            next_sync_unit(0, SYNC_CHUNK_BYTES, SYNC_BATCH_BYTES),
            SYNC_CHUNK_BYTES as u64
        );
        assert_eq!(
            next_sync_unit(SYNC_CHUNK_BYTES as u64, SYNC_CHUNK_BYTES, SYNC_BATCH_BYTES),
            SYNC_CHUNK_BYTES as u64
        );
        assert_eq!(
            next_sync_unit(SYNC_EARLY_BYTES, SYNC_CHUNK_BYTES, SYNC_BATCH_BYTES),
            SYNC_BATCH_BYTES as u64 - SYNC_EARLY_BYTES
        );
        assert_eq!(
            next_sync_unit(SYNC_BATCH_BYTES as u64, SYNC_CHUNK_BYTES, SYNC_BATCH_BYTES),
            SYNC_BATCH_BYTES as u64
        );
        assert_eq!(
            next_sync_unit(
                SYNC_BATCH_BYTES as u64 + 1,
                SYNC_CHUNK_BYTES,
                SYNC_BATCH_BYTES
            ),
            SYNC_BATCH_BYTES as u64 - 1
        );
    }

    #[test]
    fn custom_smaller_chunk_keeps_early_units_and_custom_batch_afterwards() {
        let chunk = 64 * 1024;
        let batch = 1024 * 1024;
        assert_eq!(next_sync_unit(0, chunk, batch), chunk as u64);
        assert_eq!(next_sync_unit(448 * 1024, chunk, batch), chunk as u64);
        assert_eq!(next_sync_unit(512 * 1024, chunk, batch), 512 * 1024);
        assert_eq!(next_sync_unit(batch as u64, chunk, batch), batch as u64);
    }

    #[test]
    fn batch_not_larger_than_chunk_uses_the_batch_boundary_from_zero() {
        let chunk = 256 * 1024;
        let batch = 128 * 1024;
        assert_eq!(next_sync_unit(0, chunk, batch), batch as u64);
        assert_eq!(next_sync_unit(64 * 1024, chunk, batch), 64 * 1024);
        assert_eq!(next_sync_unit(0, 0, 0), 1);
    }
}

#[cfg(test)]
mod content_range_tests {
    use super::{parse_content_range, parse_unsatisfied_total};

    #[test]
    fn parse_content_range_accepts_case_insensitive_bytes_unit() {
        assert_eq!(parse_content_range("bytes 0-9/10"), Some((0, 9, 10)));
        assert_eq!(parse_content_range("Bytes 0-9/10"), Some((0, 9, 10)));
        assert_eq!(parse_content_range("BYTES 5-15/20"), Some((5, 15, 20)));
        assert_eq!(parse_content_range("  bYtEs  1-2/3  "), Some((1, 2, 3)));
    }

    #[test]
    fn parse_content_range_rejects_other_units_and_malformed_values() {
        assert_eq!(parse_content_range("kilobytes 0-9/10"), None);
        assert_eq!(parse_content_range("bytes */10"), None);
        assert_eq!(parse_content_range("bytes 0-9/*"), None);
        assert_eq!(parse_content_range("bytes0-9/10"), None);
    }

    #[test]
    fn parse_unsatisfied_total_accepts_case_insensitive_bytes_unit() {
        assert_eq!(parse_unsatisfied_total("bytes */10"), Some(10));
        assert_eq!(parse_unsatisfied_total("Bytes */10"), Some(10));
        assert_eq!(parse_unsatisfied_total("BYTES */42"), Some(42));
        assert_eq!(parse_unsatisfied_total("  bYtEs  */7  "), Some(7));
    }

    #[test]
    fn parse_unsatisfied_total_rejects_other_units_and_malformed_values() {
        assert_eq!(parse_unsatisfied_total("kilobytes */10"), None);
        assert_eq!(parse_unsatisfied_total("bytes 0-9/10"), None);
        assert_eq!(parse_unsatisfied_total("bytes */*"), None);
        assert_eq!(parse_unsatisfied_total("bytes*/10"), None);
    }
}
