//! Download manager for one profile: the set of download jobs, keyed by item ID.
//!
//! The manager starts a job from a session's authorization, and offers `list`, `pause` and
//! `resume`. Each transfer runs on its own thread with a current-thread runtime, so no public
//! method waits for network I/O.
//!
//! The job list is one JSON file in the downloads folder that the caller passes to
//! [`DownloadManager::open`] (see [`JOB_LIST_FILE`]). An entry holds the item ID, the server
//! and user IDs and the job's [`PersistedDownload`] record. It never holds the token, the
//! `Authorization` header or the upstream URL. The URL is rebuilt from the base URL the caller
//! passes to `start` and `resume`. Both validate the base URL with the driver's default
//! transport policy: a plain-HTTP base is accepted only for loopback, private-network and
//! link-local hosts. The explicit [`crate::driver::InsecureHttpPolicy::AllowRemote`] opt-in is
//! not wired through this manager.
//!
//! Item IDs are unique only inside one server, and one server can have several users with
//! different library access. A job therefore records its [`DownloadOwner`] (server and user),
//! and playback admission takes the owner the caller is acting for. A job with no saved user
//! is refused, never assigned to whoever asks. The downloads folder is the profile boundary:
//! two profiles have separate folders and separate job lists.
//!
//! A transfer owns its job while it runs, so [`JobView::running`] is true and the other fields
//! show what the transfer last returned. Live byte progress is not reported here.
//!
//! Recovery: a process crash keeps the OS page cache and the last atomic snapshot is visible;
//! a power loss can lose a Windows directory rename. The next `open` keeps the newer record and
//! ignores an older one. A terminal snapshot is never cleared before the job list proves the
//! result; a list-save error is retrievable from [`Self::take_background_error`]. Corrupt
//! partial files are kept in the bounded `quarantine` folder instead of being deleted.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use jellyfin_api::SessionAuthorization;
use kattri_client_core::downloads::{DownloadJob, DownloadState};
#[cfg(windows)]
use kattri_platform::WindowsDiskSpace;
use serde::{Deserialize, Serialize};

use crate::driver::{
    DriverConfig, DriverError, FailureReason, OriginalFileRequest, Outcome, RequestAuth, Transfer,
    TransferProgress,
};
use crate::fs::{FsError, QUARANTINE_SUBDIR, QuarantineStore, TempStore};
use crate::messages::Notice;
use crate::persist::{PersistError, PersistedDownload};
use crate::verify::{ContentDigest, DigestCheck, Verification};

/// Name of the job list file inside the downloads folder.
pub const JOB_LIST_FILE: &str = "download-jobs.json";
/// The only job list format this build reads or writes.
pub const JOB_LIST_VERSION: u32 = 1;
/// A larger job list is treated as corrupt. One record is a few hundred bytes.
const MAX_LIST_BYTES: u64 = 1024 * 1024;
/// Longest accepted item or server ID. Jellyfin IDs are 32 hex digits, sometimes with dashes.
const MAX_ID_CHARS: usize = 64;
/// Temp files live in this folder under the downloads folder (the M2-13 layout).
const TEMP_SUBDIR: &str = "tmp";
/// How many numbered `.corrupt` names are tried before giving up.
const MAX_CORRUPT_NAMES: u32 = 100;

#[derive(Debug, thiserror::Error)]
pub enum ManagerError {
    #[error("download folder or job list could not be read or written: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error(transparent)]
    Persist(#[from] PersistError),
    #[error("job list could not be encoded")]
    Encode,
    #[error("job list is too large to write")]
    ListTooLarge,
    #[error("server ID must be 1 to 64 ASCII letters, digits or '-'")]
    InvalidServerId,
    #[error("user ID must be 1 to 64 ASCII letters, digits or '-'")]
    InvalidUserId,
    #[error("this item already has an active or completed download")]
    AlreadyTracked,
    #[error("no download exists for this item")]
    UnknownItem,
    #[error("this download is already running")]
    AlreadyRunning,
    #[error("this download is not running and cannot be paused")]
    NotPausable,
    #[error("this download cannot be resumed from its current state")]
    NotResumable,
    #[error("this download belongs to a different server")]
    ServerMismatch,
    #[error("this download belongs to a different user")]
    UserMismatch,
    #[error("this download has no saved user, so its owner cannot be proven")]
    OwnerUnknown,
    #[error("the transfer thread could not be started")]
    ThreadStart,
    #[error("this downloads folder is already open in another instance")]
    AlreadyOpen,
}

/// The server and user that own a saved download.
///
/// A Jellyfin item ID is unique only inside one server, and one server can have several
/// users with different library access. Both parts are therefore required, and both are
/// validated like the IDs in the job list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadOwner {
    server_id: String,
    user_id: String,
}

impl DownloadOwner {
    /// Builds a validated owner. The caller takes both IDs from the live session, or from
    /// the saved row when there is no session.
    pub fn new(
        server_id: impl Into<String>,
        user_id: impl Into<String>,
    ) -> Result<Self, ManagerError> {
        let server_id = server_id.into();
        let user_id = user_id.into();
        if !is_valid_id(&server_id) {
            return Err(ManagerError::InvalidServerId);
        }
        if !is_valid_id(&user_id) {
            return Err(ManagerError::InvalidUserId);
        }
        Ok(Self { server_id, user_id })
    }

    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }
}

/// Quick pre-departure readiness status for a saved download row.
///
/// Computed from the saved job state and a metadata check on the managed local artifact (no
/// network access). Full SHA-256 verification still runs in [`DownloadManager::playable_download`]
/// when the user presses Play.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OfflineReadiness {
    /// File is present on disk with the expected size and passed server checksum verification.
    ReadyVerified { bytes: u64 },
    /// File is present on disk with the expected size (no server checksum was provided).
    ReadyLocalOnly { bytes: u64 },
    /// Job is marked committed, but the local file is missing or unreadable.
    MissingOnDisk,
    /// Job is marked committed, but the local file size no longer matches the recorded length.
    SizeMismatch,
    /// Job is queued, downloading, paused, verifying, cancelled, or failed.
    #[default]
    NotComplete,
}

/// What the UI shows for one job. Copied out of the manager, so it holds no handles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobView {
    pub item_id: String,
    /// The server that started this job. Saved across restarts.
    pub server_id: String,
    /// The user that started this job, or `None` for a job saved before user
    /// ownership was recorded.
    pub user_id: Option<String>,
    /// The state the transfer last returned. While `running`, the live state is not visible.
    pub state: DownloadState,
    pub running: bool,
    pub durable_offset: u64,
    pub expected_total_length: Option<u64>,
    pub notice: Option<Notice>,
    pub verification: Option<Verification>,
    pub readiness: OfflineReadiness,
    pub failure: Option<FailureReason>,
}

/// A completed download available for local handoff.
///
/// The path currently points into the manager's temporary store and retains its `.part`
/// suffix. The caller must treat it as a managed artifact, not choose its final filename.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedArtifact {
    pub path: PathBuf,
    pub verification: Verification,
    /// Local digest saved by the committing transfer or restored from the job list.
    /// `None` for an older job that has none: no local integrity evidence, which never
    /// means the server verified it.
    pub content_digest: Option<ContentDigest>,
}

/// A committed download that passed the offline playback checks.
///
/// The path is the manager's managed temp file (still with its `.part` suffix), so the caller
/// treats it as an artifact and never chooses a final filename. Resolving it reads only this
/// profile's downloads folder: no server address, session or credential is involved, which is
/// what lets it work while disconnected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlayableDownload {
    pub item_id: String,
    /// The saved server owner of these bytes.
    pub server_id: String,
    /// The saved user owner of these bytes.
    pub user_id: String,
    pub path: PathBuf,
    pub verification: Verification,
    /// Local digest that was checked, when one was available. `None` means the file played
    /// with no local integrity evidence; it never means the server verified it.
    pub content_digest: Option<ContentDigest>,
    pub length: u64,
}

/// Why a saved download cannot be played offline.
///
/// The variants are distinct so the caller can give an explicit reason instead of treating
/// every refusal as "not ready". They carry no path, URL, token or server name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PlaybackRefusal {
    #[error("no download exists for this item")]
    UnknownItem,
    #[error("the download is still running")]
    Running,
    #[error("the download is not complete (state {state:?})")]
    Incomplete { state: DownloadState },
    #[error("the downloaded file is missing")]
    MissingFile,
    #[error("the downloaded file is damaged")]
    CorruptFile,
    #[error("the downloaded file is outside this profile")]
    OutsideProfile,
    #[error("this download belongs to a different server")]
    ServerMismatch,
    #[error("this download belongs to a different user")]
    UserMismatch,
    #[error("this download has no saved user, so its owner cannot be proven")]
    OwnerUnknown,
}

