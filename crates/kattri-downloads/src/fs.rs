//! Temporary file lifecycle for downloads.
//!
//! Temp file names are random hex and never contain the item title or ID. The final
//! name (item ID plus container extension) is applied only on commit.
//!
//! Rules implemented here:
//! - A restart discards the old temp file (rename to a `.discarded` name, then delete)
//!   and creates a new one with `create_new`; old bytes never survive a restart.
//! - A resume opens the existing temp file and checks its length against the durable
//!   offset. A shorter file is refused with [`FsError::LengthMismatch`] so the caller
//!   restarts from zero. A longer file is truncated to the durable offset.
//! - A corrupt partial file is copied into [`QuarantineStore`] before it is removed.
//!   Quarantine names are generated, destinations are created exclusively (an existing
//!   file is never replaced) and retention is bounded by count and bytes.
//! - Paths longer than [`MAX_PATH_CHARS`] are refused.
//! - Opens that hit a lock (permission or sharing violation) are retried a bounded
//!   number of times.
//! - A final destination is caller-supplied, so `commit_final` enforces containment:
//!   the relative path may not contain `..`, a root, or a drive prefix, every destination
//!   parent is canonicalized and checked beneath the canonical downloads root, and the
//!   final file need not exist. An escape is refused with
//!   [`FsError::InvalidDestination`] before any rename.
//!
//! Resume opens do not follow a symlink or Windows reparse point at the temp-file
//! name, and validate the opened handle as a regular file before truncating or seeking.
//! This protects the target of a planted leaf link. It is not a sandbox against a local
//! attacker who can replace parent directories or race other pathname operations; std
//! does not provide the handle-relative directory operations needed for that boundary.

use kattri_client_core::downloads::{DownloadJob, DownloadTransitionError};
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upper bound on any path the downloader builds (Windows MAX_PATH guard).
pub const MAX_PATH_CHARS: usize = 240;
/// Number of attempts for an open that fails because another process holds the file.
pub const OPEN_ATTEMPTS: u32 = 3;
/// Delay between lock-retry attempts.
pub const OPEN_RETRY_DELAY: Duration = Duration::from_millis(200);
/// Attempts to find an unused random temp name before giving up.
const NAME_ATTEMPTS: u32 = 8;
/// Suffix used when a discarded temp file is renamed before deletion.
const DISCARD_SUFFIX: &str = ".discarded";
/// Subdirectory of the downloads folder that keeps corrupt partial files.
pub const QUARANTINE_SUBDIR: &str = "quarantine";
/// Default quarantine bounds: most files kept, most bytes kept, and the largest single
/// file worth keeping. A corrupt movie is not retained whole.
pub const QUARANTINE_MAX_FILES: usize = 8;
pub const QUARANTINE_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const QUARANTINE_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Suffix of a quarantined file. The name also carries a sortable timestamp and sequence.
const QUARANTINE_SUFFIX: &str = ".corrupt";
const QUARANTINE_TIMESTAMP_DIGITS: usize = 20;
const QUARANTINE_SEQUENCE_DIGITS: usize = 6;
const TEMP_NAME_HEX_LEN: usize = 16;
const TEMP_NAME_SUFFIX: &str = ".part";
const ATOMIC_WRITE_ATTEMPTS: u32 = 32;
static ATOMIC_WRITE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("temporary file has {actual} bytes but the durable offset is {expected}")]
    LengthMismatch { expected: u64, actual: u64 },
    #[error("temporary file is missing")]
    Missing,
    #[error("temporary file name has an unexpected shape")]
    InvalidName,
    #[error("temporary path does not refer to a regular file")]
    UnsafeFile,
    #[error("quarantine path is a link, a reparse point, or not a directory")]
    UnsafeDirectory,
    #[error("temporary path would be longer than {MAX_PATH_CHARS} characters")]
    PathTooLong,
    #[error("could not find an unused temporary file name")]
    NameCollision,
    #[error("download destination must be a regular file beneath the downloads root")]
    InvalidDestination,
    #[error("filesystem error: {0}")]
    Io(#[from] io::Error),
}

/// Destination for downloaded bytes that must be durable before the offset advances.
pub trait DurableSink {
    fn write_all_bytes(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Flush buffers and fsync. Returning `Ok` is the only proof the bytes are durable.
    fn sync_durable(&mut self) -> io::Result<()>;
}

/// A temp file whose length is the bytes written so far.
#[derive(Debug)]
pub struct TempFile {
    name: String,
    path: PathBuf,
    file: File,
    len: u64,
}

impl TempFile {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bytes present in the file (not necessarily durable until `sync_durable`).
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl DurableSink for TempFile {
    fn write_all_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.len = self
            .len
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("temp file length overflow"))?;
        Ok(())
    }

    fn sync_durable(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_data()
    }
}

/// Owns the temp directory (`<profile>/downloads/tmp/`).
#[derive(Debug, Clone)]
pub struct TempStore {
    dir: PathBuf,
}

