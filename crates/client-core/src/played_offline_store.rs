//! File storage for the played-offline outbox.
//!
//! Every read or write of the outbox file happens under a short sibling lock
//! (`<file>.lock`), so a Control-lane record, a Report-lane reconcile and a second
//! app instance on one profile cannot overwrite each other's whole-file snapshots.
//! Save path: encode and validate first, then write a sibling temp file, fsync it and
//! rename it over the target. A refused or failed save leaves the previous file
//! byte-identical. Load path: read at most [`MAX_OUTBOX_BYTES`] plus one byte and
//! decode. A file that does not decode is renamed to `.corrupt` (or `.corrupt.<n>`)
//! and reported, never deleted.
//!
//! [`update`] merges one session's changes into the current file with
//! [`PlayedOfflineOutbox::rebase`] under that lock; the lock is never held over a
//! network call.
//!
//! The record holds only scope parts, item IDs, watched flags, positions and
//! sequences. Tokens, passwords and server URLs with a scheme are refused by the
//! codec, so a secret cannot be written even by mistake.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::played_offline::{MAX_OUTBOX_BYTES, OutboxCodecError, OutboxError, PlayedOfflineOutbox};

const CORRUPT_SUFFIX: &str = ".corrupt";
const LOCK_SUFFIX: &str = ".lock";
const MAX_ASIDE_ATTEMPTS: u32 = 1_000;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors from reading or writing the outbox file.
#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    /// The model could not be encoded or merged. Nothing was written.
    Codec(OutboxCodecError),
    Model(OutboxError),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "played-outbox storage failed: {error}"),
            Self::Codec(error) => write!(formatter, "played outbox could not be encoded: {error}"),
            Self::Model(error) => write!(formatter, "played outbox could not be merged: {error}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Codec(error) => Some(error),
            Self::Model(error) => Some(error),
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// What a load found.
#[derive(Debug)]
pub enum LoadOutcome {
    Missing,
    Loaded(PlayedOfflineOutbox),
    /// The record did not decode. It was moved aside and the path is free for a new save.
    MovedAside(MovedAside),
}

/// A record the codec refused: why, and where its bytes were kept.
///
/// The bytes are renamed aside, never deleted, so a corrupt record can still be
/// inspected or recovered by hand.
#[derive(Debug)]
pub struct MovedAside {
    pub reason: OutboxCodecError,
    pub moved_to: PathBuf,
}

/// One merged commit: the snapshot now on disk and any corrupt record that was
/// quarantined before it was written.
#[derive(Debug)]
pub struct UpdateOutcome {
    pub outbox: PlayedOfflineOutbox,
    /// A record that no longer decoded. It was moved aside and the merge
    /// continued from the session's `base`, so the caller can tell the user
    /// their pending edits left the live queue.
    pub moved_aside: Option<MovedAside>,
}

/// Holds the outbox's sibling lock until dropped.
///
/// The lock file is persistent; the operating system releases the lock when the
/// handle closes, including on an abnormal process exit. It is held only for a
/// bounded local file operation, never across a network call.
#[derive(Debug)]
struct StoreLock {
    _file: File,
}

impl StoreLock {
    fn acquire(path: &Path) -> Result<Self, StoreError> {
        let lock_path = lock_path(path)?;
        if let Some(dir) = lock_path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        // A FIFO or device at the lock path would block or misbehave inside the
        // worker lane; only a regular file (or nothing yet) may be opened.
        require_regular_or_missing(&lock_path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}

/// Write `outbox` to `path` atomically under the sibling lock.
pub fn save(path: &Path, outbox: &PlayedOfflineOutbox) -> Result<(), StoreError> {
    let _lock = StoreLock::acquire(path)?;
    save_locked(path, outbox)
}

/// Read the outbox stored at `path` under the sibling lock.
pub fn load(path: &Path) -> Result<LoadOutcome, StoreError> {
    let _lock = StoreLock::acquire(path)?;
    load_locked(path)
}

/// Merge one session's changes into the file under a short exclusive lock.
///
/// `base` is the session's last committed snapshot and `local` its working
/// model. A missing file keeps `base` so untouched pending entries are not
/// silently dropped. A file that no longer decodes is moved aside (never
/// deleted) and reported in [`UpdateOutcome::moved_aside`] instead of being
/// hidden: the merge continues from `base`, so the caller can tell the user
/// their pending edits were quarantined.
pub fn update(
    path: &Path,
    base: &PlayedOfflineOutbox,
    local: &PlayedOfflineOutbox,
) -> Result<UpdateOutcome, StoreError> {
    let _lock = StoreLock::acquire(path)?;
    let (disk, moved_aside) = match load_locked(path)? {
        LoadOutcome::Loaded(outbox) => (outbox, None),
        LoadOutcome::Missing => (base.clone(), None),
        LoadOutcome::MovedAside(report) => (base.clone(), Some(report)),
    };
    let merged = PlayedOfflineOutbox::rebase(base, local, disk).map_err(StoreError::Model)?;
    save_locked(path, &merged)?;
    Ok(UpdateOutcome {
        outbox: merged,
        moved_aside,
    })
}

fn save_locked(path: &Path, outbox: &PlayedOfflineOutbox) -> Result<(), StoreError> {
    let bytes = outbox.encode().map_err(StoreError::Codec)?;
    let Some(file_name) = path.file_name() else {
        return Err(StoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "played-outbox path has no file name",
        )));
    };
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_file_name(temp_file_name(file_name));
    write_atomic(path, &bytes, &temp)?;
    Ok(())
}

fn load_locked(path: &Path) -> Result<LoadOutcome, StoreError> {
    let bytes = match read_capped(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(LoadOutcome::Missing),
        Err(error) => return Err(StoreError::Io(error)),
    };
    match PlayedOfflineOutbox::decode(&bytes) {
        Ok(outbox) => Ok(LoadOutcome::Loaded(outbox)),
        Err(reason) => {
            let moved_to = move_aside(path)?;
            Ok(LoadOutcome::MovedAside(MovedAside { reason, moved_to }))
        }
    }
}

/// The sibling lock path. A path with no file name is refused before any file is
/// created in the current directory.
fn lock_path(path: &Path) -> Result<PathBuf, StoreError> {
    let Some(file_name) = path.file_name() else {
        return Err(StoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "played-outbox path has no file name",
        )));
    };
    let mut name = OsString::from(file_name);
    name.push(LOCK_SUFFIX);
    Ok(path.with_file_name(name))
}