/// One job as the manager keeps it in memory.
struct Entry {
    server_id: String,
    /// `None` only for a job saved before user ownership was recorded.
    user_id: Option<String>,
    job: DownloadJob,
    temp_name: Option<String>,
    notice: Option<Notice>,
    verification: Option<Verification>,
    content_digest: Option<ContentDigest>,
    failure: Option<FailureReason>,
    /// Set while a transfer thread owns the job. Requesting a pause sets this flag.
    pause: Option<Arc<AtomicBool>>,
    progress: Option<TransferProgress>,
}

struct Shared {
    list_path: PathBuf,
    jobs: BTreeMap<String, Entry>,
    /// The last error a transfer thread hit that the caller could not see at the time.
    background_error: Option<ManagerError>,
}

/// Owns the download jobs of one profile. Methods take `&self`, so the UI can call them
/// from its own thread while transfers run in the background.
pub struct DownloadManager {
    shared: Arc<Mutex<Shared>>,
    driver: DriverConfig,
    recovered: Option<PathBuf>,
    dir: PathBuf,
    _instance_lock: File,
}

impl DownloadManager {
    /// Opens the downloads folder `dir`, creating it and its `tmp` folder if needed, and loads
    /// the job list. A job list that cannot be parsed or fails validation is renamed to
    /// `download-jobs.json.corrupt` (or a numbered name), and the manager starts empty. The
    /// renamed path is available from [`Self::recovered_list`].
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, ManagerError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("downloads.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(ManagerError::AlreadyOpen),
            Err(std::fs::TryLockError::Error(error)) => return Err(ManagerError::Io(error)),
        }
        let store = TempStore::new(dir.join(TEMP_SUBDIR));
        store.ensure_dir()?;
        let quarantine = QuarantineStore::new(dir.join(QUARANTINE_SUBDIR));
        let list_path = dir.join(JOB_LIST_FILE);
        let (mut jobs, recovered) = load_list(&list_path)?;
        // A crash between job-list writes leaves a newer per-job snapshot on disk. Apply it
        // so a restart resumes from the last durable offset instead of re-downloading.
        restore_snapshots(&dir, &mut jobs);
        let sweep_error = sweep_orphans(&dir, &store, &jobs)
            .err()
            .map(ManagerError::Io);
        // Retention is enforced on every open, so a crash between quarantines cannot leave
        // the folder over its count or byte bounds.
        let quarantine_error = quarantine.prune().err().map(ManagerError::Fs);
        let mut driver = with_volume_check(DriverConfig::new(store)?);
        driver.quarantine = Some(quarantine);
        Ok(Self {
            shared: Arc::new(Mutex::new(Shared {
                list_path,
                jobs,
                background_error: sweep_error.or(quarantine_error),
            })),
            driver,
            recovered,
            dir,
            _instance_lock: lock,
        })
    }

    /// The renamed copy of a job list that could not be used, if `open` found one.
    pub fn recovered_list(&self) -> Option<&Path> {
        self.recovered.as_deref()
    }

    /// Starts a new download of `item_id` from `base` (the server root URL), owned by
    /// `owner`. Returns once the job is saved as `Queued` and its thread is started,
    /// without waiting for network I/O.
    ///
    /// An item with a running, paused or completed job is refused. A failed job is replaced.
    pub fn start(
        &self,
        owner: &DownloadOwner,
        base: &str,
        item_id: &str,
        auth: &SessionAuthorization,
    ) -> Result<(), ManagerError> {
        let OriginalFileRequest {
            source,
            auth: request_auth,
        } = OriginalFileRequest::new(base, item_id, auth)?;
        let transfer = Transfer::from_source(&source);
        let shared = lock(&self.shared);
        if shared
            .jobs
            .get(item_id)
            .is_some_and(|entry| entry.job.snapshot().state != DownloadState::Failed)
        {
            return Err(ManagerError::AlreadyTracked);
        }
        if shared.jobs.contains_key(item_id) {
            // Only a Failed job can be replaced. Its bytes were already removed by the
            // driver, so the old terminal snapshot carries no recovery data. Clear it
            // before saving the new list: a crash between the two leaves a Failed list
            // entry with no stale snapshot to resurrect it on the next open.
            crate::persist::clear(&snapshot_path(&self.dir, item_id))?;
        }
        let entry = Entry {
            server_id: owner.server_id.clone(),
            user_id: Some(owner.user_id.clone()),
            job: DownloadJob::new(),
            temp_name: None,
            notice: None,
            verification: None,
            content_digest: None,
            failure: None,
            pause: Some(transfer.pause_handle()),
            progress: Some(transfer.progress_handle()),
        };
        self.launch(shared, item_id, entry, transfer, request_auth)
    }

    /// Asks a running download to pause. The transfer flushes and stops at its next check,
    /// and the state becomes `Paused` at that point; until then [`JobView::running`] stays
    /// true. Pausing a job that is already paused and idle succeeds without effect.
    pub fn pause(&self, item_id: &str) -> Result<(), ManagerError> {
        let shared = lock(&self.shared);
        let entry = shared.jobs.get(item_id).ok_or(ManagerError::UnknownItem)?;
        if let Some(flag) = &entry.pause {
            flag.store(true, Ordering::SeqCst);
            return Ok(());
        }
        if entry.job.snapshot().state == DownloadState::Paused {
            return Ok(());
        }
        Err(ManagerError::NotPausable)
    }

    /// Resumes a paused, sign-in-blocked, restored-queued or completed-body (`Verifying`)
    /// download from its durable offset.
    ///
    /// `base` and `auth` come from the caller because neither is saved. `owner` must match
    /// the server and user the job was started with, so a download is never resumed against
    /// another server or for another user.
    pub fn resume(
        &self,
        owner: &DownloadOwner,
        base: &str,
        item_id: &str,
        auth: &SessionAuthorization,
    ) -> Result<(), ManagerError> {
        let OriginalFileRequest {
            source,
            auth: request_auth,
        } = OriginalFileRequest::new(base, item_id, auth)?;
        let shared = lock(&self.shared);
        let entry = shared.jobs.get(item_id).ok_or(ManagerError::UnknownItem)?;
        if entry.server_id != owner.server_id {
            return Err(ManagerError::ServerMismatch);
        }
        match entry.user_id.as_deref() {
            Some(saved) if saved == owner.user_id => {}
            Some(_) => return Err(ManagerError::UserMismatch),
            None => return Err(ManagerError::OwnerUnknown),
        }
        if entry.pause.is_some() {
            return Err(ManagerError::AlreadyRunning);
        }
        if !matches!(
            entry.job.snapshot().state,
            DownloadState::Queued
                | DownloadState::Paused
                | DownloadState::NeedsAuth
                | DownloadState::Verifying
        ) {
            return Err(ManagerError::NotResumable);
        }
        let transfer = Transfer::restored(
            source.url().to_owned(),
            entry.job.clone(),
            entry.temp_name.clone(),
        );
        let resumed = Entry {
            server_id: entry.server_id.clone(),
            user_id: entry.user_id.clone(),
            job: entry.job.clone(),
            temp_name: entry.temp_name.clone(),
            notice: None,
            verification: None,
            content_digest: None,
            failure: None,
            pause: Some(transfer.pause_handle()),
            progress: Some(transfer.progress_handle()),
        };
        self.launch(shared, item_id, resumed, transfer, request_auth)
    }

    fn inspect_offline_readiness(
        &self,
        state: DownloadState,
        running: bool,
        expected: Option<u64>,
        durable_offset: u64,
        temp_name: Option<&str>,
        verification: Option<Verification>,
    ) -> OfflineReadiness {
        if running || state != DownloadState::Committed {
            return OfflineReadiness::NotComplete;
        }
        let Some(expected_len) = expected.filter(|&len| len > 0 && len == durable_offset) else {
            return OfflineReadiness::SizeMismatch;
        };
        let Some(temp_name) = temp_name else {
            return OfflineReadiness::MissingOnDisk;
        };
        let Ok(path) = TempStore::new(self.dir.join(TEMP_SUBDIR)).existing_path(temp_name) else {
            return OfflineReadiness::MissingOnDisk;
        };
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return OfflineReadiness::MissingOnDisk;
        };
        if !meta.file_type().is_file() {
            return OfflineReadiness::MissingOnDisk;
        }
        if meta.len() != expected_len {
            return OfflineReadiness::SizeMismatch;
        }
        match verification {
            Some(Verification::Verified) => OfflineReadiness::ReadyVerified {
                bytes: expected_len,
            },
            Some(Verification::Unverified) | None => OfflineReadiness::ReadyLocalOnly {
                bytes: expected_len,
            },
        }
    }

    /// Every job, sorted by item ID.
    pub fn list(&self) -> Vec<JobView> {
        let shared = lock(&self.shared);
        shared
            .jobs
            .iter()
            .map(|(item_id, entry)| {
                let snapshot = entry
                    .progress
                    .as_ref()
                    .and_then(|progress| progress.lock().ok()?.clone())
                    .unwrap_or_else(|| entry.job.snapshot().clone());
                let running = entry.pause.is_some();
                let readiness = self.inspect_offline_readiness(
                    snapshot.state,
                    running,
                    snapshot.expected_total_length,
                    snapshot.durable_offset,
                    entry.temp_name.as_deref(),
                    entry.verification,
                );
                JobView {
                    item_id: item_id.clone(),
                    server_id: entry.server_id.clone(),
                    user_id: entry.user_id.clone(),
                    state: snapshot.state,
                    running,
                    durable_offset: snapshot.durable_offset,
                    expected_total_length: snapshot.expected_total_length,
                    notice: entry.notice,
                    verification: entry.verification,
                    readiness,
                    failure: entry.failure,
                }
            })
            .collect()
    }

    /// Returns a completed artifact only after its job committed and its temp file is still a
    /// regular file. Incomplete jobs, and legacy completed jobs without a saved verification
    /// result, return `Ok(None)`.
    pub fn committed_artifact(
        &self,
        item_id: &str,
    ) -> Result<Option<CommittedArtifact>, ManagerError> {
        let shared = lock(&self.shared);
        let entry = shared.jobs.get(item_id).ok_or(ManagerError::UnknownItem)?;
        if entry.job.snapshot().state != DownloadState::Committed || entry.pause.is_some() {
            return Ok(None);
        }
        let Some(verification) = entry.verification else {
            return Ok(None);
        };
        let Some(temp_name) = entry.temp_name.as_deref() else {
            return Ok(None);
        };
        let path = TempStore::new(self.dir.join(TEMP_SUBDIR)).existing_path(temp_name)?;
        Ok(Some(CommittedArtifact {
            path,
            verification,
            content_digest: entry.content_digest.clone(),
        }))
    }

    /// Resolves a committed, verified download for offline playback.
    ///
    /// This is the strict counterpart of [`Self::committed_artifact`]: every refusal has an
    /// explicit reason instead of `Ok(None)`. A job is playable only when it is not running,
    /// its saved owner is exactly `owner`, its state is `Committed`, a verification result was
    /// saved, its recorded total equals its durable offset, its temp file is a regular
    /// non-link file of exactly that length, and the resolved file is still beneath this
    /// manager's downloads folder.
    ///
    /// No server request and no credential access happen here; the method takes no server
    /// address and no authorization. That is the offline guarantee, and it is also why the
    /// returned path is scoped to the profile that opened this manager. `owner` is the live
    /// session's owner when signed in, or the saved row's owner when signed out. A job without
    /// a saved user is refused with [`PlaybackRefusal::OwnerUnknown`]; it is never assigned to
    /// the caller.
    pub fn playable_download(
        &self,
        item_id: &str,
        owner: &DownloadOwner,
    ) -> Result<PlayableDownload, PlaybackRefusal> {
        // Copy what the checks need, then release the manager lock before touching disk.
        let (verification, content_digest, temp_name, expected, server_id, user_id) = {
            let shared = lock(&self.shared);
            let entry = shared
                .jobs
                .get(item_id)
                .ok_or(PlaybackRefusal::UnknownItem)?;
            if entry.server_id != owner.server_id {
                return Err(PlaybackRefusal::ServerMismatch);
            }
            let user_id = match entry.user_id.as_deref() {
                Some(saved) if saved == owner.user_id => saved.to_owned(),
                Some(_) => return Err(PlaybackRefusal::UserMismatch),
                None => return Err(PlaybackRefusal::OwnerUnknown),
            };
            if entry.pause.is_some() {
                return Err(PlaybackRefusal::Running);
            }
            let snapshot = entry.job.snapshot();
            if snapshot.state != DownloadState::Committed {
                return Err(PlaybackRefusal::Incomplete {
                    state: snapshot.state,
                });
            }
            // A legacy completed job without a saved verification result cannot prove it
            // was checked, and a committed job always has total == offset.
            let (Some(verification), Some(temp_name), Some(expected)) = (
                entry.verification,
                entry.temp_name.clone(),
                snapshot.expected_total_length,
            ) else {
                return Err(PlaybackRefusal::Incomplete {
                    state: snapshot.state,
                });
            };
            if expected != snapshot.durable_offset {
                return Err(PlaybackRefusal::Incomplete {
                    state: snapshot.state,
                });
            }
            let content_digest = entry.content_digest.clone();
            (
                verification,
                content_digest,
                temp_name,
                expected,
                entry.server_id.clone(),
                user_id,
            )
        };
        let store = TempStore::new(self.dir.join(TEMP_SUBDIR));
        let path = match store.existing_path(temp_name.as_str()) {
            Ok(path) => path,
            Err(FsError::Missing) => return Err(PlaybackRefusal::MissingFile),
            // A leaf link, a directory or a malformed name is damage, not a missing file.
            Err(_) => return Err(PlaybackRefusal::CorruptFile),
        };
        ensure_beneath(&self.dir, &path)?;
        let length = fs::metadata(&path)
            .map_err(|_| PlaybackRefusal::MissingFile)?
            .len();
        if length == 0 || length != expected {
            return Err(PlaybackRefusal::CorruptFile);
        }
        if let Some(digest) = &content_digest {
            // A stored digest is evidence only while it still describes these bytes. A
            // mismatch or an unreadable file is local corruption; it never changes
            // `verification`, which is the server's status.
            match digest.check(&path) {
                Ok(DigestCheck::Match) => {}
                Ok(DigestCheck::Mismatch) | Err(_) => return Err(PlaybackRefusal::CorruptFile),
            }
        }
        Ok(PlayableDownload {
            item_id: item_id.to_owned(),
            server_id,
            user_id,
            path,
            verification,
            content_digest,
            length,
        })
    }

    /// Returns and clears the error from a transfer thread that could not be reported when it
    /// happened, such as a failed job-list save after a transfer finished. The caller must
    /// drain this after every transfer so the error reaches the UI even when list polling
    /// has stopped.
    pub fn take_background_error(&self) -> Option<ManagerError> {
        lock(&self.shared).background_error.take()
    }

    /// Saves the new entry and starts its thread. The caller holds the lock, which is released
    /// when this returns. A thread cannot reach its completion update before then.
    fn launch(
        &self,
        mut shared: MutexGuard<'_, Shared>,
        item_id: &str,
        entry: Entry,
        transfer: Transfer,
        auth: RequestAuth,
    ) -> Result<(), ManagerError> {
        let previous = shared.jobs.insert(item_id.to_owned(), entry);
        if let Err(error) = save_list(&shared) {
            restore(&mut shared, item_id, previous);
            return Err(error);
        }
        let owner = Arc::clone(&self.shared);
        let mut cfg = self.driver.clone();
        // The driver writes the durable offset here after each coalesced durability batch,
        // which is what survives a crash between job-list saves.
        cfg.snapshot_path = Some(snapshot_path(&self.dir, item_id));
        let thread_item = item_id.to_owned();
        let spawned = thread::Builder::new()
            .name("kattri-download".to_owned())
            .spawn(move || run_transfer(owner, thread_item, transfer, cfg, auth));
        if spawned.is_err() {
            restore(&mut shared, item_id, previous);
            save_list(&shared)?;
            return Err(ManagerError::ThreadStart);
        }
        Ok(())
    }
}