impl TempStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn ensure_dir(&self) -> Result<(), FsError> {
        fs::create_dir_all(&self.dir)?;
        Ok(())
    }

    /// Create a new empty temp file with a random name.
    pub fn create_fresh(&self) -> Result<TempFile, FsError> {
        self.create_fresh_with(random_name)
    }

    /// Replace the current temp file (if any) with a new empty one. Used on
    /// `RestartFromZero`: the old bytes are discarded before anything is written.
    pub fn restart(&self, previous: Option<TempFile>) -> Result<TempFile, FsError> {
        if let Some(old) = previous {
            discard(old)?;
        }
        self.create_fresh()
    }

    /// Discard a temp file by name when no handle is held. A missing file is not an error.
    pub fn discard_named(&self, name: &str) -> Result<(), FsError> {
        let path = self.path_for(name)?;
        discard_path(&path, name)
    }

    /// Reopen the temp file `name` for a resume at `durable_offset`.
    ///
    /// - Shorter than the offset: [`FsError::LengthMismatch`] (caller restarts).
    /// - Longer than the offset: truncated to the offset (bytes after it were never
    ///   recorded as durable, e.g. after a crash).
    pub fn open_resume(&self, name: &str, durable_offset: u64) -> Result<TempFile, FsError> {
        let path = self.path_for(name)?;
        let mut file = open_with_retry(|| open_regular_file_nofollow(&path)).map_err(|error| {
            match error.kind() {
                io::ErrorKind::NotFound => FsError::Missing,
                io::ErrorKind::InvalidInput => FsError::UnsafeFile,
                _ => FsError::Io(error),
            }
        })?;
        let actual = file.metadata()?.len();
        if actual < durable_offset {
            return Err(FsError::LengthMismatch {
                expected: durable_offset,
                actual,
            });
        }
        if actual > durable_offset {
            file.set_len(durable_offset)?;
        }
        file.seek(SeekFrom::Start(durable_offset))?;
        Ok(TempFile {
            name: name.to_owned(),
            path,
            file,
            len: durable_offset,
        })
    }

    /// Returns the path for an existing regular temp file without following a leaf link.
    /// The file is opened read-only because callers use this for completed-file handoff.
    pub(crate) fn existing_path(&self, name: &str) -> Result<PathBuf, FsError> {
        let path = self.path_for(name)?;
        let file =
            open_readonly_regular_file_nofollow(&path).map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => FsError::Missing,
                io::ErrorKind::InvalidInput => FsError::UnsafeFile,
                _ => FsError::Io(error),
            })?;
        drop(file);
        Ok(path)
    }

    /// Create a fresh temp file, trying each generated name until one is unused.
    fn create_fresh_with(
        &self,
        mut next_name: impl FnMut() -> String,
    ) -> Result<TempFile, FsError> {
        self.ensure_dir()?;
        for _ in 0..NAME_ATTEMPTS {
            let name = next_name();
            let path = self.path_for(&name)?;
            let opened = open_with_retry(|| {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
            });
            match opened {
                Ok(file) => {
                    return Ok(TempFile {
                        name,
                        path,
                        file,
                        len: 0,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(FsError::Io(error)),
            }
        }
        Err(FsError::NameCollision)
    }

    fn path_for(&self, name: &str) -> Result<PathBuf, FsError> {
        if !is_valid_temp_name(name) {
            return Err(FsError::InvalidName);
        }
        let path = self.dir.join(name);
        if path.as_os_str().len() > MAX_PATH_CHARS {
            return Err(FsError::PathTooLong);
        }
        Ok(path)
    }
}

/// Bounds for retained corrupt partial files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuarantineLimits {
    /// Most files kept in the quarantine folder.
    pub max_files: usize,
    /// Most bytes kept across all quarantined files.
    pub max_bytes: u64,
    /// Largest single file that is quarantined. A larger file is left for the caller to
    /// discard, so one corrupt movie cannot fill the profile.
    pub max_file_bytes: u64,
}

impl Default for QuarantineLimits {
    fn default() -> Self {
        Self {
            max_files: QUARANTINE_MAX_FILES,
            max_bytes: QUARANTINE_MAX_BYTES,
            max_file_bytes: QUARANTINE_MAX_FILE_BYTES,
        }
    }
}

/// What happened to a corrupt partial file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuarantineOutcome {
    /// Copied to this path and removed from the temp folder.
    Kept(PathBuf),
    /// Larger than the per-file bound; nothing was copied or removed.
    TooLarge { bytes: u64 },
    /// The temp file was already gone.
    Missing,
}

/// Result of pruning the quarantine folder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QuarantinePrune {
    pub removed: usize,
    pub retained: usize,
    pub retained_bytes: u64,
}

/// Owns the quarantine folder beside the temp folder.
///
/// A quarantined file is a private copy of a corrupt partial file, kept for short-term
/// diagnosis. The source is opened without following a leaf link, the destination is
/// created exclusively so an existing file is never replaced, and only names this type
/// generated are ever pruned.
#[derive(Clone, Debug)]
pub struct QuarantineStore {
    dir: PathBuf,
    limits: QuarantineLimits,
}

impl QuarantineStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self::with_limits(dir, QuarantineLimits::default())
    }

    pub fn with_limits(dir: impl Into<PathBuf>, limits: QuarantineLimits) -> Self {
        Self {
            dir: dir.into(),
            limits,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn limits(&self) -> QuarantineLimits {
        self.limits
    }

    /// Creates the quarantine folder when it is missing and verifies it is a plain
    /// directory. An existing link, Windows reparse point, or non-directory is refused
    /// rather than followed: a copy or a prune must never act outside the profile.
    pub fn ensure_dir(&self) -> Result<(), FsError> {
        match fs::symlink_metadata(&self.dir) {
            Ok(metadata) if is_plain_directory(&metadata) => return Ok(()),
            Ok(_) => return Err(FsError::UnsafeDirectory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(FsError::Io(error)),
        }
        if let Some(parent) = self
            .dir
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            // The parent is the downloads folder, which the caller already owns. Only
            // the quarantine leaf itself is refused when it is a link.
            fs::create_dir_all(parent)?;
        }
        match fs::create_dir(&self.dir) {
            Ok(()) => {}
            // Another writer won the race; the metadata check below decides.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(FsError::Io(error)),
        }
        let metadata = fs::symlink_metadata(&self.dir)?;
        if !is_plain_directory(&metadata) {
            return Err(FsError::UnsafeDirectory);
        }
        Ok(())
    }

    /// Copies the temp file `name` into quarantine and then removes it.
    ///
    /// The copy is bounded by [`QuarantineLimits::max_file_bytes`]; a larger file is
    /// reported as [`QuarantineOutcome::TooLarge`] and left in place for the caller to
    /// discard. Retention is pruned after every kept file.
    pub fn quarantine(&self, store: &TempStore, name: &str) -> Result<QuarantineOutcome, FsError> {
        self.quarantine_with(store, name, quarantine_name)
    }

    fn quarantine_with(
        &self,
        store: &TempStore,
        name: &str,
        mut next_name: impl FnMut(&str) -> String,
    ) -> Result<QuarantineOutcome, FsError> {
        let source = store.path_for(name)?;
        let mut input = match open_readonly_regular_file_nofollow(&source) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(QuarantineOutcome::Missing);
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return Err(FsError::UnsafeFile);
            }
            Err(error) => return Err(FsError::Io(error)),
        };
        let len = input.metadata()?.len();
        if len > self.limits.max_file_bytes {
            return Ok(QuarantineOutcome::TooLarge { bytes: len });
        }
        self.ensure_dir()?;
        for _ in 0..NAME_ATTEMPTS {
            let candidate = next_name(name);
            if !is_quarantine_name(&candidate) {
                return Err(FsError::InvalidName);
            }
            let destination = self.dir.join(&candidate);
            if destination.as_os_str().len() > MAX_PATH_CHARS {
                return Err(FsError::PathTooLong);
            }
            let mut output = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)
            {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(FsError::Io(error)),
            };
            let limit = self.limits.max_file_bytes.saturating_add(1);
            let copied = io::copy(&mut (&mut input).take(limit), &mut output).and_then(|copied| {
                output.flush()?;
                output.sync_all()?;
                Ok(copied)
            });
            drop(output);
            match copied {
                Ok(copied) if copied <= self.limits.max_file_bytes => {
                    match fs::remove_file(&source) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => {
                            // The bounded copy stays for a later prune; the caller still
                            // owns the source and decides what to do with it.
                            let _ = self.prune();
                            return Err(FsError::Io(error));
                        }
                    }
                    let _ = self.prune();
                    return Ok(QuarantineOutcome::Kept(destination));
                }
                Ok(_) => {
                    let _ = fs::remove_file(&destination);
                    return Ok(QuarantineOutcome::TooLarge { bytes: len });
                }
                Err(error) => {
                    let _ = fs::remove_file(&destination);
                    return Err(FsError::Io(error));
                }
            }
        }
        Err(FsError::NameCollision)
    }

    /// Deletes the oldest quarantined files until the count and byte bounds hold.
    ///
    /// Only regular files with a generated quarantine name are considered. Foreign
    /// files, directories and links are never removed or followed. A missing folder is
    /// fine; a linked or reparse-point folder is refused, so a prune never acts on its
    /// target.
    pub fn prune(&self) -> Result<QuarantinePrune, FsError> {
        match fs::symlink_metadata(&self.dir) {
            Ok(metadata) if is_plain_directory(&metadata) => {}
            Ok(_) => return Err(FsError::UnsafeDirectory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(QuarantinePrune::default());
            }
            Err(error) => return Err(FsError::Io(error)),
        }
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(QuarantinePrune::default());
            }
            Err(error) => return Err(FsError::Io(error)),
        };
        let mut kept: Vec<(String, u64)> = Vec::new();
        let mut first_error = None;
        for item in entries {
            let entry = match item {
                Ok(entry) => entry,
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_quarantine_name(&name) {
                continue;
            }
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            if !metadata.file_type().is_file() || is_link_or_reparse_point(&metadata) {
                continue;
            }
            kept.push((name, metadata.len()));
        }
        // Names start with a fixed-width timestamp, so the oldest sorts first.
        kept.sort_by(|left, right| left.0.cmp(&right.0));
        let mut total = kept
            .iter()
            .fold(0u64, |sum, (_, len)| sum.saturating_add(*len));
        let mut removed = 0usize;
        while kept.len() > self.limits.max_files
            || (total > self.limits.max_bytes && !kept.is_empty())
        {
            let (name, len) = kept.remove(0);
            match fs::remove_file(self.dir.join(&name)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    // Keep the entry so the accounting stays truthful, and stop: a
                    // retry can make progress on the next open.
                    first_error.get_or_insert(error);
                    kept.insert(0, (name, len));
                    break;
                }
            }
            total = total.saturating_sub(len);
            removed += 1;
        }
        if let Some(error) = first_error {
            return Err(FsError::Io(error));
        }
        Ok(QuarantinePrune {
            removed,
            retained: kept.len(),
            retained_bytes: total,
        })
    }
}