/// Refuse a path that exists but is not a regular file.
///
/// A missing path is allowed: the caller turns `NotFound` into its own
/// "missing" outcome. A symlink is refused even when it points at a regular
/// file, because the target could be swapped after the check.
fn require_regular_or_missing(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the played-outbox path is not a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Read at most one byte more than the codec accepts, so an oversized file is detected
/// without being read whole.
///
/// The path is checked to be a regular file first: a FIFO or device there would
/// block the worker forever in `open`/`read_to_end`.
fn read_capped(path: &Path) -> io::Result<Vec<u8>> {
    require_regular_or_missing(path)?;
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_OUTBOX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Write `bytes` to `temp`, flush them to disk, then rename over `path`.
fn write_atomic(path: &Path, bytes: &[u8], temp: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    // The handle must be closed before the file can be removed or renamed on Windows.
    drop(file);
    if let Err(error) = written.and_then(|()| fs::rename(temp, path)) {
        let _ = fs::remove_file(temp);
        return Err(error);
    }
    Ok(())
}

/// A hidden, unique temp name in the target's directory.
fn temp_file_name(file_name: &std::ffi::OsStr) -> OsString {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = OsString::from(".");
    name.push(file_name);
    name.push(format!(
        ".{:x}-{:x}-{:x}.tmp",
        std::process::id(),
        nanos,
        count
    ));
    name
}

fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let destination = free_corrupt_name(path)?;
    fs::rename(path, &destination)?;
    Ok(destination)
}

fn free_corrupt_name(path: &Path) -> io::Result<PathBuf> {
    let first = with_suffix(path, CORRUPT_SUFFIX);
    if !first.exists() {
        return Ok(first);
    }
    for n in 1..=MAX_ASIDE_ATTEMPTS {
        let candidate = with_suffix(path, &format!("{CORRUPT_SUFFIX}.{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name for the moved-aside played outbox",
    ))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{LoadOutcome, StoreError, load, save, update};
    use crate::played_offline::{OutboxCodecError, OutboxScope, PlayedEdit, PlayedOfflineOutbox};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "kattri-played-outbox-{name}-{}-{nanos:x}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scope(profile: &str) -> OutboxScope {
        OutboxScope::new(
            OutboxScope::server_key("https://server.example", Some("srv-1")).expect("server key"),
            "user-1",
            profile,
        )
        .expect("scope")
    }

    fn populated() -> PlayedOfflineOutbox {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox
            .record(
                "item-1",
                PlayedEdit::new(true, Some(42)).expect("valid edit"),
            )
            .expect("record");
        outbox.activate(scope("kids"));
        outbox
            .record("item-2", PlayedEdit::new(false, None).expect("valid edit"))
            .expect("record");
        outbox
    }

    #[test]
    fn missing_file_is_not_an_error() {
        let dir = TestDir::new("missing");
        assert!(matches!(
            load(&dir.file("outbox.json")),
            Ok(LoadOutcome::Missing)
        ));
    }

    #[test]
    fn save_then_load_keeps_every_partition_without_attempt_state() {
        let dir = TestDir::new("round-trip");
        let path = dir.file("outbox.json");
        let outbox = populated();
        save(&path, &outbox).expect("save");
        let LoadOutcome::Loaded(mut loaded) = load(&path).expect("load") else {
            panic!("the saved record loads");
        };
        assert_eq!(loaded.scopes().len(), 2);
        assert_eq!(loaded.pending(), 0, "no scope is active after load");
        assert_eq!(loaded.pending_in(&scope("default")), 1);
        assert_eq!(loaded.pending_in(&scope("kids")), 1);
        loaded.activate(scope("default"));
        assert!(loaded.begin().is_some());
    }

    #[test]
    fn corrupt_file_is_moved_aside_not_deleted() {
        let dir = TestDir::new("corrupt");
        let path = dir.file("outbox.json");
        std::fs::write(&path, b"{not json").expect("write corrupt record");
        let Ok(LoadOutcome::MovedAside(report)) = load(&path) else {
            panic!("corrupt record is moved aside");
        };
        assert_eq!(report.reason, OutboxCodecError::Malformed);
        assert!(!path.exists());
        assert!(report.moved_to.exists());
        assert_eq!(
            std::fs::read(&report.moved_to).expect("aside bytes"),
            b"{not json".to_vec()
        );
    }

    #[test]
    fn oversized_file_is_refused_and_moved_aside() {
        let dir = TestDir::new("oversized");
        let path = dir.file("outbox.json");
        std::fs::write(
            &path,
            vec![b' '; crate::played_offline::MAX_OUTBOX_BYTES + 1],
        )
        .expect("write oversized record");
        let Ok(LoadOutcome::MovedAside(report)) = load(&path) else {
            panic!("oversized record is moved aside");
        };
        assert_eq!(report.reason, OutboxCodecError::TooLarge);
    }

    #[test]
    fn a_legacy_server_key_is_moved_aside_with_its_bytes() {
        let dir = TestDir::new("legacy-key");
        let path = dir.file("outbox.json");
        let record = b"{\"version\":1,\"next_sequence\":2,\"entries\":[{\"server\":\"media.example|srv-1\",\"user_id\":\"user-1\",\"profile\":\"default\",\"item_id\":\"item-1\",\"played\":true,\"sequence\":1}]}";
        std::fs::write(&path, record).expect("write legacy record");
        let Ok(LoadOutcome::MovedAside(report)) = load(&path) else {
            panic!("legacy record is moved aside");
        };
        assert_eq!(report.reason, OutboxCodecError::AmbiguousLegacyServerKey);
        assert_eq!(
            std::fs::read(&report.moved_to).expect("aside bytes"),
            record.to_vec(),
            "the refused record is preserved, not deleted"
        );
        assert!(!path.exists());
    }

    #[test]
    fn a_stale_acknowledgement_cannot_remove_a_newer_on_disk_edit() {
        let dir = TestDir::new("stale-success");
        let path = dir.file("outbox.json");
        let scope = scope("default");

        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        base.record("item-1", PlayedEdit::new(true, None).expect("edit"))
            .expect("seed");
        save(&path, &base).expect("seed file");

        // A acknowledged item-1 as already satisfied (local removal).
        let mut local = base.clone();
        let Some(crate::played_offline::ReconcileAction::Read { ticket, .. }) = local.begin()
        else {
            panic!("read");
        };
        assert!(matches!(
            local.complete_read(ticket, true),
            crate::played_offline::ReadReply::AlreadySatisfied(_)
        ));

        // B recorded a newer edit meanwhile.
        let mut disk = base.clone();
        disk.activate(scope.clone());
        disk.record("item-1", PlayedEdit::new(false, None).expect("edit"))
            .expect("newer edit");
        save(&path, &disk).expect("newer file");

        let merged = update(&path, &base, &local).expect("commit").outbox;
        assert_eq!(merged.pending_in(&scope), 1);
        let LoadOutcome::Loaded(reloaded) = load(&path).expect("reload") else {
            panic!("the merged file decodes");
        };
        assert_eq!(reloaded.pending_in(&scope), 1, "the newer edit is on disk");
    }

    #[test]
    fn two_sessions_from_one_snapshot_keep_both_records() {
        let dir = TestDir::new("two-writers");
        let path = dir.file("outbox.json");
        let scope = scope("default");

        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        save(&path, &base).expect("empty file");

        let mut first = base.clone();
        first.activate(scope.clone());
        first
            .record("item-a", PlayedEdit::new(true, None).expect("edit"))
            .expect("a");
        let mut second = base.clone();
        second.activate(scope.clone());
        second
            .record("item-b", PlayedEdit::new(true, None).expect("edit"))
            .expect("b");

        update(&path, &base, &first).expect("first commit");
        let merged = update(&path, &base, &second).expect("second commit").outbox;
        assert_eq!(merged.pending_in(&scope), 2);
        assert!(PlayedOfflineOutbox::decode(&std::fs::read(&path).expect("read")).is_ok());
    }

    #[test]
    fn the_sibling_lock_serializes_writers() {
        let dir = TestDir::new("lock");
        let path = dir.file("outbox.json");
        let first = super::StoreLock::acquire(&path).expect("first lock");
        let (started, signal) = std::sync::mpsc::channel();
        let waiting = path.clone();
        let handle = std::thread::spawn(move || {
            started.send(()).expect("signal");
            let _second = super::StoreLock::acquire(&waiting).expect("second lock");
        });
        signal.recv().expect("started");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            !handle.is_finished(),
            "the second writer waits for the lock"
        );
        drop(first);
        handle.join().expect("second writer finishes");
    }

    #[test]
    fn a_path_without_a_file_name_is_refused_before_writing() {
        let outbox = populated();
        assert!(matches!(
            save(std::path::Path::new(""), &outbox),
            Err(StoreError::Io(_))
        ));
    }

    #[test]
    fn a_non_regular_outbox_path_is_refused_instead_of_blocking() {
        let dir = TestDir::new("special-outbox");
        let path = dir.file("outbox.json");
        // A directory stands in for any non-regular file (a FIFO cannot be
        // created portably). Reading it must be refused, not attempted.
        std::fs::create_dir(&path).expect("directory at the outbox path");
        let Err(StoreError::Io(error)) = load(&path) else {
            panic!("a directory is not an outbox");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_non_regular_lock_path_is_refused_instead_of_blocking() {
        let dir = TestDir::new("special-lock");
        let path = dir.file("outbox.json");
        std::fs::create_dir(dir.file("outbox.json.lock")).expect("directory at the lock path");
        let Err(StoreError::Io(error)) = load(&path) else {
            panic!("the lock must be a regular file");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_quarantine_during_a_commit_is_reported_with_its_bytes() {
        let dir = TestDir::new("update-corrupt");
        let path = dir.file("outbox.json");
        let scope = scope("default");
        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        base.record("item-0", PlayedEdit::new(true, None).expect("edit"))
            .expect("seed");
        // Another writer leaves a record this build cannot decode after the
        // session took its snapshot.
        std::fs::write(&path, b"{not json").expect("write corrupt record");

        let mut local = base.clone();
        local
            .record("item-1", PlayedEdit::new(true, None).expect("edit"))
            .expect("record");
        let outcome = update(&path, &base, &local).expect("commit");
        let report = outcome.moved_aside.expect("the quarantine is reported");
        assert_eq!(report.reason, OutboxCodecError::Malformed);
        assert!(report.moved_to.ends_with("outbox.json.corrupt"));
        assert_eq!(
            std::fs::read(&report.moved_to).expect("aside bytes"),
            b"{not json".to_vec(),
            "the refused record is preserved, not deleted"
        );
        assert_eq!(
            outcome.outbox.pending_in(&scope),
            2,
            "the merge continues from the session snapshot"
        );
        assert!(
            PlayedOfflineOutbox::decode(&std::fs::read(&path).expect("read")).is_ok(),
            "the commit writes a decodable file"
        );
    }
}