/// Runs one transfer to a stop and writes what it returned back into the job map.
fn run_transfer(
    owner: Arc<Mutex<Shared>>,
    item_id: String,
    mut transfer: Transfer,
    cfg: DriverConfig,
    auth: RequestAuth,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            // Nothing ran, so the job keeps its last state and can be resumed again.
            let mut shared = lock(&owner);
            if let Some(entry) = shared.jobs.get_mut(&item_id) {
                entry.pause = None;
                entry.progress = None;
            }
            shared.background_error = Some(ManagerError::ThreadStart);
            return;
        }
    };
    let outcome = runtime.block_on(transfer.run(&cfg, Some(&auth)));

    let mut shared = lock(&owner);
    if let Some(entry) = shared.jobs.get_mut(&item_id) {
        entry.job = transfer.job().clone();
        entry.temp_name = transfer.temp_name().map(str::to_owned);
        entry.notice = transfer.notice();
        entry.verification = transfer.verification();
        entry.content_digest = transfer.content_digest().cloned();
        entry.failure = match outcome {
            Outcome::Failed(reason) => Some(reason),
            Outcome::Committed | Outcome::Paused | Outcome::NeedsAuth => None,
        };
        entry.pause = None;
        entry.progress = None;
    }
    if let Err(error) = save_list(&shared) {
        shared.background_error = Some(error);
    }
    // The terminal snapshot is the crash-recovery result. Never clear it: the job list
    // already carries the same terminal state, and removing the snapshot could destroy
    // the only durable proof if the list write were later found incomplete.
}