static QUARANTINE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Whether `metadata` describes a plain directory: a directory that is not a link or a
/// Windows reparse point. Callers pass `symlink_metadata` so a link is never resolved.
fn is_plain_directory(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_dir() && !is_link_or_reparse_point(metadata)
}

/// A sortable quarantine name: fixed-width timestamp, sequence and the source temp stem.
/// The timestamp prefix makes the oldest file sort first, so pruning needs no clock.
fn quarantine_name(temp_name: &str) -> String {
    let stem = temp_name
        .strip_suffix(TEMP_NAME_SUFFIX)
        .unwrap_or(temp_name);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let sequence = QUARANTINE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{millis:020}-{sequence:06}-{stem}{QUARANTINE_SUFFIX}")
}

/// Whether `name` has exactly the shape [`quarantine_name`] generates. Pruning uses this
/// to leave every other file alone.
fn is_quarantine_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let expected_len = QUARANTINE_TIMESTAMP_DIGITS
        + 1
        + QUARANTINE_SEQUENCE_DIGITS
        + 1
        + TEMP_NAME_HEX_LEN
        + QUARANTINE_SUFFIX.len();
    bytes.len() == expected_len
        && name.ends_with(QUARANTINE_SUFFIX)
        && bytes[..QUARANTINE_TIMESTAMP_DIGITS]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[QUARANTINE_TIMESTAMP_DIGITS] == b'-'
        && bytes[QUARANTINE_TIMESTAMP_DIGITS + 1
            ..QUARANTINE_TIMESTAMP_DIGITS + 1 + QUARANTINE_SEQUENCE_DIGITS]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[QUARANTINE_TIMESTAMP_DIGITS + 1 + QUARANTINE_SEQUENCE_DIGITS] == b'-'
        && bytes[QUARANTINE_TIMESTAMP_DIGITS + 2 + QUARANTINE_SEQUENCE_DIGITS
            ..QUARANTINE_TIMESTAMP_DIGITS + 2 + QUARANTINE_SEQUENCE_DIGITS + TEMP_NAME_HEX_LEN]
            .iter()
            .all(u8::is_ascii_hexdigit)
}

fn is_valid_temp_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == TEMP_NAME_HEX_LEN + TEMP_NAME_SUFFIX.len()
        && name.ends_with(TEMP_NAME_SUFFIX)
        && bytes[..TEMP_NAME_HEX_LEN]
            .iter()
            .copied()
            .all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(unix)]
fn open_regular_file_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    validate_regular_file(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn open_readonly_regular_file_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    validate_regular_file(&file)?;
    Ok(file)
}

#[cfg(windows)]
fn open_readonly_regular_file_nofollow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "temporary path is a reparse point",
        ));
    }
    validate_regular_metadata(&metadata)?;
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_readonly_regular_file_nofollow(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().read(true).open(path)?;
    validate_regular_file(&file)?;
    Ok(file)
}

#[cfg(windows)]
fn open_regular_file_nofollow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    // FILE_FLAG_OPEN_REPARSE_POINT opens the reparse point itself, not its target.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "temporary path is a reparse point",
        ));
    }
    validate_regular_metadata(&metadata)?;
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_regular_file_nofollow(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    validate_regular_file(&file)?;
    Ok(file)
}

#[cfg(not(windows))]
fn validate_regular_file(file: &File) -> io::Result<()> {
    validate_regular_metadata(&file.metadata()?)
}

fn validate_regular_metadata(metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.file_type().is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "temporary path is not a regular file",
        ))
    }
}

/// Failure while persisting a chunk. The job's durable offset is unchanged in both cases.
#[derive(Debug, thiserror::Error)]
pub enum ChunkError {
    #[error("write or sync failed; bytes are not durable: {0}")]
    Io(#[from] io::Error),
    #[error("job rejected the durable advance: {0:?}")]
    Job(DownloadTransitionError),
}

/// Write `bytes`, fsync them, and only then record them as durable on the job.
///
/// The offset moves only after `sync_durable` succeeds, by exactly `bytes.len()`.
/// If the write or the sync fails, the job is untouched. Bytes that were written
/// but not synced are beyond the durable offset and are truncated on resume.
pub fn persist_chunk<S: DurableSink>(
    sink: &mut S,
    job: &mut DownloadJob,
    bytes: &[u8],
) -> Result<(), ChunkError> {
    sink.write_all_bytes(bytes)?;
    sink.sync_durable()?;
    job.record_durable_bytes(bytes.len() as u64)
        .map_err(ChunkError::Job)
}

/// Replaces a small persistence file without following an existing sibling temp symlink.
/// A collision uses a unique sibling name, so a stale temp from an earlier crash is preserved.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (temp, mut file) = create_atomic_temp(path)?;
    let write_result = file
        .write_all(bytes)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let result = fs::rename(&temp, path).and_then(|()| sync_parent(path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn create_atomic_temp(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut base_name = path.as_os_str().to_os_string();
    base_name.push(".tmp");
    let base = PathBuf::from(base_name);
    for attempt in 0..ATOMIC_WRITE_ATTEMPTS {
        let candidate = if attempt == 0 {
            base.clone()
        } else {
            let mut name = base.as_os_str().to_os_string();
            let suffix = ATOMIC_WRITE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            name.push(format!(".{suffix}"));
            PathBuf::from(name)
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free atomic-write temporary file name",
    ))
}

#[cfg(unix)]
fn sync_parent(path: &Path) -> io::Result<()> {
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => File::open(parent)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Moves a committed temp file to a path beneath the downloads root.
///
/// The final path is caller-supplied, so containment is enforced here before the rename:
/// `relative_path` must be a plain relative path (no `..`, root, or drive prefix), the
/// temp file must already be inside the canonical downloads root, and every destination
/// parent is resolved and checked beneath the root. The final file does not have to
/// exist. An escape is refused with [`FsError::InvalidDestination`] and neither file is
/// touched.
///
/// The bytes were fsynced while downloading, so only the rename happens here.
pub(crate) fn commit_final(
    temp: &Path,
    downloads_root: &Path,
    relative_path: &Path,
) -> Result<(), FsError> {
    let components = relative_path.components().collect::<Vec<_>>();
    if components.is_empty()
        || components.iter().any(|component| match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                name.is_empty() || name.contains(['\\', ':'])
            }
            _ => true,
        })
    {
        return Err(invalid_destination());
    }

    fs::create_dir_all(downloads_root)?;
    let root = fs::canonicalize(downloads_root)?;
    let temp_parent = temp.parent().ok_or_else(invalid_destination)?;
    let canonical_temp_parent = fs::canonicalize(temp_parent)?;
    if !canonical_temp_parent.starts_with(&root) {
        return Err(invalid_destination());
    }
    let temp_metadata = fs::symlink_metadata(temp)?;
    if is_link_or_reparse_point(&temp_metadata) || !temp_metadata.file_type().is_file() {
        return Err(invalid_destination());
    }

    let mut parent = root.clone();
    for component in &components[..components.len() - 1] {
        let Component::Normal(name) = component else {
            return Err(invalid_destination());
        };
        parent.push(name);
        match fs::symlink_metadata(&parent) {
            Ok(metadata)
                if metadata.file_type().is_dir() && !is_link_or_reparse_point(&metadata) => {}
            Ok(_) => return Err(invalid_destination()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::create_dir(&parent) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(FsError::Io(error)),
                }
                let metadata = fs::symlink_metadata(&parent)?;
                if !metadata.file_type().is_dir() || is_link_or_reparse_point(&metadata) {
                    return Err(invalid_destination());
                }
            }
            Err(error) => return Err(FsError::Io(error)),
        }
        let canonical_parent = fs::canonicalize(&parent)?;
        if !canonical_parent.starts_with(&root) {
            return Err(invalid_destination());
        }
    }

    let Component::Normal(file_name) = components[components.len() - 1] else {
        return Err(invalid_destination());
    };
    let final_path = parent.join(file_name);
    match fs::symlink_metadata(&final_path) {
        Ok(metadata) if !metadata.file_type().is_file() || is_link_or_reparse_point(&metadata) => {
            return Err(invalid_destination());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(FsError::Io(error)),
    }
    Ok(fs::rename(temp, final_path)?)
}

fn invalid_destination() -> FsError {
    FsError::InvalidDestination
}

fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Free space required beyond the file size, as a percentage (spec M3-09 requirement 5).
pub const DISK_MARGIN_PERCENT: u64 = 5;

/// A pre-download check that found too little free space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpaceShortfall {
    pub required: u64,
    pub available: u64,
}

/// Bytes that must be free before a download of `expected_total` bytes starts: the
/// size plus [`DISK_MARGIN_PERCENT`], rounded up. `None` if the sum overflows.
pub fn required_free_bytes(expected_total: u64) -> Option<u64> {
    let margin = expected_total
        .checked_mul(DISK_MARGIN_PERCENT)?
        .div_ceil(100);
    expected_total.checked_add(margin)
}

/// Pure pre-check. The free space is a parameter, so a near-full volume can be tested
/// without one. An overflowing requirement cannot be met and is refused.
pub fn check_free_space(available: u64, expected_total: u64) -> Result<(), SpaceShortfall> {
    match required_free_bytes(expected_total) {
        Some(required) if available >= required => Ok(()),
        Some(required) => Err(SpaceShortfall {
            required,
            available,
        }),
        None => Err(SpaceShortfall {
            required: u64::MAX,
            available,
        }),
    }
}

/// Rename the file to a discarded name, then delete it. A file already gone is not an error.
fn discard(temp: TempFile) -> Result<(), FsError> {
    let TempFile {
        name, path, file, ..
    } = temp;
    drop(file);
    discard_path(&path, &name)
}

fn discard_path(path: &Path, name: &str) -> Result<(), FsError> {
    let discarded = path.with_file_name(format!("{name}{DISCARD_SUFFIX}"));
    match fs::rename(path, &discarded) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(FsError::Io(error)),
    }
    match fs::remove_file(&discarded) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(FsError::Io(error)),
    }
}