/// Refuses a fresh temp file when the volume cannot hold the file (M3-09). Only the Windows
/// volume check exists, so other platforms run without it until one is added.
#[cfg(windows)]
fn with_volume_check(mut driver: DriverConfig) -> DriverConfig {
    driver.disk_space = Some(Arc::new(WindowsDiskSpace));
    driver
}

#[cfg(not(windows))]
fn with_volume_check(driver: DriverConfig) -> DriverConfig {
    driver
}

/// Per-job crash snapshot beside the job list. The driver writes it after each coarse
/// durability batch and on every pause, completion or time-based flush.
fn snapshot_path(dir: &Path, item_id: &str) -> PathBuf {
    dir.join(format!("{item_id}.download.json"))
}

/// Refuses an artifact whose real parent is not inside this profile's downloads folder.
///
/// The leaf is already opened without following a link. This resolves the parent so a
/// junction or directory symlink cannot redirect playback to another profile's bytes.
/// It is a pathname check, not a sandbox against a local attacker who races replacements.
fn ensure_beneath(root: &Path, path: &Path) -> Result<(), PlaybackRefusal> {
    let root = root
        .canonicalize()
        .map_err(|_| PlaybackRefusal::CorruptFile)?;
    let parent = path
        .parent()
        .ok_or(PlaybackRefusal::CorruptFile)?
        .canonicalize()
        .map_err(|_| PlaybackRefusal::CorruptFile)?;
    if parent.starts_with(&root) {
        Ok(())
    } else {
        Err(PlaybackRefusal::OutsideProfile)
    }
}

/// Overlay a newer per-job snapshot onto the loaded job list so an interrupted transfer resumes
/// from its last durable offset instead of from zero.
fn restore_snapshots(dir: &Path, jobs: &mut BTreeMap<String, Entry>) {
    for (item_id, entry) in jobs.iter_mut() {
        let Ok(record) = crate::persist::load(&snapshot_path(dir, item_id)) else {
            continue;
        };
        let verification = record.verification;
        let Ok((job, temp_name)) = record.into_job() else {
            continue;
        };
        let restored_state = job.snapshot().state;
        let restored_offset = job.snapshot().durable_offset;
        if restored_state == DownloadState::Cancelled
            || (restored_state == DownloadState::Committed && verification.is_none())
        {
            continue;
        }
        // A terminal snapshot from a crash before the list save is authoritative. Offset
        // cannot identify attempts: a valid newer failure may legitimately have fewer
        // durable bytes than an earlier terminal entry, so a terminal snapshot wins on
        // state, not on offset. `start` clears the old snapshot before saving a new list,
        // which prevents a stale terminal snapshot from outliving its attempt.
        // A non-terminal snapshot may only advance the durable offset, never replace a
        // terminal job.
        let restoring_terminal = matches!(
            restored_state,
            DownloadState::Committed | DownloadState::Failed
        );
        let entry_terminal = matches!(
            entry.job.snapshot().state,
            DownloadState::Committed | DownloadState::Failed
        );
        if !restoring_terminal
            && (entry_terminal || restored_offset < entry.job.snapshot().durable_offset)
        {
            continue;
        }
        // A snapshot has no failure code. A crash before the list save cannot have added a
        // new reason, so keep the list's reason when the snapshot replaces the job.
        entry.job = job;
        entry.verification = verification;
        if temp_name.is_some() {
            entry.temp_name = temp_name;
        }
    }
}