/// Retry opens that fail on a lock (sharing violation on Windows or permission denied),
/// up to [`OPEN_ATTEMPTS`] times. Other errors, including `AlreadyExists`, return at once.
fn open_with_retry<T>(mut open: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut attempt = 1;
    loop {
        match open() {
            Ok(value) => return Ok(value),
            Err(error) if is_lock_error(&error) && attempt < OPEN_ATTEMPTS => {
                attempt += 1;
                thread::sleep(OPEN_RETRY_DELAY);
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_lock_error(error: &io::Error) -> bool {
    // 32 = ERROR_SHARING_VIOLATION on Windows.
    error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)
}

static NAME_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A 16 hex character name. It is not cryptographic; it only needs to avoid collisions
/// and reveal nothing about the item. Collisions are handled by `create_new`.
fn random_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = NAME_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.write_u64(counter);
    format!("{:016x}.part", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, TempStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        (dir, store)
    }

    fn committed_temp(store: &TempStore, bytes: &[u8]) -> PathBuf {
        let mut temp = store.create_fresh().expect("create temp");
        temp.write_all_bytes(bytes).expect("write temp");
        temp.sync_durable().expect("sync temp");
        let path = temp.path().to_path_buf();
        drop(temp);
        path
    }

    #[test]
    fn final_commit_accepts_a_nested_relative_path_inside_the_download_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let temp = committed_temp(&store, b"subtitle bytes");

        commit_final(&temp, &root, Path::new("item-1/subtitles/2.srt"))
            .expect("commit inside root");

        assert_eq!(
            fs::read(root.join("item-1/subtitles/2.srt")).expect("read committed file"),
            b"subtitle bytes"
        );
        assert!(!temp.exists());
    }

    #[test]
    fn final_commit_rejects_traversal_and_keeps_both_files_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        fs::create_dir_all(&root).expect("root");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let temp = committed_temp(&store, b"subtitle bytes");
        let outside = dir.path().join("outside.srt");
        fs::write(&outside, b"keep outside").expect("outside file");

        let result = commit_final(&temp, &root, Path::new("../outside.srt"));

        assert!(matches!(result, Err(FsError::InvalidDestination)));
        assert_eq!(fs::read(&outside).expect("read outside"), b"keep outside");
        assert_eq!(fs::read(&temp).expect("read temp"), b"subtitle bytes");
    }

    #[test]
    fn final_commit_rejects_an_absolute_destination_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        fs::create_dir_all(&root).expect("root");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let temp = committed_temp(&store, b"subtitle bytes");
        let outside = dir.path().join("outside.srt");
        fs::write(&outside, b"keep outside").expect("outside file");

        let result = commit_final(&temp, &root, &outside);

        assert!(matches!(result, Err(FsError::InvalidDestination)));
        assert_eq!(fs::read(&outside).expect("read outside"), b"keep outside");
        assert_eq!(fs::read(&temp).expect("read temp"), b"subtitle bytes");
    }

    #[test]
    fn final_commit_rejects_a_temp_file_outside_the_download_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        fs::create_dir_all(&root).expect("root");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let outside = dir.path().join("outside.part");
        fs::write(&outside, b"keep outside").expect("outside temp");

        let result = commit_final(&outside, &root, Path::new("item-1/subtitles/2.srt"));

        assert!(matches!(result, Err(FsError::InvalidDestination)));
        assert_eq!(fs::read(&outside).expect("read outside"), b"keep outside");
        assert!(!root.join("item-1").exists());
    }

    #[cfg(unix)]
    #[test]
    fn final_commit_rejects_a_symlinked_destination_directory() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        fs::create_dir_all(&root).expect("root");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).expect("outside directory");
        symlink(&outside, root.join("escape")).expect("destination symlink");
        let temp = committed_temp(&store, b"subtitle bytes");

        let result = commit_final(&temp, &root, Path::new("escape/nested/2.srt"));

        assert!(matches!(result, Err(FsError::InvalidDestination)));
        assert!(!outside.join("nested").exists());
        assert_eq!(fs::read(&temp).expect("read temp"), b"subtitle bytes");
    }

    #[cfg(unix)]
    #[test]
    fn final_commit_rejects_a_symlink_destination_file() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("downloads");
        fs::create_dir_all(root.join("item-1/subtitles")).expect("destination directory");
        let store = TempStore::new(root.join("tmp"));
        store.ensure_dir().expect("temp directory");
        let outside = dir.path().join("outside.srt");
        fs::write(&outside, b"keep outside").expect("outside file");
        symlink(&outside, root.join("item-1/subtitles/2.srt")).expect("destination symlink");
        let temp = committed_temp(&store, b"subtitle bytes");

        let result = commit_final(&temp, &root, Path::new("item-1/subtitles/2.srt"));

        assert!(matches!(result, Err(FsError::InvalidDestination)));
        assert_eq!(fs::read(&outside).expect("read outside"), b"keep outside");
        assert_eq!(fs::read(&temp).expect("read temp"), b"subtitle bytes");
    }

    #[test]
    fn restart_creates_new_file_and_old_bytes_are_gone() {
        let (_dir, store) = store();
        let mut first = store.create_fresh().expect("create");
        first.write_all_bytes(b"old bytes").expect("write");
        let old_path = first.path().to_path_buf();

        let second = store.restart(Some(first)).expect("restart");

        assert!(!old_path.exists(), "old temp file must be deleted");
        assert_eq!(second.len(), 0);
        assert_eq!(fs::read(second.path()).expect("read"), Vec::<u8>::new());
    }

    #[test]
    fn resume_with_shorter_file_is_refused() {
        let (_dir, store) = store();
        let mut temp = store.create_fresh().expect("create");
        temp.write_all_bytes(b"abcd").expect("write");
        let name = temp.name().to_owned();
        drop(temp);

        let result = store.open_resume(&name, 10);
        assert!(matches!(
            result,
            Err(FsError::LengthMismatch {
                expected: 10,
                actual: 4
            })
        ));
    }

    #[test]
    fn resume_with_missing_file_reports_missing() {
        let (_dir, store) = store();
        store.ensure_dir().expect("dir");
        assert!(matches!(
            store.open_resume("0000000000000000.part", 0),
            Err(FsError::Missing)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn resume_refuses_symlink_without_changing_its_target() {
        use std::os::unix::fs::symlink;

        let (dir, store) = store();
        store.ensure_dir().expect("dir");
        let target = dir.path().join("outside.bin");
        fs::write(&target, b"preserve this target").expect("seed target");
        let link = store.dir().join("aaaaaaaaaaaaaaaa.part");
        symlink(&target, &link).expect("create symlink");

        let result = store.open_resume("aaaaaaaaaaaaaaaa.part", 0);
        let handoff = store.existing_path("aaaaaaaaaaaaaaaa.part");

        assert!(result.is_err(), "resume must refuse the symlink");
        assert!(handoff.is_err(), "local handoff must refuse the symlink");
        assert_eq!(
            fs::read(&target).expect("read target"),
            b"preserve this target"
        );
        store
            .discard_named("aaaaaaaaaaaaaaaa.part")
            .expect("discard symlink entry");
        assert_eq!(
            fs::read(&target).expect("read target after discard"),
            b"preserve this target"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Opt in with `cargo test -p kattri-downloads resume_refuses_symlink_without_changing_its_target -- --ignored`; requires Developer Mode or symlink privilege"]
    fn resume_refuses_symlink_without_changing_its_target() {
        use std::os::windows::fs::symlink_file;

        let (dir, store) = store();
        store.ensure_dir().expect("dir");
        let target = dir.path().join("outside.bin");
        fs::write(&target, b"preserve this target").expect("seed target");
        let link = store.dir().join("aaaaaaaaaaaaaaaa.part");
        symlink_file(&target, &link).expect("create symlink (requires symlink privilege)");

        let result = store.open_resume("aaaaaaaaaaaaaaaa.part", 0);
        let handoff = store.existing_path("aaaaaaaaaaaaaaaa.part");

        assert!(result.is_err(), "resume must refuse the symlink");
        assert!(handoff.is_err(), "local handoff must refuse the symlink");
        assert_eq!(
            fs::read(&target).expect("read target"),
            b"preserve this target"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resume_refuses_directory_without_changing_its_contents() {
        let (_dir, store) = store();
        store.ensure_dir().expect("dir");
        let directory = store.dir().join("aaaaaaaaaaaaaaaa.part");
        fs::create_dir(&directory).expect("seed directory");
        let sentinel = directory.join("sentinel.bin");
        fs::write(&sentinel, b"preserve directory contents").expect("seed sentinel");

        let result = store.open_resume("aaaaaaaaaaaaaaaa.part", 0);

        assert!(result.is_err(), "resume must refuse a directory");
        assert_eq!(
            fs::read(&sentinel).expect("read sentinel"),
            b"preserve directory contents"
        );
    }

    #[test]
    fn caller_supplied_names_cannot_escape_temp_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        let outside = dir.path().join("outside.part");
        fs::write(&outside, b"keep me").expect("seed outside file");

        for name in [
            "../outside.part",
            "..\\outside.part",
            "C:\\outside.part",
            "C:/outside.part",
            "0000000000000000.part:stream",
        ] {
            assert!(
                matches!(store.open_resume(name, 0), Err(FsError::InvalidName)),
                "resume must refuse {name:?}"
            );
            assert!(
                matches!(store.discard_named(name), Err(FsError::InvalidName)),
                "discard must refuse {name:?}"
            );
        }
        assert_eq!(fs::read(&outside).expect("read outside file"), b"keep me");
    }

    #[test]
    fn create_new_collision_is_skipped_for_next_name() {
        let (_dir, store) = store();
        store.ensure_dir().expect("dir");
        fs::write(store.dir().join("aaaaaaaaaaaaaaaa.part"), b"someone else").expect("seed");
        let mut names = vec![
            "aaaaaaaaaaaaaaaa.part".to_owned(),
            "bbbbbbbbbbbbbbbb.part".to_owned(),
        ]
        .into_iter();

        let temp = store
            .create_fresh_with(|| names.next().expect("name"))
            .expect("create");

        assert_eq!(temp.name(), "bbbbbbbbbbbbbbbb.part");
        assert_eq!(
            fs::read(store.dir().join("aaaaaaaaaaaaaaaa.part")).expect("read"),
            b"someone else"
        );
    }

    #[test]
    fn repeated_collisions_fail_with_name_collision() {
        let (_dir, store) = store();
        store.ensure_dir().expect("dir");
        fs::write(store.dir().join("aaaaaaaaaaaaaaaa.part"), b"x").expect("seed");
        let result = store.create_fresh_with(|| "aaaaaaaaaaaaaaaa.part".to_owned());
        assert!(matches!(result, Err(FsError::NameCollision)));
    }

    /// Sink that records writes in memory and can inject a failure at write or sync.
    #[derive(Default)]
    struct FaultSink {
        written: Vec<u8>,
        fail_write: bool,
        fail_sync: bool,
    }

    impl DurableSink for FaultSink {
        fn write_all_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
            if self.fail_write {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "injected write"));
            }
            self.written.extend_from_slice(bytes);
            Ok(())
        }

        fn sync_durable(&mut self) -> io::Result<()> {
            if self.fail_sync {
                return Err(io::Error::other("injected sync"));
            }
            Ok(())
        }
    }

    fn job_downloading(total: u64) -> DownloadJob {
        let mut job = DownloadJob::new();
        job.begin_negotiation().expect("negotiate");
        job.handle_response(kattri_client_core::downloads::RangeResponse::Ok {
            content_length: Some(total),
            validators: Default::default(),
        })
        .expect("ok response");
        job
    }

    #[test]
    fn write_failure_leaves_offset_unchanged() {
        let mut job = job_downloading(10);
        let mut sink = FaultSink {
            fail_write: true,
            ..Default::default()
        };
        assert!(persist_chunk(&mut sink, &mut job, b"0123").is_err());
        assert_eq!(job.snapshot().durable_offset, 0);
    }

    #[test]
    fn sync_failure_leaves_offset_unchanged() {
        let mut job = job_downloading(10);
        let mut sink = FaultSink {
            fail_sync: true,
            ..Default::default()
        };
        assert!(persist_chunk(&mut sink, &mut job, b"0123").is_err());
        assert_eq!(job.snapshot().durable_offset, 0);
    }

    #[test]
    fn successful_sync_advances_offset_by_exact_chunk_length() {
        let mut job = job_downloading(10);
        let mut sink = FaultSink::default();
        persist_chunk(&mut sink, &mut job, b"0123").expect("persist");
        assert_eq!(job.snapshot().durable_offset, 4);
        persist_chunk(&mut sink, &mut job, b"456").expect("persist");
        assert_eq!(job.snapshot().durable_offset, 7);
        assert_eq!(sink.written, b"0123456");
    }

    #[test]
    fn resume_truncates_bytes_beyond_durable_offset() {
        let (_dir, store) = store();
        let mut temp = store.create_fresh().expect("create");
        temp.write_all_bytes(b"0123456789").expect("write");
        temp.sync_durable().expect("sync");
        let name = temp.name().to_owned();
        drop(temp);

        // Simulated crash: only the first 6 bytes were recorded as durable.
        let resumed = store.open_resume(&name, 6).expect("resume");
        assert_eq!(resumed.len(), 6);
        assert_eq!(fs::read(resumed.path()).expect("read"), b"012345");
    }

    #[test]
    fn temp_names_contain_no_title_or_item_id() {
        let (_dir, store) = store();
        let temp = store.create_fresh().expect("create");
        let name = temp.name();
        assert_eq!(name.len(), 16 + ".part".len());
        assert!(name.ends_with(".part"));
        assert!(name[..16].chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn overlong_temp_path_is_refused() {
        let (_dir, store) = store();
        let long_dir = store.dir().join("x".repeat(MAX_PATH_CHARS));
        let store = TempStore::new(long_dir);
        assert!(matches!(
            store.path_for("0000000000000000.part"),
            Err(FsError::PathTooLong)
        ));
    }

    fn quarantine_store() -> (tempfile::TempDir, TempStore, QuarantineStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        let quarantine = QuarantineStore::new(dir.path().join("quarantine"));
        (dir, store, quarantine)
    }

    fn temp_name(path: &Path) -> String {
        path.file_name()
            .and_then(|name| name.to_str())
            .expect("temp name")
            .to_owned()
    }

    #[test]
    fn quarantine_copies_the_bytes_and_removes_the_temp_file() {
        let (_dir, store, quarantine) = quarantine_store();
        let temp = committed_temp(&store, b"corrupt bytes");

        let outcome = quarantine
            .quarantine(&store, &temp_name(&temp))
            .expect("quarantine");

        let QuarantineOutcome::Kept(kept) = outcome else {
            panic!("a small file is kept: {outcome:?}");
        };
        assert_eq!(fs::read(&kept).expect("read kept"), b"corrupt bytes");
        assert!(!temp.exists(), "the temp file is removed after the copy");
        assert!(is_quarantine_name(&temp_name(&kept)));
    }

    #[test]
    fn quarantine_never_replaces_an_existing_file() {
        let (_dir, store, quarantine) = quarantine_store();
        quarantine.ensure_dir().expect("quarantine dir");
        let first = "00000000000000000001-000000-0123456789abcdef.corrupt";
        let second = "00000000000000000002-000000-0123456789abcdef.corrupt";
        fs::write(quarantine.dir().join(first), b"keep me").expect("seed");
        let temp = committed_temp(&store, b"new bytes");
        let mut candidates = [first, second].into_iter();

        let outcome = quarantine
            .quarantine_with(&store, &temp_name(&temp), |_| {
                candidates.next().expect("candidate").to_owned()
            })
            .expect("quarantine");

        assert_eq!(
            outcome,
            QuarantineOutcome::Kept(quarantine.dir().join(second))
        );
        assert_eq!(
            fs::read(quarantine.dir().join(first)).expect("seed"),
            b"keep me"
        );
        assert_eq!(
            fs::read(quarantine.dir().join(second)).expect("copy"),
            b"new bytes"
        );
        assert!(!temp.exists());
    }

    #[test]
    fn quarantine_leaves_an_oversized_file_for_the_caller() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = TempStore::new(dir.path().join("tmp"));
        let quarantine = QuarantineStore::with_limits(
            dir.path().join("quarantine"),
            QuarantineLimits {
                max_files: 4,
                max_bytes: 100,
                max_file_bytes: 4,
            },
        );
        let temp = committed_temp(&store, b"12345");

        let outcome = quarantine
            .quarantine(&store, &temp_name(&temp))
            .expect("quarantine");

        assert_eq!(outcome, QuarantineOutcome::TooLarge { bytes: 5 });
        assert!(temp.exists(), "the caller still owns the file");
        assert!(
            !quarantine.dir().exists(),
            "nothing is created for a refused file"
        );
    }

    #[test]
    fn quarantine_of_a_missing_temp_file_is_not_an_error() {
        let (_dir, store, quarantine) = quarantine_store();
        assert_eq!(
            quarantine
                .quarantine(&store, "0123456789abcdef.part")
                .expect("missing is fine"),
            QuarantineOutcome::Missing
        );
    }

    #[test]
    fn quarantine_refuses_names_that_are_not_temp_files() {
        let (_dir, store, quarantine) = quarantine_store();
        for name in [
            "",
            "../../outside.part",
            "0123456789abcdef",
            "0123456789abcdeZ.part",
        ] {
            assert!(
                matches!(
                    quarantine.quarantine(&store, name),
                    Err(FsError::InvalidName)
                ),
                "{name:?} must be refused"
            );
        }
    }

    #[test]
    fn prune_keeps_the_newest_files_within_count_and_byte_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let quarantine = QuarantineStore::with_limits(
            dir.path().join("quarantine"),
            QuarantineLimits {
                max_files: 2,
                max_bytes: 45,
                max_file_bytes: 100,
            },
        );
        quarantine.ensure_dir().expect("dir");
        let names = [
            "00000000000000000001-000000-0000000000000001.corrupt",
            "00000000000000000002-000000-0000000000000002.corrupt",
            "00000000000000000003-000000-0000000000000003.corrupt",
        ];
        for (index, name) in names.iter().enumerate() {
            fs::write(quarantine.dir().join(name), vec![0u8; (index + 1) * 10]).expect("seed");
        }
        let foreign = quarantine.dir().join("notes.txt");
        fs::write(&foreign, vec![0u8; 1000]).expect("foreign");
        fs::create_dir(
            quarantine
                .dir()
                .join("00000000000000000004-000000-0000000000000004.corrupt"),
        )
        .expect("directory with a quarantine-shaped name");

        let pruned = quarantine.prune().expect("prune");

        // 10 + 20 + 30 = 60 bytes: the oldest file goes for the count bound, then the
        // next one for the byte bound.
        assert_eq!(
            pruned,
            QuarantinePrune {
                removed: 2,
                retained: 1,
                retained_bytes: 30
            }
        );
        assert!(!quarantine.dir().join(names[0]).exists());
        assert!(!quarantine.dir().join(names[1]).exists());
        assert!(quarantine.dir().join(names[2]).exists());
        assert!(foreign.exists(), "a foreign file is never removed");
    }

    #[cfg(unix)]
    #[test]
    fn quarantine_refuses_a_symlink_source_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let (dir, store, quarantine) = quarantine_store();
        store.ensure_dir().expect("tmp");
        let target = dir.path().join("outside.bin");
        fs::write(&target, b"keep outside").expect("target");
        symlink(&target, store.dir().join("0123456789abcdef.part")).expect("link");

        let result = quarantine.quarantine(&store, "0123456789abcdef.part");

        assert!(result.is_err(), "a leaf link is not a temp file");
        assert_eq!(fs::read(&target).expect("target"), b"keep outside");
        assert!(
            !quarantine.dir().exists()
                || fs::read_dir(quarantine.dir())
                    .expect("dir")
                    .next()
                    .is_none(),
            "nothing is quarantined"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prune_never_follows_a_link_with_a_quarantine_name() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let quarantine = QuarantineStore::with_limits(
            dir.path().join("quarantine"),
            QuarantineLimits {
                max_files: 0,
                max_bytes: 0,
                max_file_bytes: 100,
            },
        );
        quarantine.ensure_dir().expect("dir");
        let target = dir.path().join("outside.bin");
        fs::write(&target, b"keep outside").expect("target");
        symlink(
            &target,
            quarantine
                .dir()
                .join("00000000000000000001-000000-0000000000000001.corrupt"),
        )
        .expect("link");

        let pruned = quarantine.prune().expect("prune");

        assert_eq!(pruned, QuarantinePrune::default());
        assert_eq!(fs::read(&target).expect("target"), b"keep outside");
    }

    #[test]
    fn missing_quarantine_directory_is_fine_and_is_created_on_demand() {
        let (_dir, _store, quarantine) = quarantine_store();

        assert_eq!(
            quarantine
                .prune()
                .expect("a missing folder is not an error"),
            QuarantinePrune::default()
        );
        assert!(!quarantine.dir().exists());

        quarantine.ensure_dir().expect("create");
        assert!(quarantine.dir().is_dir());
    }

    #[test]
    fn quarantine_directory_that_is_a_file_is_refused() {
        let (_dir, store, quarantine) = quarantine_store();
        fs::write(quarantine.dir(), b"not a directory").expect("file");
        let temp = committed_temp(&store, b"corrupt bytes");

        assert!(matches!(
            quarantine.ensure_dir(),
            Err(FsError::UnsafeDirectory)
        ));
        assert!(matches!(quarantine.prune(), Err(FsError::UnsafeDirectory)));
        assert!(matches!(
            quarantine.quarantine(&store, &temp_name(&temp)),
            Err(FsError::UnsafeDirectory)
        ));
        assert!(temp.exists(), "the caller still owns the source");
        assert_eq!(
            fs::read(quarantine.dir()).expect("file"),
            b"not a directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn quarantine_refuses_a_linked_directory_and_leaves_its_target_alone() {
        use std::os::unix::fs::symlink;

        let (dir, store, _) = quarantine_store();
        let quarantine = QuarantineStore::with_limits(
            dir.path().join("quarantine"),
            QuarantineLimits {
                max_files: 0,
                max_bytes: 0,
                max_file_bytes: 100,
            },
        );
        let target = dir.path().join("outside");
        fs::create_dir(&target).expect("target");
        let seeded = "00000000000000000001-000000-0000000000000001.corrupt";
        fs::write(target.join(seeded), b"keep outside").expect("seed");
        fs::write(target.join("notes.txt"), b"foreign").expect("foreign");
        symlink(&target, quarantine.dir()).expect("link");
        let temp = committed_temp(&store, b"corrupt bytes");

        assert!(matches!(
            quarantine.ensure_dir(),
            Err(FsError::UnsafeDirectory)
        ));
        // A zero bound would delete the seeded file if the prune followed the link.
        assert!(matches!(quarantine.prune(), Err(FsError::UnsafeDirectory)));
        assert!(matches!(
            quarantine.quarantine(&store, &temp_name(&temp)),
            Err(FsError::UnsafeDirectory)
        ));

        assert!(temp.exists(), "the caller still owns the source");
        assert_eq!(
            fs::read(target.join(seeded)).expect("seed"),
            b"keep outside"
        );
        assert_eq!(
            fs::read(target.join("notes.txt")).expect("foreign"),
            b"foreign"
        );
        assert_eq!(
            fs::read_dir(&target).expect("target").count(),
            2,
            "nothing is written through the link"
        );
    }

    #[cfg(windows)]
    #[test]
    fn quarantine_refuses_a_linked_directory_when_a_link_can_be_created() {
        use std::os::windows::fs::symlink_dir;

        let (dir, store, _) = quarantine_store();
        let quarantine = QuarantineStore::with_limits(
            dir.path().join("quarantine"),
            QuarantineLimits {
                max_files: 0,
                max_bytes: 0,
                max_file_bytes: 100,
            },
        );
        let target = dir.path().join("outside");
        fs::create_dir(&target).expect("target");
        let seeded = "00000000000000000001-000000-0000000000000001.corrupt";
        fs::write(target.join(seeded), b"keep outside").expect("seed");
        if symlink_dir(&target, quarantine.dir()).is_err() {
            // Creating a link needs Developer Mode or SeCreateSymbolicLinkPrivilege.
            // The review harness covers a junction; this test claims nothing here.
            return;
        }
        let temp = committed_temp(&store, b"corrupt bytes");

        assert!(matches!(
            quarantine.ensure_dir(),
            Err(FsError::UnsafeDirectory)
        ));
        assert!(matches!(quarantine.prune(), Err(FsError::UnsafeDirectory)));
        assert!(matches!(
            quarantine.quarantine(&store, &temp_name(&temp)),
            Err(FsError::UnsafeDirectory)
        ));

        assert!(temp.exists(), "the caller still owns the source");
        assert_eq!(
            fs::read(target.join(seeded)).expect("seed"),
            b"keep outside"
        );
    }
}

#[cfg(test)]
mod disk_space_tests {
    use super::*;

    #[test]
    fn margin_is_five_percent_rounded_up() {
        assert_eq!(required_free_bytes(1000), Some(1050));
        assert_eq!(required_free_bytes(1), Some(2));
        assert_eq!(required_free_bytes(0), Some(0));
        assert_eq!(required_free_bytes(u64::MAX), None);
    }

    #[test]
    fn near_full_volume_at_exact_file_size_is_refused() {
        assert_eq!(
            check_free_space(1000, 1000),
            Err(SpaceShortfall {
                required: 1050,
                available: 1000
            })
        );
    }

    #[test]
    fn one_byte_under_the_margin_is_refused_and_the_margin_is_accepted() {
        assert!(check_free_space(1049, 1000).is_err());
        assert!(check_free_space(1050, 1000).is_ok());
    }

    #[test]
    fn full_volume_refuses_any_nonempty_download() {
        assert!(check_free_space(0, 1).is_err());
        assert!(check_free_space(1, 1).is_err());
        assert!(check_free_space(2, 1).is_ok());
    }

    #[test]
    fn empty_download_fits_even_on_a_full_volume() {
        assert!(check_free_space(0, 0).is_ok());
    }

    #[test]
    fn overflowing_requirement_is_refused() {
        assert_eq!(
            check_free_space(u64::MAX, u64::MAX),
            Err(SpaceShortfall {
                required: u64::MAX,
                available: u64::MAX
            })
        );
    }
}

#[cfg(test)]
mod lock_retry_tests {
    use super::*;

    fn sharing_violation() -> io::Error {
        io::Error::from_raw_os_error(32)
    }

    #[test]
    fn lock_error_is_retried_until_the_open_succeeds() {
        let mut calls = 0u32;
        let result = open_with_retry(|| {
            calls += 1;
            if calls < OPEN_ATTEMPTS {
                Err(sharing_violation())
            } else {
                Ok(calls)
            }
        });
        assert_eq!(result.expect("open after retries"), OPEN_ATTEMPTS);
        assert_eq!(calls, OPEN_ATTEMPTS);
    }

    #[test]
    fn lock_error_gives_up_after_bounded_attempts() {
        let mut calls = 0u32;
        let result: io::Result<()> = open_with_retry(|| {
            calls += 1;
            Err(sharing_violation())
        });
        assert!(result.is_err());
        assert_eq!(calls, OPEN_ATTEMPTS, "retries are bounded");
    }

    #[test]
    fn permission_denied_counts_as_a_lock_and_is_retried() {
        let mut calls = 0u32;
        let result = open_with_retry(|| {
            calls += 1;
            if calls == 1 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 2);
    }

    #[test]
    fn other_errors_are_not_retried() {
        let mut calls = 0u32;
        let result: io::Result<()> = open_with_retry(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}