/// Remove temp files and snapshots not referenced by any loaded job. Orphan `.part` files are
/// discarded through the temp store, so an unexpected symlink or directory is never followed.
fn sweep_orphans(dir: &Path, store: &TempStore, jobs: &BTreeMap<String, Entry>) -> io::Result<()> {
    let referenced: HashSet<&str> = jobs
        .values()
        .filter_map(|entry| entry.temp_name.as_deref())
        .collect();
    let temp_dir = dir.join(TEMP_SUBDIR);
    let mut first_error = None;
    for item in fs::read_dir(&temp_dir)? {
        let entry = match item {
            Ok(entry) => entry,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let file_type = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        if !file_type.is_file() && !file_type.is_symlink() {
            continue;
        }
        if name.ends_with(".part") {
            if !referenced.contains(name)
                && let Err(error) = store.discard_named(name)
            {
                match error {
                    FsError::Io(io_error) if io_error.kind() == io::ErrorKind::NotFound => {}
                    FsError::Io(io_error) => {
                        first_error.get_or_insert(io_error);
                    }
                    _ => {}
                }
            }
        } else if name.ends_with(".part.discarded")
            && let Err(error) = fs::remove_file(entry.path())
            && error.kind() != io::ErrorKind::NotFound
        {
            first_error.get_or_insert(error);
        }
    }
    for item in fs::read_dir(dir)? {
        let entry = match item {
            Ok(entry) => entry,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let file_type = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        if !file_type.is_file() && !file_type.is_symlink() {
            continue;
        }
        let stale_temp = name == format!("{JOB_LIST_FILE}.tmp")
            || name.starts_with(&format!("{JOB_LIST_FILE}.tmp."))
            || name.contains(".download.json.tmp");
        let orphan_snapshot = name.ends_with(".download.json")
            && !name.contains(".download.json.tmp")
            && !jobs.contains_key(name.trim_end_matches(".download.json"));
        if (stale_temp || orphan_snapshot)
            && let Err(error) = fs::remove_file(entry.path())
            && error.kind() != io::ErrorKind::NotFound
        {
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // Every update leaves the map consistent, so a lock poisoned by a panic is still usable.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn restore(shared: &mut Shared, item_id: &str, previous: Option<Entry>) {
    match previous {
        Some(entry) => {
            shared.jobs.insert(item_id.to_owned(), entry);
        }
        None => {
            shared.jobs.remove(item_id);
        }
    }
}

pub(crate) fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_CHARS
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobListFile {
    schema_version: u32,
    jobs: Vec<JobListEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobListEntry {
    item_id: String,
    server_id: String,
    /// Missing in a list written before user ownership was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    record: PersistedDownload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification: Option<Verification>,
    /// Local SHA-256 of the complete file, kept so a restart can still check the bytes.
    /// Absent in older lists: that means no local evidence, never a server verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_digest: Option<ContentDigest>,
    /// Exact failure reason, stored as a code so a restart can show it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_code: Option<String>,
}

impl JobListEntry {
    fn failure(&self) -> Option<FailureReason> {
        self.failure_code
            .as_deref()
            .and_then(crate::messages::failure_from_code)
    }
}

enum Loaded {
    Missing,
    Valid(BTreeMap<String, Entry>),
    Corrupt,
}

fn load_list(path: &Path) -> Result<(BTreeMap<String, Entry>, Option<PathBuf>), ManagerError> {
    match read_list(path)? {
        Loaded::Missing => Ok((BTreeMap::new(), None)),
        Loaded::Valid(jobs) => Ok((jobs, None)),
        Loaded::Corrupt => {
            let moved = move_aside(path)?;
            Ok((BTreeMap::new(), Some(moved)))
        }
    }
}

fn read_list(path: &Path) -> Result<Loaded, ManagerError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Loaded::Missing),
        Err(error) => return Err(ManagerError::Io(error)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_LIST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_LIST_BYTES {
        return Ok(Loaded::Corrupt);
    }
    Ok(match parse_list(&bytes) {
        Some(jobs) => Loaded::Valid(jobs),
        None => Loaded::Corrupt,
    })
}

/// Parses and validates a job list. Any failure, including an unknown format version, a bad
/// ID, a record that fails validation, or a duplicate item, makes the whole file corrupt.
fn parse_list(bytes: &[u8]) -> Option<BTreeMap<String, Entry>> {
    let file: JobListFile = serde_json::from_slice(bytes).ok()?;
    if file.schema_version != JOB_LIST_VERSION {
        return None;
    }
    let mut jobs = BTreeMap::new();
    for entry in file.jobs {
        if !is_valid_id(&entry.item_id) || !is_valid_id(&entry.server_id) {
            return None;
        }
        if entry.user_id.as_deref().is_some_and(|id| !is_valid_id(id)) {
            return None;
        }
        let failure = entry.failure();
        let (job, temp_name) = entry.record.into_job().ok()?;
        // A digest is evidence only for the complete file it was computed from. A value
        // that is malformed or does not cover this record refuses the whole list: treating
        // it as absent would silently downgrade a damaged list to "no local evidence" and
        // still play the bytes.
        let content_digest = match entry.content_digest {
            Some(digest) => {
                digest.validate().ok()?;
                let snapshot = job.snapshot();
                if digest.size() != snapshot.durable_offset
                    || snapshot.expected_total_length != Some(digest.size())
                {
                    return None;
                }
                Some(digest)
            }
            None => None,
        };
        let restored = Entry {
            server_id: entry.server_id,
            user_id: entry.user_id,
            job,
            temp_name,
            notice: None,
            verification: entry.verification,
            content_digest,
            failure,
            pause: None,
            progress: None,
        };
        if jobs.insert(entry.item_id, restored).is_some() {
            return None;
        }
    }
    Some(jobs)
}

/// Writes the whole job list. Each record is validated before encoding, so a value that
/// carries a URL or credential text is refused rather than written.
fn save_list(shared: &Shared) -> Result<(), ManagerError> {
    let file = JobListFile {
        schema_version: JOB_LIST_VERSION,
        jobs: shared
            .jobs
            .iter()
            .map(|(item_id, entry)| JobListEntry {
                item_id: item_id.clone(),
                server_id: entry.server_id.clone(),
                user_id: entry.user_id.clone(),
                record: PersistedDownload::capture(
                    entry.job.snapshot(),
                    entry.temp_name.as_deref(),
                ),
                verification: entry.verification,
                content_digest: entry.content_digest.clone(),
                failure_code: entry.failure.as_ref().map(crate::messages::failure_code),
            })
            .collect(),
    };
    for entry in &file.jobs {
        entry.record.validate()?;
    }
    let bytes = serde_json::to_vec(&file).map_err(|_| ManagerError::Encode)?;
    if bytes.len() as u64 > MAX_LIST_BYTES {
        return Err(ManagerError::ListTooLarge);
    }
    crate::fs::write_atomic(&shared.list_path, &bytes)?;
    Ok(())
}

/// Renames an unusable job list to `<name>.corrupt`, or `<name>.corrupt.<n>` when that name is
/// taken, so an earlier copy is never overwritten.
fn move_aside(path: &Path) -> Result<PathBuf, ManagerError> {
    let base = path.as_os_str().to_owned();
    for attempt in 0..MAX_CORRUPT_NAMES {
        let mut name = base.clone();
        name.push(".corrupt");
        if attempt > 0 {
            name.push(format!(".{attempt}"));
        }
        let destination = PathBuf::from(name);
        if !destination.exists() {
            fs::rename(path, &destination)?;
            return Ok(destination);
        }
    }
    Err(ManagerError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name for the corrupt job list",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::{self, PersistedDownload, PersistedState};
    use kattri_client_core::downloads::DownloadJob;

    fn entry() -> Entry {
        Entry {
            server_id: "server-1".to_owned(),
            user_id: Some("user-1".to_owned()),
            job: DownloadJob::new(),
            temp_name: None,
            notice: None,
            verification: None,
            content_digest: None,
            failure: None,
            pause: None,
            progress: None,
        }
    }

    #[test]
    fn failed_snapshot_recovers_after_interruption_before_list_save() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), entry());
        save_list(&Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("queued list");
        let snapshot = DownloadSnapshot {
            state: DownloadState::Failed,
            validators: Validators::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        let record = PersistedDownload::capture(&snapshot, Some("0123456789abcdef.part"));
        persist::save(&snapshot_path(dir.path(), "item-1"), &record).expect("terminal checkpoint");
        let reopened = DownloadManager::open(dir.path()).expect("reopen");
        assert_eq!(reopened.list()[0].state, DownloadState::Failed);
        assert!(
            reopened
                .committed_artifact("item-1")
                .expect("lookup")
                .is_none()
        );
    }

    #[test]
    fn committed_snapshot_recovers_after_interruption_before_list_save() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let name = "0123456789abcdef.part";
        fs::create_dir_all(dir.path().join(TEMP_SUBDIR)).expect("temp dir");
        fs::write(dir.path().join(TEMP_SUBDIR).join(name), b"abc").expect("bytes");
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), entry());
        let shared = Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        };
        save_list(&shared).expect("queued list");
        let snapshot = DownloadSnapshot {
            state: DownloadState::Committed,
            validators: Validators::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        let mut record = PersistedDownload::capture(&snapshot, Some(name));
        record.verification = Some(Verification::Verified);
        persist::save(&snapshot_path(dir.path(), "item-1"), &record).expect("terminal checkpoint");

        let reopened = DownloadManager::open(dir.path()).expect("reopen");
        let artifact = reopened
            .committed_artifact("item-1")
            .expect("lookup")
            .expect("artifact");
        assert_eq!(artifact.verification, Verification::Verified);
        assert_eq!(fs::read(artifact.path).expect("bytes"), b"abc");
        assert_eq!(reopened.list()[0].state, DownloadState::Committed);
    }

    #[test]
    fn stale_snapshot_cannot_downgrade_committed_list_on_reopen() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        // A stale snapshot from a superseded attempt must not replace the committed list,
        // whether its offset is lower or exactly equal.
        for stale_offset in [1, 3] {
            let dir = tempfile::tempdir().expect("tempdir");
            let snapshot = DownloadSnapshot {
                state: DownloadState::Committed,
                validators: Validators::default(),
                expected_total_length: Some(3),
                durable_offset: 3,
            };
            let mut committed = entry();
            committed.job = DownloadJob::from_snapshot(snapshot).expect("job");
            committed.temp_name = Some("0123456789abcdef.part".to_owned());
            committed.verification = Some(Verification::Verified);
            let mut jobs = BTreeMap::new();
            jobs.insert("item-1".to_owned(), committed);
            save_list(&Shared {
                list_path: dir.path().join(JOB_LIST_FILE),
                jobs,
                background_error: None,
            })
            .expect("list");
            let stale = PersistedDownload {
                version: persist::FORMAT_VERSION,
                state: PersistedState::Queued,
                etag: None,
                last_modified: None,
                expected_total_length: Some(3),
                durable_offset: stale_offset,
                temp_name: Some("fedcba9876543210.part".to_owned()),
                verification: None,
            };
            persist::save(&snapshot_path(dir.path(), "item-1"), &stale).expect("stale snapshot");
            let reopened = DownloadManager::open(dir.path()).expect("reopen");
            let view = &reopened.list()[0];
            assert_eq!(view.state, DownloadState::Committed);
            assert_eq!(view.durable_offset, 3);
            assert_eq!(view.verification, Some(Verification::Verified));
        }
    }

    #[test]
    fn background_error_is_taken_once_and_not_repeated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let manager = DownloadManager::open(dir.path()).expect("open");
        let error = ManagerError::Io(io::Error::new(io::ErrorKind::PermissionDenied, "seeded"));
        lock(&manager.shared).background_error = Some(error);
        let first = manager.take_background_error();
        assert!(first.is_some(), "first caller sees the late error");
        assert!(
            manager.take_background_error().is_none(),
            "error is cleared once taken"
        );
    }

    #[test]
    fn failure_reason_survives_a_restart_of_the_job_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut jobs = BTreeMap::new();
        let mut failed = entry();
        failed.failure = Some(FailureReason::Http(503));
        jobs.insert("item-1".to_owned(), failed);
        save_list(&Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("list");

        let list = fs::read_to_string(dir.path().join(JOB_LIST_FILE)).expect("list bytes");
        assert!(
            list.contains("http:503"),
            "exact reason is stored as a code"
        );
        assert!(!list.contains("token"), "no credential text in the list");
        let reopened = DownloadManager::open(dir.path()).expect("reopen");
        assert_eq!(reopened.list()[0].failure, Some(FailureReason::Http(503)));
    }

    /// A refused checkpoint on a complete body leaves a `Paused` job with a storage failure.
    /// On the next open the durable `Verifying` snapshot is the recovery state, and the exact
    /// failure still reaches the UI instead of being lost or blocking the resume.
    #[test]
    fn storage_failure_on_a_paused_job_survives_the_verifying_snapshot_overlay() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let name = "0123456789abcdef.part";
        fs::create_dir_all(dir.path().join(TEMP_SUBDIR)).expect("temp dir");
        fs::write(dir.path().join(TEMP_SUBDIR).join(name), b"abc").expect("bytes");
        let paused = DownloadSnapshot {
            state: DownloadState::Paused,
            validators: Validators::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        let mut paused_entry = entry();
        paused_entry.job = DownloadJob::from_snapshot(paused).expect("paused job");
        paused_entry.temp_name = Some(name.to_owned());
        paused_entry.failure = Some(FailureReason::Storage);
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), paused_entry);
        save_list(&Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("list with the refused checkpoint");
        let verifying = DownloadSnapshot {
            state: DownloadState::Verifying,
            validators: Validators::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        persist::save(
            &snapshot_path(dir.path(), "item-1"),
            &PersistedDownload::capture(&verifying, Some(name)),
        )
        .expect("recovery snapshot");

        let reopened = DownloadManager::open(dir.path()).expect("reopen");
        let view = &reopened.list()[0];

        assert_eq!(
            view.state,
            DownloadState::Verifying,
            "the durable snapshot is the recovery state"
        );
        assert_eq!(
            view.failure,
            Some(FailureReason::Storage),
            "the exact failure survives the reload for the UI"
        );
    }

    async fn start_auth_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut chunk = [0u8; 1024];
                while let Ok(n) = socket.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&chunk[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let is_auth = head.starts_with(b"POST /Users/AuthenticateByName")
                    || head.starts_with(b"GET /Users/AuthenticateByName");
                if !is_auth {
                    // Stall the transfer so the test observes the state saved by `start`.
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    continue;
                }
                let body = r#"{"AccessToken":"test-token","User":{"Id":"u","Name":"tester"},"ServerId":"server-1"}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        base
    }

    async fn authorization_for(base: &str) -> jellyfin_api::SessionAuthorization {
        let config = jellyfin_api::ClientConfig::new(
            base,
            "Kattri test",
            "test device",
            "device-id",
            "test-version",
        )
        .expect("valid config");
        let client = jellyfin_api::JellyfinClient::new(config).expect("loopback HTTP");
        let session = client
            .authenticate("tester", "test-password")
            .await
            .expect("sign in");
        client.session_authorization(&session)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_clears_the_old_snapshot_before_writing_the_new_list() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let snapshot = snapshot_path(dir.path(), "item-1");
        let failed_snapshot = DownloadSnapshot {
            state: DownloadState::Failed,
            validators: Validators::default(),
            expected_total_length: Some(3),
            durable_offset: 3,
        };
        let record = PersistedDownload::capture(&failed_snapshot, Some("0123456789abcdef.part"));
        persist::save(&snapshot, &record).expect("old failure snapshot");
        let mut failed = entry();
        failed.job = DownloadJob::from_snapshot(failed_snapshot).expect("failed job");
        failed.temp_name = Some("0123456789abcdef.part".to_owned());
        failed.failure = Some(FailureReason::ChecksumMismatch);
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), failed);
        save_list(&Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("failed list");

        let base = start_auth_server().await;
        let auth = authorization_for(&base).await;
        let manager = DownloadManager::open(dir.path()).expect("open");
        manager
            .start(&default_owner(), &base, "item-1", &auth)
            .expect("retry failed item");

        // The new attempt's list is saved only after the stale terminal snapshot is gone.
        // A crash at either point therefore cannot resurrect the old Failed state.
        assert!(
            !snapshot.exists(),
            "stale terminal snapshot was cleared first"
        );
        let list = fs::read_to_string(dir.path().join(JOB_LIST_FILE)).expect("list");
        assert!(list.contains("queued"), "list records the new attempt");
    }

    #[test]
    fn terminal_failure_snapshot_wins_even_with_fewer_durable_bytes() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let old = DownloadSnapshot {
            state: DownloadState::Failed,
            validators: Validators::default(),
            expected_total_length: Some(100),
            durable_offset: 80,
        };
        let mut entry_with_failure = entry();
        entry_with_failure.job = DownloadJob::from_snapshot(old).expect("old failed job");
        entry_with_failure.temp_name = Some("0123456789abcdef.part".to_owned());
        entry_with_failure.failure = Some(FailureReason::ChecksumMismatch);
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), entry_with_failure);
        save_list(&Shared {
            list_path: dir.path().join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("old list");

        let newer = DownloadSnapshot {
            state: DownloadState::Failed,
            validators: Validators::default(),
            expected_total_length: Some(20),
            durable_offset: 5,
        };
        let record = PersistedDownload::capture(&newer, Some("fedcba9876543210.part"));
        persist::save(&snapshot_path(dir.path(), "item-1"), &record).expect("newer failure");

        let reopened = DownloadManager::open(dir.path()).expect("reopen");
        let view = &reopened.list()[0];
        assert_eq!(view.state, DownloadState::Failed);
        assert_eq!(view.durable_offset, 5, "offset does not identify attempts");
    }

    #[test]
    fn a_newer_snapshot_restores_the_durable_offset_on_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), entry());

        let record = PersistedDownload {
            version: persist::FORMAT_VERSION,
            state: PersistedState::Queued,
            etag: Some("\"v1\"".to_owned()),
            last_modified: None,
            expected_total_length: Some(100),
            durable_offset: 40,
            temp_name: Some("0123456789abcdef.part".to_owned()),
            verification: None,
        };
        persist::save(&snapshot_path(dir.path(), "item-1"), &record).expect("snapshot");

        restore_snapshots(dir.path(), &mut jobs);

        let restored = &jobs["item-1"];
        assert_eq!(restored.job.snapshot().durable_offset, 40);
        assert_eq!(restored.temp_name.as_deref(), Some("0123456789abcdef.part"));
    }

    #[test]
    fn a_snapshot_older_than_the_job_list_is_ignored() {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let dir = tempfile::tempdir().expect("tempdir");
        let job = DownloadJob::from_snapshot(DownloadSnapshot {
            state: DownloadState::Queued,
            validators: Validators {
                etag: Some("\"v1\"".to_owned()),
                last_modified: None,
            },
            expected_total_length: Some(100),
            durable_offset: 40,
        })
        .expect("restored job");
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), Entry { job, ..entry() });

        // The snapshot on disk is behind the job list; it must not move the offset back.
        let record = PersistedDownload {
            version: persist::FORMAT_VERSION,
            state: PersistedState::Queued,
            etag: Some("\"v1\"".to_owned()),
            last_modified: None,
            expected_total_length: Some(100),
            durable_offset: 10,
            temp_name: Some("0123456789abcdef.part".to_owned()),
            verification: None,
        };
        persist::save(&snapshot_path(dir.path(), "item-1"), &record).expect("snapshot");
        restore_snapshots(dir.path(), &mut jobs);
        assert_eq!(jobs["item-1"].job.snapshot().durable_offset, 40);
    }

    #[test]
    fn open_prunes_the_quarantine_folder_to_its_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let quarantine = dir.path().join(crate::fs::QUARANTINE_SUBDIR);
        fs::create_dir_all(&quarantine).expect("quarantine dir");
        for index in 1..=crate::fs::QUARANTINE_MAX_FILES + 1 {
            let name = format!("{index:020}-000000-{index:016x}.corrupt");
            fs::write(quarantine.join(name), [index as u8]).expect("seed");
        }
        let foreign = quarantine.join("notes.txt");
        fs::write(&foreign, b"keep me").expect("foreign file");

        let _manager = DownloadManager::open(dir.path()).expect("open");

        let mut names: Vec<_> = fs::read_dir(&quarantine)
            .expect("quarantine")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(
            names.len(),
            crate::fs::QUARANTINE_MAX_FILES + 1,
            "the seeded files are pruned to the bound, plus the foreign file"
        );
        let oldest = format!("{:020}-000000-{:016x}.corrupt", 1, 1);
        assert!(
            !quarantine.join(oldest).exists(),
            "the oldest quarantined file is pruned"
        );
        assert!(foreign.exists(), "a foreign file is never removed");
    }

    const TEMP_NAME: &str = "0123456789abcdef.part";

    fn entry_in(
        state: DownloadState,
        total: Option<u64>,
        offset: u64,
        verification: Option<Verification>,
        temp_name: Option<&str>,
        running: bool,
    ) -> Entry {
        use kattri_client_core::downloads::{DownloadSnapshot, Validators};

        let job = DownloadJob::from_snapshot(DownloadSnapshot {
            state,
            validators: Validators::default(),
            expected_total_length: total,
            durable_offset: offset,
        })
        .expect("valid snapshot");
        Entry {
            server_id: "server-1".to_owned(),
            user_id: Some("user-1".to_owned()),
            job,
            temp_name: temp_name.map(str::to_owned),
            notice: None,
            verification,
            content_digest: None,
            failure: None,
            pause: running.then(|| Arc::new(AtomicBool::new(false))),
            progress: None,
        }
    }

    fn owner(server_id: &str, user_id: &str) -> DownloadOwner {
        DownloadOwner::new(server_id, user_id).expect("valid owner")
    }

    fn default_owner() -> DownloadOwner {
        owner("server-1", "user-1")
    }

    fn seed(manager: &DownloadManager, item_id: &str, entry: Entry) {
        lock(&manager.shared).jobs.insert(item_id.to_owned(), entry);
    }

    fn write_temp(downloads: &Path, bytes: &[u8]) {
        fs::create_dir_all(downloads.join(TEMP_SUBDIR)).expect("temp dir");
        fs::write(downloads.join(TEMP_SUBDIR).join(TEMP_NAME), bytes).expect("temp bytes");
    }

    #[test]
    fn committed_verified_download_is_playable_without_a_server() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        seed(
            &manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );

        let playable = manager
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(playable.item_id, "item-1");
        assert_eq!(playable.path, downloads.join(TEMP_SUBDIR).join(TEMP_NAME));
        assert_eq!(playable.length, 3);
        assert_eq!(playable.verification, Verification::Verified);
        assert_eq!(fs::read(&playable.path).expect("bytes"), b"abc");
    }

    #[test]
    fn unfinished_downloads_are_refused_with_their_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        for (state, total, offset) in [
            (DownloadState::Queued, Some(3), 0),
            (DownloadState::Paused, Some(3), 1),
            (DownloadState::Verifying, Some(3), 3),
            (DownloadState::NeedsAuth, Some(3), 1),
        ] {
            seed(
                &manager,
                "item-1",
                entry_in(
                    state,
                    total,
                    offset,
                    Some(Verification::Verified),
                    Some(TEMP_NAME),
                    false,
                ),
            );
            assert_eq!(
                manager.playable_download("item-1", &default_owner()),
                Err(PlaybackRefusal::Incomplete { state }),
                "{state:?}"
            );
        }
    }

    #[test]
    fn running_and_unverified_jobs_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");

        seed(
            &manager,
            "running",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                true,
            ),
        );
        assert_eq!(
            manager.playable_download("running", &default_owner()),
            Err(PlaybackRefusal::Running)
        );

        seed(
            &manager,
            "legacy",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                None,
                Some(TEMP_NAME),
                false,
            ),
        );
        assert_eq!(
            manager.playable_download("legacy", &default_owner()),
            Err(PlaybackRefusal::Incomplete {
                state: DownloadState::Committed
            })
        );

        assert_eq!(
            manager.playable_download("absent", &default_owner()),
            Err(PlaybackRefusal::UnknownItem)
        );
    }

    #[test]
    fn missing_and_damaged_files_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        let committed = |total| {
            entry_in(
                DownloadState::Committed,
                Some(total),
                total,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            )
        };

        seed(&manager, "item-1", committed(3));
        assert_eq!(
            manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::MissingFile)
        );

        for bytes in [&b"ab"[..], &b"abcd"[..]] {
            write_temp(&downloads, bytes);
            assert_eq!(
                manager.playable_download("item-1", &default_owner()),
                Err(PlaybackRefusal::CorruptFile),
                "{} bytes against a recorded 3",
                bytes.len()
            );
        }

        seed(&manager, "empty", committed(0));
        write_temp(&downloads, b"");
        assert_eq!(
            manager.playable_download("empty", &default_owner()),
            Err(PlaybackRefusal::CorruptFile),
            "a zero-length media file cannot play"
        );
    }

    #[test]
    fn one_profile_cannot_play_another_profiles_download() {
        let first = tempfile::tempdir().expect("first profile");
        let second = tempfile::tempdir().expect("second profile");
        let first_downloads = first.path().join("downloads");
        let second_downloads = second.path().join("downloads");
        let first_manager = DownloadManager::open(&first_downloads).expect("first manager");
        write_temp(&first_downloads, b"first-profile-bytes");
        seed(
            &first_manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(19),
                19,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );

        let second_manager = DownloadManager::open(&second_downloads).expect("second manager");
        assert_eq!(
            second_manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::UnknownItem),
            "another profile's job list is not visible"
        );

        write_temp(&second_downloads, b"second-profile");
        seed(
            &second_manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(14),
                14,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );
        let playable = second_manager
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(
            fs::read(&playable.path).expect("bytes"),
            b"second-profile",
            "the same item ID resolves inside the second profile only"
        );
        assert!(playable.path.starts_with(&second_downloads));
    }

    #[cfg(windows)]
    #[test]
    fn redirected_temp_directory_outside_the_profile_is_refused() {
        let outside = tempfile::tempdir().expect("outside");
        let outside_tmp = outside.path().join("tmp");
        fs::create_dir_all(&outside_tmp).expect("outside tmp");
        fs::write(outside_tmp.join(TEMP_NAME), b"abc").expect("outside bytes");

        let dir = tempfile::tempdir().expect("profile");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        let tmp = downloads.join(TEMP_SUBDIR);
        fs::remove_dir(&tmp).expect("empty tmp");
        let mklink = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&tmp)
            .arg(&outside_tmp)
            .output()
            .expect("run mklink");
        if !mklink.status.success() {
            eprintln!(
                "junction fixture unavailable on this host; skipping: {}",
                String::from_utf8_lossy(&mklink.stderr)
            );
            return;
        }

        seed(
            &manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );
        let result = manager.playable_download("item-1", &default_owner());
        // Remove the junction itself before the temp directories are dropped.
        fs::remove_dir(&tmp).expect("remove junction");
        assert_eq!(result, Err(PlaybackRefusal::OutsideProfile));
    }

    fn local_digest(bytes: &[u8]) -> ContentDigest {
        use sha2::{Digest, Sha256};

        let value = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join("");
        ContentDigest::parse("sha256", &value, bytes.len() as u64).expect("valid digest")
    }

    #[test]
    fn matching_local_digest_plays_and_keeps_unverified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        let mut entry = entry_in(
            DownloadState::Committed,
            Some(3),
            3,
            Some(Verification::Unverified),
            Some(TEMP_NAME),
            false,
        );
        entry.content_digest = Some(local_digest(b"abc"));
        seed(&manager, "item-1", entry);

        let playable = manager
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(
            playable.verification,
            Verification::Unverified,
            "a local digest never upgrades the server status"
        );
        assert_eq!(playable.content_digest, Some(local_digest(b"abc")));
        assert_eq!(playable.length, 3);
    }

    #[test]
    fn restored_job_without_a_digest_plays_without_an_integrity_claim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        seed(
            &manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Unverified),
                Some(TEMP_NAME),
                false,
            ),
        );

        let playable = manager
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(playable.content_digest, None);
        assert_eq!(playable.verification, Verification::Unverified);
    }

    #[test]
    fn local_digest_mismatch_or_malformed_value_is_refused_without_side_effects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        let committed = |digest: Option<ContentDigest>| {
            let mut entry = entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            );
            entry.content_digest = digest;
            entry
        };

        // Same size, different bytes.
        seed(&manager, "item-1", committed(Some(local_digest(b"abd"))));
        assert_eq!(
            manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::CorruptFile)
        );
        let temp = downloads.join(TEMP_SUBDIR).join(TEMP_NAME);
        assert!(temp.exists(), "a refusal never removes the bytes");
        assert!(
            !downloads.join(crate::fs::QUARANTINE_SUBDIR).exists(),
            "playback never quarantines; the download path owns that"
        );

        // A digest that covers a different size is a mismatch even when the job is committed.
        seed(
            &manager,
            "item-1",
            committed(Some(
                ContentDigest::parse("sha256", &"0".repeat(64), 4).expect("digest"),
            )),
        );
        assert_eq!(
            manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::CorruptFile)
        );

        // A malformed stored value is refused, never treated as "no digest".
        seed(
            &manager,
            "item-1",
            committed(Some(
                serde_json::from_str(r#"{"algorithm":"sha256","value":"zz","size":3}"#)
                    .expect("malformed digest deserializes"),
            )),
        );
        assert_eq!(
            manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::CorruptFile)
        );
    }

    /// Writes one committed job list entry with `digest` and the temp file it covers.
    fn seed_committed_digest(downloads: &Path, bytes: &[u8], digest: Option<ContentDigest>) {
        let length = bytes.len() as u64;
        fs::create_dir_all(downloads.join(TEMP_SUBDIR)).expect("temp dir");
        fs::write(downloads.join(TEMP_SUBDIR).join(TEMP_NAME), bytes).expect("temp bytes");
        let mut committed = entry_in(
            DownloadState::Committed,
            Some(length),
            length,
            Some(Verification::Unverified),
            Some(TEMP_NAME),
            false,
        );
        committed.content_digest = digest;
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), committed);
        save_list(&Shared {
            list_path: downloads.join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        })
        .expect("job list");
    }

    #[test]
    fn content_digest_round_trips_through_the_job_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        seed_committed_digest(&downloads, b"abc", Some(local_digest(b"abc")));

        let reopened = DownloadManager::open(&downloads).expect("reopen");
        let playable = reopened
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(playable.content_digest, Some(local_digest(b"abc")));
        assert_eq!(
            playable.verification,
            Verification::Unverified,
            "a local digest never upgrades the server status"
        );
    }

    #[test]
    fn cold_reopen_refuses_same_size_tampering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        seed_committed_digest(&downloads, b"abc", Some(local_digest(b"abc")));
        // No manager is open: this is a cold read of the list, as after a restart.
        fs::write(downloads.join(TEMP_SUBDIR).join(TEMP_NAME), b"abd").expect("tamper");

        let reopened = DownloadManager::open(&downloads).expect("reopen");
        assert_eq!(
            reopened.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::CorruptFile),
            "the restored digest still describes the original bytes"
        );
    }

    #[test]
    fn older_job_list_without_a_digest_loads_without_an_integrity_claim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        // `None` is omitted, which is exactly the older list shape.
        seed_committed_digest(&downloads, b"abc", None);
        assert!(
            !fs::read_to_string(downloads.join(JOB_LIST_FILE))
                .expect("list")
                .contains("contentDigest"),
            "the legacy shape has no digest key"
        );

        let reopened = DownloadManager::open(&downloads).expect("reopen");
        let playable = reopened
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(playable.content_digest, None);
        assert_eq!(playable.verification, Verification::Unverified);
    }

    #[test]
    fn malformed_or_miscounted_stored_digest_moves_the_list_aside() {
        for digest in [
            // Bad hex: deserializes, but is not a valid stored digest.
            r#"{"algorithm":"sha256","value":"zz","size":3}"#.to_owned(),
            // Valid digest, but it does not cover the recorded three bytes.
            r#"{"algorithm":"sha256","value":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","size":4}"#.to_owned(),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let downloads = dir.path().join("downloads");
            fs::create_dir_all(downloads.join(TEMP_SUBDIR)).expect("temp dir");
            fs::write(downloads.join(TEMP_SUBDIR).join(TEMP_NAME), b"abc").expect("bytes");
            let list = format!(
                r#"{{"schemaVersion":1,"jobs":[{{"itemId":"item-1","serverId":"server-1","record":{{"version":1,"state":"committed","etag":null,"last_modified":null,"expected_total_length":3,"durable_offset":3,"temp_name":"{TEMP_NAME}"}},"verification":"unverified","contentDigest":{digest}}}]}}"#
            );
            fs::write(downloads.join(JOB_LIST_FILE), list).expect("list");

            let reopened = DownloadManager::open(&downloads).expect("reopen");
            assert!(reopened.list().is_empty(), "{digest}");
            assert!(
                reopened.recovered_list().is_some(),
                "a damaged digest is kept for inspection, not dropped: {digest}"
            );
        }
    }

    #[test]
    fn a_failed_list_write_keeps_the_previous_digest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        seed_committed_digest(&downloads, b"abc", Some(local_digest(b"abc")));
        let list_path = downloads.join(JOB_LIST_FILE);

        let mut committed = entry_in(
            DownloadState::Committed,
            Some(3),
            3,
            Some(Verification::Unverified),
            Some(TEMP_NAME),
            false,
        );
        committed.content_digest = Some(local_digest(b"abd"));
        let mut jobs = BTreeMap::new();
        jobs.insert("item-1".to_owned(), committed);
        // A path whose parent is the existing list file cannot receive the atomic temp.
        let failed = save_list(&Shared {
            list_path: list_path.join("nested").join(JOB_LIST_FILE),
            jobs,
            background_error: None,
        });
        assert!(matches!(&failed, Err(ManagerError::Io(_))), "{failed:?}");

        let reopened = DownloadManager::open(&downloads).expect("reopen");
        let playable = reopened
            .playable_download("item-1", &default_owner())
            .expect("playable");
        assert_eq!(
            playable.content_digest,
            Some(local_digest(b"abc")),
            "a failed write never replaces the previous list"
        );
    }

    #[test]
    fn playback_is_admitted_only_for_the_saved_server_and_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        seed(
            &manager,
            "item-1",
            entry_in(
                DownloadState::Committed,
                Some(3),
                3,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );

        let playable = manager
            .playable_download("item-1", &default_owner())
            .expect("the saved owner plays offline");
        assert_eq!(playable.server_id, "server-1");
        assert_eq!(playable.user_id, "user-1");

        assert_eq!(
            manager.playable_download("item-1", &owner("server-2", "user-1")),
            Err(PlaybackRefusal::ServerMismatch),
            "the same item ID on another server is not these bytes"
        );
        assert_eq!(
            manager.playable_download("item-1", &owner("server-1", "user-2")),
            Err(PlaybackRefusal::UserMismatch),
            "another user on the same server is not these bytes"
        );
    }

    #[test]
    fn a_job_without_a_saved_user_is_refused_not_guessed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abc");
        let mut legacy = entry_in(
            DownloadState::Committed,
            Some(3),
            3,
            Some(Verification::Verified),
            Some(TEMP_NAME),
            false,
        );
        legacy.user_id = None;
        seed(&manager, "item-1", legacy);

        assert_eq!(
            manager.playable_download("item-1", &default_owner()),
            Err(PlaybackRefusal::OwnerUnknown),
            "an unowned legacy job is never assigned to the caller"
        );
    }

    #[test]
    fn saved_owner_is_persisted_and_still_gates_playback_after_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        {
            let manager = DownloadManager::open(&downloads).expect("open");
            write_temp(&downloads, b"abc");
            seed(
                &manager,
                "item-1",
                entry_in(
                    DownloadState::Committed,
                    Some(3),
                    3,
                    Some(Verification::Verified),
                    Some(TEMP_NAME),
                    false,
                ),
            );
            save_list(&lock(&manager.shared)).expect("save owner");
        }

        let text = fs::read_to_string(downloads.join(JOB_LIST_FILE)).expect("job list");
        assert!(
            text.contains(r#""userId":"user-1""#),
            "the owner is saved: {text}"
        );
        assert!(!text.contains("token"), "no credential text is saved");

        let reopened = DownloadManager::open(&downloads).expect("reopen");
        let view = &reopened.list()[0];
        assert_eq!(view.server_id, "server-1");
        assert_eq!(view.user_id.as_deref(), Some("user-1"));
        assert!(
            reopened
                .playable_download("item-1", &default_owner())
                .is_ok()
        );
        assert_eq!(
            reopened.playable_download("item-1", &owner("server-1", "user-2")),
            Err(PlaybackRefusal::UserMismatch),
            "the saved user survives a restart and still gates admission"
        );
    }

    #[test]
    fn list_reports_offline_readiness_for_verified_missing_and_size_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let manager = DownloadManager::open(&downloads).expect("open");
        write_temp(&downloads, b"abcdef");
        seed(
            &manager,
            "item-verified",
            entry_in(
                DownloadState::Committed,
                Some(6),
                6,
                Some(Verification::Verified),
                Some(TEMP_NAME),
                false,
            ),
        );
        let views = manager.list();
        assert_eq!(
            views[0].readiness,
            OfflineReadiness::ReadyVerified { bytes: 6 }
        );

        // Truncating the file externally surfaces SizeMismatch immediately in list().
        write_temp(&downloads, b"ab");
        assert_eq!(manager.list()[0].readiness, OfflineReadiness::SizeMismatch);

        // Removing the file externally surfaces MissingOnDisk immediately in list().
        fs::remove_file(downloads.join(TEMP_SUBDIR).join(TEMP_NAME)).expect("remove");
        assert_eq!(manager.list()[0].readiness, OfflineReadiness::MissingOnDisk);
    }
}
