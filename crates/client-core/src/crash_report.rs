//! Local crash reporting. No network, no telemetry, nothing uploaded.
//!
//! - Off by default. [`plan_panic_write`] returns nothing while the setting is off, and
//!   [`write_panic_report`] then touches no file at all.
//! - A crash summary is plain text built from the app version, the panic message after
//!   [`redact`], and crate names only (no paths, no memory). It is safe to share.
//! - When the panic hook records a crash, it also captures a backtrace and appends a
//!   `frames:` section of sanitized symbol-only frames (`crate::module::function`). Every
//!   frame is produced by [`sanitize_backtrace_frames`], which strips file paths, source
//!   locations, memory addresses, URLs, tokens, and all other non-symbol text, then bounds
//!   the result to [`MAX_FRAMES`] frames of at most [`MAX_FRAME_LEN`] characters each. If
//!   capture or sanitization yields no frames, the report is exactly the message-only
//!   summary it was before backtraces existed.
//! - Crash files are named by timestamp and app version. [`files_to_prune`] keeps the
//!   newest [`KEEP_LAST`] in the crash directory and removes the rest.
//! - The hook is installed once per process by [`install_gated_panic_hook`] and reads a
//!   [`CrashReportingGate`] at panic time, so opting in or out applies at once. Installing
//!   it while reporting is off creates no file or directory, and a later call installs no
//!   second hook. [`install_panic_hook`] keeps its old signature and delegates to it.
//! - The report header carries the build's OS and architecture, then the app version,
//!   timestamp, crate names, redacted message and sanitized frames.
//! - Saved reports are listed by [`saved_reports`], acknowledged by
//!   [`acknowledge_reports`] and removed only by an explicit [`purge_saved_reports`].
//!   Every file operation treats the directory as owner data: links and unrelated files
//!   are never followed, listed or deleted.
//! - Writing a file never panics; a write error is ignored by the hook.
//!
//! The credential and URL rules come from `kattri-guard`, the one shared denylist. Thresholds
//! marked [UNCONFIRMED] are proposals.

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Number of crash files kept on disk.
pub const KEEP_LAST: usize = 5;

/// Maximum number of backtrace frames written to one crash report.
pub const MAX_FRAMES: usize = 32;

/// Maximum number of characters in one sanitized backtrace frame.
pub const MAX_FRAME_LEN: usize = 160;

/// Maximum number of characters kept from one redacted panic or error message.
pub const MAX_MESSAGE_LEN: usize = 4096;

/// Age in seconds after which an orphaned crash temp file or empty reservation is removed.
pub const STALE_TMP_AGE_SECS: u64 = 60 * 60;

/// Marker file that records which saved reports the user has acknowledged.
const ACKNOWLEDGED_FILE: &str = ".acknowledged";

/// Upper bound on bytes read from the acknowledgment marker.
const MAX_ACKNOWLEDGED_BYTES: u64 = 256 * 1024;

/// Upper bound on names kept from the acknowledgment marker.
const MAX_ACKNOWLEDGED_NAMES: usize = 1024;

/// Longest version component accepted in a saved report name.
const MAX_VERSION_LEN: usize = 32;

/// Upper bound on the `-1`, `-2`, ... fallbacks tried for one file name.
const MAX_NAME_ATTEMPTS: u32 = 1024;

/// Crash reporting setting. Off unless the user turns it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CrashReportingSettings {
    pub enabled: bool,
}

impl CrashReportingSettings {
    /// Reads the saved `diagnostics.crash_reporting` switch. A missing switch is off.
    pub fn from_diagnostics(diagnostics: &kattri_settings::schema::DiagnosticsSettings) -> Self {
        Self {
            enabled: diagnostics.crash_reporting,
        }
    }
}

/// Live switch shared with the installed panic hook.
///
/// The hook reads it when a panic happens, so the settings page can turn reporting on or
/// off without a restart. Clones share one switch; the app keeps a clone and the hook owns
/// another.
#[derive(Clone, Debug, Default)]
pub struct CrashReportingGate {
    enabled: Arc<AtomicBool>,
}

impl CrashReportingGate {
    /// A switch that starts in `enabled`.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
        }
    }

    /// Whether reporting is on right now.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Turn reporting on or off. The next panic sees the new value.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }
}

/// Plain-text crash summary. Build it with [`CrashSummary::new`], which redacts and limits
/// every field. Use [`CrashSummary::with_frames`] to attach sanitized backtrace frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashSummary {
    app_version: String,
    timestamp_secs: u64,
    message: String,
    crates: Vec<String>,
    frames: Vec<String>,
}

impl CrashSummary {
    /// Build a summary. `panic_message` is redacted. `crate_names` keeps only names made of
    /// `[A-Za-z0-9_-]` up to 64 characters; anything that looks like a path is dropped.
    /// The summary carries no backtrace frames; see [`CrashSummary::new_with_frames`].
    pub fn new(
        app_version: &str,
        timestamp_secs: u64,
        panic_message: &str,
        crate_names: &[&str],
    ) -> Self {
        let crates = crate_names
            .iter()
            .filter(|name| is_crate_name(name))
            .map(|name| (*name).to_owned())
            .collect();
        Self {
            app_version: sanitize_version(app_version),
            timestamp_secs,
            message: bound_message(&scrub_paths(&redact(panic_message))),
            crates,
            frames: Vec::new(),
        }
    }

    /// Build a summary like [`CrashSummary::new`], keeping only the frames that survive
    /// [`sanitize_backtrace_frames`] rules when each entry is read as one raw frame line.
    pub fn new_with_frames(
        app_version: &str,
        timestamp_secs: u64,
        panic_message: &str,
        crate_names: &[&str],
        frames: &[String],
    ) -> Self {
        Self::new(app_version, timestamp_secs, panic_message, crate_names).with_frames(frames)
    }

    /// Attach backtrace frames. Each entry is sanitized as one raw frame line, so paths,
    /// addresses, URLs, tokens, and other non-symbol text never reach the report. At most
    /// [`MAX_FRAMES`] frames of at most [`MAX_FRAME_LEN`] characters are kept.
    pub fn with_frames(mut self, frames: &[String]) -> Self {
        self.frames = sanitize_frame_lines(frames.iter().map(String::as_str));
        self
    }

    /// The sanitized backtrace frames attached to this summary, in capture order.
    pub fn frames(&self) -> &[String] {
        &self.frames
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// The text written to the summary file. With no frames this is exactly the
    /// message-only summary; with frames, a `frames:` section follows the message line.
    /// The OS and architecture come from compile-time constants, never from the panic.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("Kattri crash summary\n");
        out.push_str(&format!("os: {}\n", std::env::consts::OS));
        out.push_str(&format!("arch: {}\n", std::env::consts::ARCH));
        out.push_str(&format!("version: {}\n", self.app_version));
        out.push_str(&format!("unix_time: {}\n", self.timestamp_secs));
        out.push_str(&format!("crates: {}\n", self.crates.join(", ")));
        out.push_str(&format!("message: {}\n", self.message));
        if !self.frames.is_empty() {
            out.push_str("frames:\n");
            for (index, frame) in self.frames.iter().enumerate() {
                out.push_str(&format!("  {index}: {frame}\n"));
            }
        }
        out
    }

    /// File name for this crash, for example `crash-1700000000-1.2.3.txt`.
    pub fn file_name(&self) -> String {
        format!("crash-{}-{}.txt", self.timestamp_secs, self.app_version)
    }
}

/// The summary to write for a panic, or `None` when crash reporting is off.
/// With the setting off, no file is written at all.
pub fn plan_panic_write(
    settings: CrashReportingSettings,
    summary: &CrashSummary,
) -> Option<String> {
    settings.enabled.then(|| summary.render())
}

/// Write the crash summary for one panic into `dir` when reporting is enabled.
///
/// Returns `Ok(None)` without touching the file system when reporting is off. When it is on,
/// the summary is written to a temporary name and renamed into place, and then the crash
/// directory is pruned to [`KEEP_LAST`] files. Returns the path of the new file.
pub fn write_panic_report(
    dir: &Path,
    settings: CrashReportingSettings,
    app_version: &str,
    timestamp_secs: u64,
    panic_message: &str,
    crate_names: &[&str],
) -> io::Result<Option<PathBuf>> {
    let summary = CrashSummary::new(app_version, timestamp_secs, panic_message, crate_names);
    write_summary(dir, settings, &summary)
}

/// Like [`write_panic_report`], but the summary carries `frames` after each entry is
/// sanitized as one raw frame line (see [`sanitize_backtrace_frames`]). Frames that yield
/// nothing usable produce exactly the message-only report of [`write_panic_report`].
pub fn write_panic_report_with_frames(
    dir: &Path,
    settings: CrashReportingSettings,
    app_version: &str,
    timestamp_secs: u64,
    panic_message: &str,
    crate_names: &[&str],
    frames: &[String],
) -> io::Result<Option<PathBuf>> {
    let summary = CrashSummary::new_with_frames(
        app_version,
        timestamp_secs,
        panic_message,
        crate_names,
        frames,
    );
    write_summary(dir, settings, &summary)
}

fn write_summary(
    dir: &Path,
    settings: CrashReportingSettings,
    summary: &CrashSummary,
) -> io::Result<Option<PathBuf>> {
    let Some(text) = plan_panic_write(settings, summary) else {
        return Ok(None);
    };
    fs::create_dir_all(dir)?;
    if !is_real_directory(dir)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "crash directory is a link, not a directory",
        ));
    }
    let final_path = reserve_report_path(dir, &summary.file_name())?;
    if let Err(error) = write_temp_and_publish(dir, &final_path, text.as_bytes()) {
        // Do not leave an empty reservation or a half-written temporary behind.
        let _ = fs::remove_file(&final_path);
        return Err(error);
    }
    // The report is durable now; a stale entry that cannot be removed must not
    // turn a successful write into an error.
    let _ = prune_crash_directory(dir);
    Ok(Some(final_path))
}

/// Reserve a report path that no other writer owns.
///
/// The base name is `crash-<unix seconds>-<version>.txt`; when it already exists
/// (two reports in the same second), `-1`, `-2`, ... is appended before the
/// extension. The empty file is created exclusively, so concurrent writers cannot
/// choose the same name and a planted link is never followed: `create_new` fails
/// on any existing entry. The caller replaces the reservation with the finished
/// report. [`saved_reports`] ignores empty files, so a reservation left by a hard
/// crash is never shown as a report.
fn reserve_report_path(dir: &Path, file_name: &str) -> io::Result<PathBuf> {
    let stem = file_name.strip_suffix(".txt").unwrap_or(file_name);
    let names = (0..MAX_NAME_ATTEMPTS).map(|suffix| {
        if suffix == 0 {
            file_name.to_owned()
        } else {
            format!("{stem}-{suffix}.txt")
        }
    });
    create_exclusive(dir, names).map(|(path, _)| path)
}

/// Write `bytes` to a fresh temporary file and rename it over `final_path`.
///
/// The temporary is created with `create_new`, so a link planted at a
/// predictable temporary name is never opened or truncated; the next name is
/// tried instead. `sync_all` makes the content durable before the atomic rename
/// publishes it. On failure the temporary file is removed.
fn write_temp_and_publish(dir: &Path, final_path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = final_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let names = (0..MAX_NAME_ATTEMPTS).map(|attempt| {
        if attempt == 0 {
            format!("{file_name}.tmp")
        } else {
            format!("{file_name}.{attempt}.tmp")
        }
    });
    let (temp_path, mut file) = create_exclusive(dir, names)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp_path, final_path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// Create the first of `names` that does not exist, exclusively.
///
/// `create_new` never follows an existing link or reuses an existing file, so the
/// returned handle owns a name nobody else has.
fn create_exclusive(
    dir: &Path,
    names: impl Iterator<Item = String>,
) -> io::Result<(PathBuf, fs::File)> {
    for name in names {
        let path = dir.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free crash file name",
    ))
}

/// Whether `dir` exists, is a directory, and is not a link to one.
fn is_real_directory(dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => Ok(metadata.file_type().is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Record an error message from the running app through the same redaction and retention as
/// a panic. Ordinary errors do not stop the app, so callers ignore a failed write.
///
/// Off by default: with reporting off this returns `Ok(None)` and touches no file.
pub fn record_error_report(
    dir: &Path,
    settings: CrashReportingSettings,
    app_version: &str,
    error_text: &str,
) -> io::Result<Option<PathBuf>> {
    write_panic_report(dir, settings, app_version, unix_now(), error_text, &[])
}

/// The one gate owned by the installed hook, if any.
static GATED_HOOK: OnceLock<CrashReportingGate> = OnceLock::new();

/// Guards installation so the hook chain is never extended twice.
static GATED_HOOK_INSTALL: Once = Once::new();

/// Install the panic hook once per process; it reads `gate` at panic time.
///
/// The hook is installed even when reporting is off. It checks the gate when a panic
/// happens, so a later opt-in works without a restart, and installing creates no file or
/// directory. Repeated calls install nothing more and return the gate the first hook uses,
/// so a rebuilt app cannot leave an orphan hook chain behind. The previous hook runs
/// first, so panic output still reaches stderr. With reporting on, the hook captures a
/// backtrace with [`Backtrace::force_capture`], sanitizes it to symbol-only frames (see
/// [`sanitize_backtrace_frames`]), and writes it with the message. A capture that yields no
/// usable frames falls back to the message-only report.
pub fn install_gated_panic_hook(
    dir: PathBuf,
    gate: CrashReportingGate,
    app_version: &'static str,
    crate_names: &'static [&'static str],
) -> CrashReportingGate {
    let installed = GATED_HOOK.get_or_init(|| gate).clone();
    GATED_HOOK_INSTALL.call_once(|| {
        let hook_gate = installed.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            let message = payload_text(info.payload());
            // A failed write must not panic inside the hook, so the error is discarded.
            let _ = write_hook_report_gated(&dir, &hook_gate, app_version, &message, crate_names);
        }));
    });
    installed
}

/// Install a panic hook with a fixed setting, keeping the original signature.
///
/// This delegates to [`install_gated_panic_hook`], so it also installs at most one hook per
/// process. Use the gated form when the setting can change while the app runs.
pub fn install_panic_hook(
    dir: PathBuf,
    settings: CrashReportingSettings,
    app_version: &'static str,
    crate_names: &'static [&'static str],
) {
    let _ = install_gated_panic_hook(
        dir,
        CrashReportingGate::new(settings.enabled),
        app_version,
        crate_names,
    );
}

/// The panic-hook write path, split out so tests can exercise it without installing a
/// global panic hook. The gate is checked before the backtrace capture; while it is off,
/// no file system call is made.
fn write_hook_report_gated(
    dir: &Path,
    gate: &CrashReportingGate,
    app_version: &str,
    panic_message: &str,
    crate_names: &[&str],
) -> io::Result<Option<PathBuf>> {
    if !gate.is_enabled() {
        return Ok(None);
    }
    let frames = captured_frames_for(gate);
    write_panic_report_with_frames(
        dir,
        CrashReportingSettings { enabled: true },
        app_version,
        unix_now(),
        panic_message,
        crate_names,
        &frames,
    )
}

/// Frames for a panic report: captured and sanitized while the gate is on, empty (and
/// therefore message-only) while it is off.
fn captured_frames_for(gate: &CrashReportingGate) -> Vec<String> {
    if gate.is_enabled() {
        capture_backtrace_frames()
    } else {
        Vec::new()
    }
}

/// Capture the current stack and return its sanitized frames. The leading capture
/// machinery frames (`std::backtrace*`) are dropped; every other frame has already been
/// reduced to a symbol by [`sanitize_backtrace_frames`]. An unsupported or failed capture
/// yields no frames, so callers fall back to the message-only report.
fn capture_backtrace_frames() -> Vec<String> {
    let backtrace = Backtrace::force_capture();
    if backtrace.status() != BacktraceStatus::Captured {
        return Vec::new();
    }
    let frames = sanitize_backtrace_frames(&format!("{backtrace}"));
    let start = frames
        .iter()
        .position(|frame| !frame.starts_with("std::backtrace"))
        .unwrap_or(frames.len());
    frames[start..].to_vec()
}

/// The text of a panic payload. Only `&str` and `String` payloads carry text.
fn payload_text(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_owned();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "non-text panic payload".to_owned()
}

/// Reduce raw backtrace text to privacy-safe, symbol-only frames.
///
/// Accepts both the multi-line `Display` form produced by formatting a
/// [`Backtrace`] (one `index: symbol` line, then an indented `at path:line` line per
/// frame) and the single-line `Debug` form (`Backtrace [{ fn: "...", file: ... }]`).
/// Each surviving frame is a namespace path such as `crate::module::function`:
///
/// - leading frame indexes are removed, and file-location (`at ...`), header, and note
///   lines are dropped, so no source path, line, or column number can survive;
/// - the first non-address token of a frame line is the candidate symbol, and it must be
///   ASCII made only of letters, digits, `_`, `:`, `$`, `{`, and `}` — any `/`, `\`, `.`,
///   `@`, `=`, URL, or other punctuation rejects the frame, as do hex memory addresses,
///   prose words with no `::`, and empty or malformed `::` segments;
/// - a trailing Rustc hash segment (`::h` plus at least eight hex digits) is stripped;
/// - at most [`MAX_FRAMES`] frames are kept, each truncated to [`MAX_FRAME_LEN`]
///   characters; the result is deterministic for a given input.
///
/// This function is pure and total: any input, including empty or garbage text, yields a
/// bounded list (possibly empty) without panicking.
pub fn sanitize_backtrace_frames(raw: &str) -> Vec<String> {
    if raw.contains("fn: \"") {
        sanitize_debug_frames(raw)
    } else {
        sanitize_frame_lines(raw.lines())
    }
}

/// Collect sanitized frames from the text lines / entries of a raw backtrace, stopping
/// once [`MAX_FRAMES`] frames have been kept.
fn sanitize_frame_lines<'a>(raw: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut frames = Vec::new();
    for line in raw {
        if frames.len() >= MAX_FRAMES {
            break;
        }
        if let Some(frame) = sanitize_frame_line(line) {
            frames.push(frame);
        }
    }
    frames
}

/// Extract the `fn: "..."` symbols from the single-line `Debug` backtrace form, dropping
/// every `file:` / `line:` field before it can reach the report.
fn sanitize_debug_frames(raw: &str) -> Vec<String> {
    let mut frames = Vec::new();
    let mut rest = raw;
    while frames.len() < MAX_FRAMES {
        let Some(start) = rest.find("fn: \"") else {
            break;
        };
        rest = &rest[start + "fn: \"".len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        if let Some(frame) = sanitize_symbol(&rest[..end]) {
            frames.push(frame);
        }
        rest = &rest[end + 1..];
    }
    frames
}

/// Reduce one raw frame line to a sanitized symbol, or `None` when the line carries no
/// usable symbol (locations, headers, notes, addresses, and prose all yield `None`).
fn sanitize_frame_line(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty()
        || starts_with_ascii_ci(line, "at ")
        || starts_with_ascii_ci(line, "at\t")
        || starts_with_ascii_ci(line, "note:")
        || starts_with_ascii_ci(line, "stack backtrace")
    {
        return None;
    }
    let rest = strip_frame_index(line);
    let candidate = rest
        .split_whitespace()
        .find(|token| !is_memory_address(token) && *token != "-" && *token != "->")?;
    sanitize_symbol(candidate)
}

/// One kept character class for a symbol segment character after the first.
fn is_symbol_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '$' | '{' | '}')
}

/// Reduce one candidate token to a sanitized symbol, or `None` when it is not a plain
/// namespace path of symbol characters with at least one `::` separator.
fn sanitize_symbol(symbol: &str) -> Option<String> {
    let token = symbol.trim().trim_end_matches([',', ';']);
    if token.is_empty() || !token.is_ascii() {
        return None;
    }
    if !token.chars().all(is_symbol_char) {
        return None;
    }
    let mut cleaned: String = token.chars().take(MAX_FRAME_LEN).collect();
    let trimmed_len = cleaned.trim_end_matches(':').len();
    cleaned.truncate(trimmed_len);
    if let Some((head, last)) = cleaned.rsplit_once("::")
        && !head.is_empty()
        && is_hash_segment(last)
    {
        cleaned = head.to_owned();
    }
    if !is_symbol_path(&cleaned) {
        return None;
    }
    Some(cleaned)
}

/// Whether `symbol` is a non-empty `::`-separated path whose segments are identifiers
/// (or `{{closure}}`) starting with a letter, `_`, or `{`.
fn is_symbol_path(symbol: &str) -> bool {
    if !symbol.contains("::")
        || symbol.starts_with(':')
        || symbol.ends_with(':')
        || symbol.contains(":::")
    {
        return false;
    }
    symbol.split("::").all(|segment| {
        if segment == "{{closure}}" {
            return true;
        }
        let mut chars = segment.chars();
        match chars.next() {
            Some(first) if first.is_ascii_alphabetic() || first == '_' || first == '{' => {}
            _ => return false,
        }
        chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '{' | '}'))
    })
}

/// Whether a token is a hex memory address such as `0x00007ff6deadbeef`.
fn is_memory_address(token: &str) -> bool {
    let token = token.trim_end_matches([',', ';']);
    match token.get(..2) {
        Some(prefix) if prefix.eq_ignore_ascii_case("0x") => {
            token.len() > 2 && token[2..].chars().all(|c| c.is_ascii_hexdigit())
        }
        _ => false,
    }
}

/// Whether a symbol segment looks like a Rustc compiler hash suffix: `h` followed by at
/// least eight hex digits.
fn is_hash_segment(segment: &str) -> bool {
    segment.len() >= 9
        && segment.starts_with('h')
        && segment[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Strip a leading `12:` / `12.` / `12)` frame index from a backtrace line.
fn strip_frame_index(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 0 || index >= bytes.len() || !matches!(bytes[index], b':' | b'.' | b')') {
        return line;
    }
    line[index + 1..].trim_start()
}

/// Case-insensitive ASCII prefix check that never slices a multi-byte character.
fn starts_with_ascii_ci(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Remove crash files beyond the newest [`KEEP_LAST`] and stale leftovers.
///
/// Only names that match [`parse_report_name`] are considered, so other files in
/// the directory are never touched. A link is never followed or removed. An empty
/// report file is either an in-progress reservation (kept) or a hard-crash
/// leftover (removed once stale), never a saved report.
fn prune_crash_directory(dir: &Path) -> io::Result<()> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(report) = parse_report_name(&name) else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if report.is_temp {
            // An interrupted write leaves its temporary behind. Remove it only
            // once it is old enough that no writer can still own it.
            if is_stale(&metadata) {
                let _ = fs::remove_file(entry.path());
            }
            continue;
        }
        if metadata.len() == 0 {
            // A fresh reservation belongs to a writer that may still be active;
            // an old one is a leftover from a hard crash.
            if is_stale(&metadata) {
                let _ = fs::remove_file(entry.path());
            }
            continue;
        }
        files.push((name, report.stamp));
    }
    for name in files_to_prune(files) {
        // Best effort: one stale entry that cannot be removed must not block the
        // rest or fail the write that already succeeded.
        let _ = fs::remove_file(dir.join(name));
    }
    Ok(())
}

/// Whether a file's modification time is at least [`STALE_TMP_AGE_SECS`] old.
///
/// The name stamp is caller-supplied and can be old, new or bogus; the mtime is
/// set by the file system, so it is the honest age of a leftover.
fn is_stale(metadata: &fs::Metadata) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age.as_secs() >= STALE_TMP_AGE_SECS)
}

/// A crash file name that matches the app's own grammar.
struct ReportName {
    /// Unix-seconds stamp from the name.
    stamp: u64,
    /// Whether this is an in-progress temporary rather than a report.
    is_temp: bool,
}

/// Parse a crash file name.
///
/// Generated reports are `crash-<unix seconds>-<version>.txt`, with `-<n>`
/// appended when two reports share a second and `.tmp` while one is being
/// written. The legacy form is `crash-<unix seconds>.txt`. Everything else,
/// including `crash-notes.txt`, is not a report and is never listed, pruned or
/// purged.
fn parse_report_name(name: &str) -> Option<ReportName> {
    let (base, is_temp) = match name.strip_suffix(".tmp") {
        Some(base) => (base, true),
        None => (name, false),
    };
    let report = match base.strip_suffix(".txt") {
        Some(report) => report,
        // A collided temporary gets one numeric attempt before `.tmp`.
        None if is_temp => base
            .rsplit_once('.')
            .filter(|(_, attempt)| {
                !attempt.is_empty() && attempt.bytes().all(|b| b.is_ascii_digit())
            })
            .and_then(|(report, _)| report.strip_suffix(".txt"))?,
        None => return None,
    };
    let rest = report.strip_prefix("crash-")?;
    let (stamp_text, tail) = match rest.split_once('-') {
        Some((stamp, tail)) => (stamp, Some(tail)),
        None => (rest, None),
    };
    if stamp_text.is_empty() || !stamp_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let stamp = stamp_text.parse::<u64>().ok()?;
    if let Some(tail) = tail
        && !is_report_tail(tail)
    {
        return None;
    }
    Some(ReportName { stamp, is_temp })
}

/// Whether `tail` is a sanitized version, optionally followed by `-<n>`.
fn is_report_tail(tail: &str) -> bool {
    if tail.is_empty() || tail.len() > MAX_VERSION_LEN + 1 + 10 {
        return false;
    }
    if !tail
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    {
        return false;
    }
    if tail.len() <= MAX_VERSION_LEN {
        return true;
    }
    match tail.rsplit_once('-') {
        Some((version, suffix)) => {
            !version.is_empty()
                && version.len() <= MAX_VERSION_LEN
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

/// Given `(file name, unix seconds)` pairs, return the names to delete so only the newest
/// [`KEEP_LAST`] remain. Ties are broken by name so the result is deterministic.
pub fn files_to_prune(mut files: Vec<(String, u64)>) -> Vec<String> {
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    files
        .into_iter()
        .skip(KEEP_LAST)
        .map(|(name, _)| name)
        .collect()
}

/// One saved local crash or error report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReport {
    /// Full path of the report file.
    pub path: PathBuf,
    /// Unix-seconds stamp from the file name.
    pub timestamp_secs: u64,
}

/// Saved reports in `dir`, newest first. A missing directory yields an empty list.
///
/// This is the read side of the consent flow: the app can show that a report was
/// saved on the previous run without parsing the file itself. Only regular,
/// non-empty files with a report name are listed; a link or an empty reservation
/// is not a report.
pub fn saved_reports(dir: &Path) -> Vec<SavedReport> {
    if !is_real_directory(dir).unwrap_or(false) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut reports: Vec<SavedReport> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let report = parse_report_name(&name)?;
            if report.is_temp {
                return None;
            }
            // An empty file is a writer's reservation, not a saved report.
            if entry.metadata().ok()?.len() == 0 {
                return None;
            }
            Some(SavedReport {
                path: entry.path(),
                timestamp_secs: report.stamp,
            })
        })
        .collect();
    reports.sort_by(|a, b| {
        b.timestamp_secs
            .cmp(&a.timestamp_secs)
            .then_with(|| a.path.cmp(&b.path))
    });
    reports
}

/// Saved reports the user has not acknowledged yet, newest first.
pub fn unacknowledged_reports(dir: &Path) -> Vec<SavedReport> {
    let acknowledged = acknowledged_names(dir);
    saved_reports(dir)
        .into_iter()
        .filter(|report| {
            let name = report
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            !acknowledged.contains(&name)
        })
        .collect()
}

/// Mark every report currently saved in `dir` as acknowledged.
///
/// With no reports left, the marker is removed instead. A new report written
/// later is unacknowledged again because its name is not in the marker.
pub fn acknowledge_reports(dir: &Path) -> io::Result<()> {
    if !is_real_directory(dir)? {
        return Ok(());
    }
    let mut names: Vec<String> = saved_reports(dir)
        .into_iter()
        .filter_map(|report| {
            report
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect();
    if names.is_empty() {
        return remove_marker(dir);
    }
    names.sort();
    names.dedup();
    names.truncate(MAX_ACKNOWLEDGED_NAMES);
    let text = names.join("\n");
    write_marker(dir, text.as_bytes())
}

/// Write the acknowledgment marker through an exclusive temporary and a rename.
///
/// The temporary is never an existing path, so a planted link cannot redirect
/// the write, and the rename publishes the whole marker at once.
fn write_marker(dir: &Path, bytes: &[u8]) -> io::Result<()> {
    let names = (0..MAX_NAME_ATTEMPTS).map(marker_temp_name);
    let (temp_path, mut file) = create_exclusive(dir, names)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp_path, dir.join(ACKNOWLEDGED_FILE)));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// A temporary name for the acknowledgment marker.
fn marker_temp_name(attempt: u32) -> String {
    if attempt == 0 {
        format!("{ACKNOWLEDGED_FILE}.tmp")
    } else {
        format!("{ACKNOWLEDGED_FILE}.{attempt}.tmp")
    }
}

/// Whether `name` is a temporary created for the acknowledgment marker.
fn is_marker_temp(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(ACKNOWLEDGED_FILE) else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(".tmp") else {
        return false;
    };
    digits.is_empty()
        || digits
            .strip_prefix('.')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Remove the acknowledgment marker, leaving a link or directory alone.
fn remove_marker(dir: &Path) -> io::Result<()> {
    let path = dir.join(ACKNOWLEDGED_FILE);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Report names recorded in the acknowledgment marker; empty when unreadable.
///
/// The read is bounded and never follows a link: a huge or planted marker cannot
/// exhaust memory or pull an unrelated file into the acknowledgment set.
fn acknowledged_names(dir: &Path) -> BTreeSet<String> {
    let path = dir.join(ACKNOWLEDGED_FILE);
    let Ok(metadata) = fs::symlink_metadata(&path) else {
        return BTreeSet::new();
    };
    if !metadata.file_type().is_file() {
        return BTreeSet::new();
    }
    let Ok(file) = fs::File::open(&path) else {
        return BTreeSet::new();
    };
    let mut text = String::new();
    if file
        .take(MAX_ACKNOWLEDGED_BYTES)
        .read_to_string(&mut text)
        .is_err()
    {
        return BTreeSet::new();
    }
    text.lines()
        .take(MAX_ACKNOWLEDGED_NAMES)
        .map(str::to_owned)
        .collect()
}

/// Delete every saved report and the acknowledgment marker in `dir`.
///
/// This is the consent-revocation side: turning reporting off can remove what was
/// already stored instead of leaving it forever. Returns the number of files
/// removed. A missing or linked directory removes nothing, and one file that
/// cannot be deleted does not stop the others. Only regular files with an
/// app-owned name are removed; a link or unrelated file is left alone.
pub fn purge_saved_reports(dir: &Path) -> io::Result<usize> {
    if !is_real_directory(dir)? {
        return Ok(0);
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut removed = 0;
    for entry in entries.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_owned = parse_report_name(&name).is_some()
            || name == ACKNOWLEDGED_FILE
            || is_marker_temp(&name);
        if is_owned && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

pub use kattri_guard::redact;

fn is_crate_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Keep only `[A-Za-z0-9.+-]`, at most 32 characters. Anything else becomes `unknown`.
fn sanitize_version(version: &str) -> String {
    let ok = !version.is_empty()
        && version.len() <= 32
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'));
    if ok {
        version.to_owned()
    } else {
        "unknown".to_owned()
    }
}

/// Replace private paths in already-redacted free text with `[redacted-path]`.
///
/// Backtrace frames are symbol-only before they reach the report; this covers the
/// panic or error message instead, where an `io::Error` or a caller's format string
/// can embed a user path that the credential rules do not treat as a URL or token.
/// Whitespace is preserved and the function never panics.
fn scrub_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_end = 0;
    let mut in_path = false;
    for (start, token) in text_tokens(text) {
        out.push_str(&text[last_end..start]);
        // A path with spaces arrives as several tokens; keep redacting while the
        // next token still carries a separator.
        let path =
            is_path_like(token) || (in_path && (token.contains('/') || token.contains('\\')));
        if path {
            out.push_str("[redacted-path]");
        } else {
            out.push_str(token);
        }
        in_path = path;
        last_end = start + token.len();
    }
    out.push_str(&text[last_end..]);
    out
}

/// Whether one whitespace-separated token looks like a file-system path.
fn is_path_like(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';'
        )
    });
    let bytes = trimmed.as_bytes();
    let has_windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    has_windows_drive
        || trimmed.starts_with("\\\\")
        || (trimmed.starts_with("//") && trimmed.len() > 2)
        || trimmed.starts_with("~/")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with("file:/")
        || trimmed.starts_with("file:\\")
        || (trimmed.starts_with('/') && trimmed[1..].contains('/'))
        || trimmed.matches('\\').count() >= 2
}

/// Whitespace-separated tokens with their byte offsets.
fn text_tokens(line: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in line.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                found.push((s, &line[s..i]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        found.push((s, &line[s..]));
    }
    found
}

/// Keep a redacted message bounded and free of terminal control characters.
///
/// Line breaks and tabs are kept so a multi-line panic message stays readable;
/// every other control character becomes a space. At most [`MAX_MESSAGE_LEN`]
/// characters are kept.
fn bound_message(message: &str) -> String {
    message
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                ' '
            } else {
                c
            }
        })
        .take(MAX_MESSAGE_LEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_TOKEN: &str = "tok_FAKE_0123456789abcdef";

    #[test]
    fn crash_reporting_is_off_by_default() {
        assert!(!CrashReportingSettings::default().enabled);
        let summary = CrashSummary::new("1.2.3", 1_700_000_000, "boom", &["kattri_client_core"]);
        assert_eq!(
            plan_panic_write(CrashReportingSettings::default(), &summary),
            None
        );
    }

    #[test]
    fn saved_switch_defaults_to_off_and_maps_on_when_set() {
        let defaults = kattri_settings::Settings::default();
        assert_eq!(
            CrashReportingSettings::from_diagnostics(&defaults.diagnostics),
            CrashReportingSettings { enabled: false }
        );
        let mut on = kattri_settings::Settings::default();
        on.diagnostics.crash_reporting = true;
        assert!(CrashReportingSettings::from_diagnostics(&on.diagnostics).enabled);
    }

    #[test]
    fn report_text_drops_bearer_values_query_tokens_and_hosts() {
        let message = "GET https://jf.example.org/Items?api_key=KEY123 \
                       Authorization: Bearer BEARER456 at 10.0.0.5:8096";
        let summary = CrashSummary::new("1.2.3", 9, message, &[]);
        let text = summary.render();
        for secret in ["KEY123", "BEARER456", "jf.example.org", "10.0.0.5"] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
    }

    #[test]
    fn enabled_setting_plans_exactly_one_summary_text() {
        let summary = CrashSummary::new("1.2.3", 1_700_000_000, "boom", &["kattri_client_core"]);
        let text = plan_panic_write(CrashReportingSettings { enabled: true }, &summary)
            .expect("enabled writes a summary");
        assert!(text.contains("version: 1.2.3"));
        assert!(text.contains("message: boom"));
        assert!(text.contains("crates: kattri_client_core"));
        assert_eq!(summary.file_name(), "crash-1700000000-1.2.3.txt");
    }

    #[test]
    fn panic_message_with_a_fake_token_is_redacted_in_the_summary() {
        let message =
            format!("failed to sync with token={FAKE_TOKEN} at https://media.example.org/x");
        let summary = CrashSummary::new("1.2.3", 1, &message, &[]);
        let text = summary.render();
        assert!(!text.contains(FAKE_TOKEN), "token leaked: {text}");
        assert!(!text.contains("media.example.org"), "URL leaked: {text}");
        assert!(text.contains("[redacted"));
    }

    #[test]
    fn bearer_authorization_text_loses_the_rest_of_the_line() {
        let out = redact("request failed Authorization: Bearer abc123 retry");
        assert!(!out.contains("abc123"), "{out}");
        assert_eq!(
            out,
            "request failed [redacted] [redacted] [redacted] [redacted]"
        );
    }

    #[test]
    fn key_value_secrets_and_urls_are_redacted() {
        assert_eq!(redact("api_key=abc"), "[redacted]");
        assert_eq!(redact("server=https://h.example.org"), "[redacted-url]");
        assert_eq!(
            redact("see http://10.0.0.5:8096/Items"),
            "see [redacted-url]"
        );
    }

    #[test]
    fn opaque_long_tokens_are_redacted_but_plain_words_are_kept() {
        let opaque = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6";
        assert_eq!(redact(&format!("id {opaque}")), "id [redacted]");
        assert_eq!(redact("plain words stay here"), "plain words stay here");
        assert_eq!(
            redact("abcdefghijklmnopqrstuvwxyzabcdef"),
            "abcdefghijklmnopqrstuvwxyzabcdef",
            "letters only is not treated as a token"
        );
    }

    #[test]
    fn redaction_keeps_line_breaks() {
        assert_eq!(redact("one\ntoken=x\nthree"), "one\n[redacted]\nthree");
    }

    #[test]
    fn crate_names_that_look_like_paths_are_dropped() {
        let summary = CrashSummary::new(
            "1.2.3",
            1,
            "x",
            &[
                "kattri_client_core",
                "C:\\Users\\krishi\\secret",
                "/home/u/lib",
                "ok-name",
            ],
        );
        let text = summary.render();
        assert!(
            text.contains("crates: kattri_client_core, ok-name"),
            "{text}"
        );
        assert!(!text.contains("krishi"));
        assert!(!text.contains("home"));
    }

    #[test]
    fn version_is_sanitized_into_the_file_name() {
        let summary = CrashSummary::new("1.0.0/../../x", 5, "x", &[]);
        assert_eq!(summary.file_name(), "crash-5-unknown.txt");
        let ok = CrashSummary::new("1.0.0-beta.1+build", 5, "x", &[]);
        assert_eq!(ok.file_name(), "crash-5-1.0.0-beta.1+build.txt");
    }

    #[test]
    fn retention_keeps_the_newest_five() {
        let files: Vec<(String, u64)> = (1..=7).map(|i| (format!("crash-{i}.txt"), i)).collect();
        assert_eq!(
            files_to_prune(files),
            vec!["crash-2.txt".to_owned(), "crash-1.txt".to_owned()]
        );
    }

    #[test]
    fn retention_does_nothing_at_or_below_the_limit() {
        let files: Vec<(String, u64)> = (1..=5).map(|i| (format!("crash-{i}.txt"), i)).collect();
        assert!(files_to_prune(files).is_empty());
        assert!(files_to_prune(Vec::new()).is_empty());
    }

    #[test]
    fn retention_is_deterministic_for_equal_timestamps() {
        let files = vec![
            ("b.txt".to_owned(), 1),
            ("a.txt".to_owned(), 1),
            ("c.txt".to_owned(), 9),
            ("d.txt".to_owned(), 9),
            ("e.txt".to_owned(), 9),
            ("f.txt".to_owned(), 9),
        ];
        assert_eq!(files_to_prune(files), vec!["b.txt".to_owned()]);
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("kattri-crash-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn hook_writes_nothing_when_disabled() {
        let dir = scratch_dir("disabled");
        let written = write_panic_report(
            &dir,
            CrashReportingSettings::default(),
            "1.2.3",
            1_700_000_000,
            &format!("failed with token={FAKE_TOKEN} at https://media.example.org/x"),
            &["kattri_client_core"],
        )
        .expect("a disabled hook does not fail");

        assert_eq!(written, None);
        assert!(
            !dir.exists(),
            "no directory or file is created while reporting is off"
        );
    }

    #[test]
    fn hook_writes_a_redacted_file_when_enabled() {
        let dir = scratch_dir("enabled");
        let path = write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            1_700_000_000,
            &format!("failed with token={FAKE_TOKEN} at https://media.example.org/x"),
            &["kattri_client_core"],
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a file");

        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("crash-1700000000-1.2.3.txt")
        );
        let text = fs::read_to_string(&path).expect("crash file is readable");
        assert!(text.contains("version: 1.2.3"), "{text}");
        assert!(text.contains("crates: kattri_client_core"), "{text}");
        assert!(!text.contains(FAKE_TOKEN), "token leaked: {text}");
        assert!(!text.contains("media.example.org"), "URL leaked: {text}");
        assert!(text.contains("[redacted"), "{text}");
        let temp_left = fs::read_dir(&dir)
            .expect("directory is readable")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!temp_left, "the temporary file is renamed away");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_report_writes_nothing_when_disabled() {
        let dir = scratch_dir("error-disabled");
        let written = record_error_report(
            &dir,
            CrashReportingSettings::default(),
            "1.2.3",
            &format!("load failed token={FAKE_TOKEN}"),
        )
        .expect("a disabled report does not fail");
        assert_eq!(written, None);
        assert!(
            !dir.exists(),
            "no directory is created while reporting is off"
        );
    }

    #[test]
    fn error_report_redacts_the_error_text_when_enabled() {
        let dir = scratch_dir("error-enabled");
        let path = record_error_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            &format!("load failed token={FAKE_TOKEN} from https://media.example.org/x"),
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a file");
        let text = fs::read_to_string(&path).expect("report is readable");
        assert!(!text.contains(FAKE_TOKEN), "token leaked: {text}");
        assert!(!text.contains("media.example.org"), "URL leaked: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enabled_writes_keep_only_the_newest_crash_files() {
        let dir = scratch_dir("retention");
        for stamp in 1..=7_u64 {
            write_panic_report(
                &dir,
                CrashReportingSettings { enabled: true },
                "1.2.3",
                stamp,
                "boom",
                &[],
            )
            .expect("write succeeds");
        }
        let mut names: Vec<String> = fs::read_dir(&dir)
            .expect("directory is readable")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), KEEP_LAST);
        assert_eq!(names.first().map(String::as_str), Some("crash-3-1.2.3.txt"));
        assert_eq!(names.last().map(String::as_str), Some("crash-7-1.2.3.txt"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn payload_text_reads_str_and_string_payloads_only() {
        let as_str: Box<dyn Any + Send> = Box::new("static text");
        let as_string: Box<dyn Any + Send> = Box::new(String::from("owned text"));
        let other: Box<dyn Any + Send> = Box::new(42_u32);
        assert_eq!(payload_text(as_str.as_ref()), "static text");
        assert_eq!(payload_text(as_string.as_ref()), "owned text");
        assert_eq!(payload_text(other.as_ref()), "non-text panic payload");
    }

    /// Every emitted frame must be a plain `::` path of symbol characters.
    fn assert_symbol_only(frame: &str) {
        assert!(is_symbol_path(frame), "not a symbol path: {frame}");
        assert!(frame.len() <= MAX_FRAME_LEN, "frame too long: {frame}");
        for forbidden in ['/', '\\', '.', '@', '=', '?', '<', '>', '(', ')', ' '] {
            assert!(
                !frame.contains(forbidden),
                "frame contains {forbidden:?}: {frame}"
            );
        }
        assert!(!frame.to_ascii_lowercase().contains("0x"), "{frame}");
    }

    #[test]
    fn sanitizer_keeps_only_symbols_from_display_text() {
        let raw = "\
stack backtrace:\n\
   0: jellyfin_api::client::request\n\
             at C:\\Users\\krishi\\secret\\src\\client.rs:42:7\n\
   1: kattri_client_core::crash_report::install_panic_hook::{{closure}}\n\
             at /home/krishi/project/src/crash_report.rs:153:9\n\
   2: 0x00007ff6deadbeef - jellyfin_kattri::ui::home::render\n\
note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.\n";
        let frames = sanitize_backtrace_frames(raw);
        assert_eq!(
            frames,
            vec![
                "jellyfin_api::client::request".to_owned(),
                "kattri_client_core::crash_report::install_panic_hook::{{closure}}".to_owned(),
                "jellyfin_kattri::ui::home::render".to_owned(),
            ]
        );
        for frame in &frames {
            assert_symbol_only(frame);
        }
        let joined = frames.join("\n");
        for leaked in ["krishi", ".rs", "42:7", "153:9", "0x0000", "RUST_BACKTRACE"] {
            assert!(!joined.contains(leaked), "{leaked} leaked: {joined}");
        }
        // Deterministic: the same input always produces the same frames.
        assert_eq!(sanitize_backtrace_frames(raw), frames);
    }

    #[test]
    fn sanitizer_drops_paths_urls_tokens_addresses_and_prose() {
        let raw = format!(
            "\
   0: C:\\Users\\krishi\\secret.rs:10:5\n\
   1: https://media.example.org/Items?api_key={FAKE_TOKEN}\n\
   2: token={FAKE_TOKEN}\n\
   3: 0x00007ffdeadbeef\n\
   4: at /home/krishi/src/lib.rs:1:1\n\
   5: ordinary prose words here\n\
   6: <unknown>\n\
   7: foo::bar::h0123456789abcdef0123\n\
   8: ok_crate::module::func\n"
        );
        let frames = sanitize_backtrace_frames(&raw);
        assert_eq!(
            frames,
            vec!["foo::bar".to_owned(), "ok_crate::module::func".to_owned(),]
        );
        let joined = frames.join("\n");
        for leaked in [FAKE_TOKEN, "krishi", "media.example.org", "0x0000", "prose"] {
            assert!(!joined.contains(leaked), "{leaked} leaked: {joined}");
        }
    }

    #[test]
    fn sanitizer_reads_debug_format_symbols_without_files() {
        let raw = "Backtrace [{ fn: \"jellyfin_api::client::request\", file: \
                   \"C:\\\\Users\\\\krishi\\\\secret.rs\", line: 42 }, \
                   { fn: \"ok_crate::module::func\", file: \"/home/krishi/lib.rs\", line: 7 }]";
        let frames = sanitize_backtrace_frames(raw);
        assert_eq!(
            frames,
            vec![
                "jellyfin_api::client::request".to_owned(),
                "ok_crate::module::func".to_owned(),
            ]
        );
        for frame in &frames {
            assert_symbol_only(frame);
        }
    }

    #[test]
    fn sanitizer_bounds_frame_count_and_frame_length() {
        let mut raw = String::new();
        for i in 0..100_u32 {
            raw.push_str(&format!("{i}: bound_crate::module::func{i}\n"));
        }
        let frames = sanitize_backtrace_frames(&raw);
        assert_eq!(frames.len(), MAX_FRAMES);
        assert_eq!(frames[0], "bound_crate::module::func0");
        assert_eq!(frames[MAX_FRAMES - 1], "bound_crate::module::func31");

        let long = format!("0: long_crate::{}::func", "a".repeat(500));
        let frames = sanitize_backtrace_frames(&long);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].len(), MAX_FRAME_LEN);
        assert!(frames[0].starts_with("long_crate::"), "{}", frames[0]);
        assert_symbol_only(&frames[0]);

        assert!(sanitize_backtrace_frames("").is_empty());
        assert!(sanitize_backtrace_frames("garbage\nno symbols here").is_empty());
    }

    #[test]
    fn summary_without_frames_renders_exactly_the_message_only_form() {
        let summary = CrashSummary::new("1.2.3", 9, "boom", &["kattri_client_core"]);
        let expected = format!(
            "Kattri crash summary\n\
             os: {}\n\
             arch: {}\n\
             version: 1.2.3\n\
             unix_time: 9\n\
             crates: kattri_client_core\n\
             message: boom\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        assert_eq!(summary.render(), expected);
        assert!(summary.frames().is_empty());
    }

    #[test]
    fn summary_with_frames_renders_only_sanitized_frames() {
        let summary =
            CrashSummary::new("1.2.3", 9, "boom", &["kattri_client_core"]).with_frames(&[
                "jellyfin_api::client::request".to_owned(),
                "C:\\Users\\krishi\\secret.rs:10:5".to_owned(),
                format!("token={FAKE_TOKEN}"),
                "ok_crate::module::func".to_owned(),
            ]);
        assert_eq!(
            summary.frames(),
            [
                "jellyfin_api::client::request".to_owned(),
                "ok_crate::module::func".to_owned(),
            ]
        );
        let text = summary.render();
        assert!(
            text.contains(
                "frames:\n  0: jellyfin_api::client::request\n  1: ok_crate::module::func\n"
            ),
            "{text}"
        );
        assert!(!text.contains("krishi"), "{text}");
        assert!(!text.contains(FAKE_TOKEN), "{text}");
        assert!(
            text.starts_with(&format!(
                "Kattri crash summary\nos: {}\narch: {}\nversion: 1.2.3\n",
                std::env::consts::OS,
                std::env::consts::ARCH
            )),
            "{text}"
        );
    }

    #[test]
    fn force_capture_yields_only_sanitized_symbol_frames() {
        let raw = format!("{}", Backtrace::force_capture());
        let frames = sanitize_backtrace_frames(&raw);
        assert!(
            !frames.is_empty(),
            "force_capture produced no frames:\n{raw}"
        );
        assert!(frames.len() <= MAX_FRAMES);
        for frame in &frames {
            assert_symbol_only(frame);
        }

        let captured = capture_backtrace_frames();
        assert!(!captured.is_empty(), "capture helper produced no frames");
        assert!(captured.len() <= MAX_FRAMES);
        for frame in &captured {
            assert_symbol_only(frame);
        }
        assert!(
            !captured[0].starts_with("std::backtrace"),
            "capture machinery frame kept: {}",
            captured[0]
        );

        // The off-by-default gate captures nothing at all.
        assert!(captured_frames_for(&CrashReportingGate::new(false)).is_empty());
    }

    #[test]
    fn report_with_frames_writes_a_sanitized_file_when_enabled() {
        let dir = scratch_dir("frames-enabled");
        let frames = vec![
            "jellyfin_api::client::request".to_owned(),
            "C:\\Users\\krishi\\secret.rs:10:5".to_owned(),
            format!("token={FAKE_TOKEN}"),
        ];
        let path = write_panic_report_with_frames(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            1_700_000_000,
            &format!("failed with token={FAKE_TOKEN}"),
            &["kattri_client_core"],
            &frames,
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a file");
        let text = fs::read_to_string(&path).expect("crash file is readable");
        assert!(
            text.contains("frames:\n  0: jellyfin_api::client::request\n"),
            "{text}"
        );
        assert!(!text.contains(FAKE_TOKEN), "token leaked: {text}");
        assert!(!text.contains("krishi"), "path leaked: {text}");
        assert!(!text.contains(".rs"), "source path leaked: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_with_frames_writes_nothing_when_disabled() {
        let dir = scratch_dir("frames-disabled");
        let written = write_panic_report_with_frames(
            &dir,
            CrashReportingSettings::default(),
            "1.2.3",
            1_700_000_000,
            "boom",
            &[],
            &["jellyfin_api::client::request".to_owned()],
        )
        .expect("a disabled report does not fail");
        assert_eq!(written, None);
        let summary = CrashSummary::new_with_frames(
            "1.2.3",
            1,
            "boom",
            &[],
            &["jellyfin_api::client::request".to_owned()],
        );
        assert_eq!(
            plan_panic_write(CrashReportingSettings::default(), &summary),
            None
        );
        assert!(
            !dir.exists(),
            "no directory or file is created while reporting is off"
        );
    }

    #[test]
    fn hook_write_path_writes_redacted_report_without_installing_a_hook() {
        let dir = scratch_dir("hook-path-enabled");
        let gate = CrashReportingGate::new(true);
        let path = write_hook_report_gated(
            &dir,
            &gate,
            "1.2.3",
            &format!("failed with token={FAKE_TOKEN} at https://media.example.org/x"),
            &["kattri_client_core"],
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a file");
        let text = fs::read_to_string(&path).expect("crash file is readable");
        assert!(text.contains("crates: kattri_client_core"), "{text}");
        assert!(!text.contains(FAKE_TOKEN), "token leaked: {text}");
        assert!(!text.contains("media.example.org"), "URL leaked: {text}");
        assert!(!text.contains('\\'), "path leaked: {text}");
        if let Some(section) = text.split("frames:\n").nth(1) {
            for line in section.lines() {
                if let Some((_, frame)) = line.split_once(": ") {
                    assert_symbol_only(frame.trim_end());
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);

        let dir = scratch_dir("hook-path-disabled");
        let written =
            write_hook_report_gated(&dir, &CrashReportingGate::new(false), "1.2.3", "boom", &[])
                .expect("a disabled hook path does not fail");
        assert_eq!(written, None);
        assert!(
            !dir.exists(),
            "no directory is created while reporting is off"
        );
    }

    #[test]
    fn gate_switches_take_effect_on_the_next_write() {
        let dir = scratch_dir("gate-switch");
        let gate = CrashReportingGate::new(false);
        assert_eq!(
            write_hook_report_gated(&dir, &gate, "1.2.3", "off", &[]).expect("off is fine"),
            None
        );
        assert!(!dir.exists(), "off creates no directory");

        gate.set_enabled(true);
        assert!(
            write_hook_report_gated(&dir, &gate, "1.2.3", "on", &[])
                .expect("on writes")
                .is_some(),
            "enabling applies without reinstalling the hook"
        );

        gate.set_enabled(false);
        assert_eq!(
            write_hook_report_gated(&dir, &gate, "1.2.3", "off again", &[]).expect("off is fine"),
            None
        );
        assert_eq!(saved_reports(&dir).len(), 1, "saved reports are kept");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_header_names_the_build_os_and_arch() {
        let text = CrashSummary::new("1.2.3", 1, "boom", &[]).render();
        assert!(
            text.contains(&format!("os: {}\n", std::env::consts::OS)),
            "{text}"
        );
        assert!(
            text.contains(&format!("arch: {}\n", std::env::consts::ARCH)),
            "{text}"
        );
    }

    #[test]
    fn private_paths_in_the_message_are_scrubbed_after_redaction() {
        let summary = CrashSummary::new(
            "1.2.3",
            1,
            "failed to open C:\\Users\\alice\\Videos\\private.mkv \
             and /home/alice/.config/jellyfin/data/token.txt",
            &[],
        );
        let text = summary.render();
        for leaked in ["alice", "private.mkv", "token.txt"] {
            assert!(!text.contains(leaked), "{leaked} leaked: {text}");
        }
        assert_eq!(text.matches("[redacted-path]").count(), 2, "{text}");
    }

    #[test]
    fn path_scrub_leaves_ratios_and_redacted_markers_alone() {
        let summary = CrashSummary::new(
            "1.2.3",
            1,
            "retry 24/7 for 3/5 attempts; choose audio and/or subtitles; \
             see [redacted-url] and [redacted]",
            &[],
        );
        let text = summary.render();
        for kept in ["24/7", "3/5", "and/or", "[redacted-url]", "[redacted]"] {
            assert!(text.contains(kept), "{kept} missing: {text}");
        }
        assert!(!text.contains("[redacted-path]"), "{text}");
    }

    #[test]
    fn report_with_no_usable_frames_writes_the_message_only_form() {
        let dir = scratch_dir("frames-all-dropped");
        let path = write_panic_report_with_frames(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            7,
            "boom",
            &[],
            &[
                "C:\\Users\\alice\\secret.rs:10:5".to_owned(),
                format!("token={FAKE_TOKEN}"),
                "ordinary prose words".to_owned(),
            ],
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a file");
        let text = fs::read_to_string(&path).expect("crash file is readable");
        assert_eq!(text, CrashSummary::new("1.2.3", 7, "boom", &[]).render());
        assert!(!text.contains("frames:"), "{text}");
        assert!(!text.contains("alice"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stuck_retention_entry_does_not_fail_a_durable_write() {
        let dir = scratch_dir("prune-stuck");
        fs::create_dir_all(dir.join("crash-0-1.0.0.txt")).expect("blocking entry");
        for stamp in 1..=6_u64 {
            write_panic_report(
                &dir,
                CrashReportingSettings { enabled: true },
                "1.2.3",
                stamp,
                "boom",
                &[],
            )
            .expect("the report is durable even when pruning is stuck");
        }
        let crash_files = fs::read_dir(&dir)
            .expect("directory is readable")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.starts_with("crash-") && name.ends_with(".txt")
            })
            .count();
        assert_eq!(crash_files, KEEP_LAST);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_report_in_the_same_second_is_kept() {
        let dir = scratch_dir("collision");
        let on = CrashReportingSettings { enabled: true };
        let first = write_panic_report(&dir, on, "1.2.3", 42, "first message", &[])
            .expect("first write")
            .expect("first report");
        let second = write_panic_report(&dir, on, "1.2.3", 42, "second message", &[])
            .expect("second write")
            .expect("second report");
        assert_ne!(first, second);
        let mut texts: Vec<String> = [first, second]
            .iter()
            .map(|path| fs::read_to_string(path).expect("report is readable"))
            .collect();
        texts.sort();
        assert!(texts[0].contains("first message"), "{texts:?}");
        assert!(texts[1].contains("second message"), "{texts:?}");
        assert_eq!(saved_reports(&dir).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_temp_files_are_pruned_but_fresh_and_unknown_ones_survive() {
        let dir = scratch_dir("tmp-sweep");
        fs::create_dir_all(&dir).expect("directory");
        let old = dir.join("crash-1-1.0.0.txt.tmp");
        let old_fallback = dir.join("crash-1-1.0.0.txt.2.tmp");
        let fresh = dir.join(format!("crash-{}-1.0.0.txt.tmp", unix_now()));
        let unknown = dir.join("crash-notes.txt.tmp");
        let unrelated = dir.join("crash-notes.txt");
        fs::write(&old, "old").expect("old temp");
        fs::write(&old_fallback, "old").expect("old fallback temp");
        fs::write(&fresh, "fresh").expect("fresh temp");
        fs::write(&unknown, "unknown").expect("unknown temp");
        fs::write(&unrelated, "unrelated").expect("unrelated report name");
        set_age(&old, STALE_TMP_AGE_SECS + 60);
        set_age(&old_fallback, STALE_TMP_AGE_SECS + 60);
        write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            10,
            "boom",
            &[],
        )
        .expect("write");
        assert!(!old.exists(), "a stale temp file is removed");
        assert!(!old_fallback.exists(), "a stale fallback temp is removed");
        assert!(fresh.exists(), "a fresh temp file is left for its writer");
        assert!(unknown.exists(), "an unparseable temp name is left alone");
        assert!(unrelated.exists(), "an unrelated file is left alone");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_reports_are_listed_and_acknowledged() {
        let dir = scratch_dir("ack");
        for stamp in [3_u64, 1, 2] {
            write_panic_report(
                &dir,
                CrashReportingSettings { enabled: true },
                "1.2.3",
                stamp,
                "boom",
                &[],
            )
            .expect("write");
        }
        let stamps: Vec<u64> = saved_reports(&dir)
            .iter()
            .map(|report| report.timestamp_secs)
            .collect();
        assert_eq!(stamps, vec![3, 2, 1]);
        assert_eq!(unacknowledged_reports(&dir).len(), 3);
        acknowledge_reports(&dir).expect("acknowledge");
        assert!(unacknowledged_reports(&dir).is_empty());
        write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            4,
            "new",
            &[],
        )
        .expect("write");
        let unread = unacknowledged_reports(&dir);
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].timestamp_secs, 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_removes_reports_and_the_acknowledgment_marker() {
        let dir = scratch_dir("purge");
        for stamp in 1..=3_u64 {
            write_panic_report(
                &dir,
                CrashReportingSettings { enabled: true },
                "1.2.3",
                stamp,
                "boom",
                &[],
            )
            .expect("write");
        }
        acknowledge_reports(&dir).expect("acknowledge");
        let removed = purge_saved_reports(&dir).expect("purge");
        assert_eq!(removed, 4);
        assert!(saved_reports(&dir).is_empty());
        assert!(!dir.join(ACKNOWLEDGED_FILE).exists());
        assert_eq!(
            purge_saved_reports(&scratch_dir("purge-missing")).expect("missing directory"),
            0
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_is_bounded_and_terminal_controls_are_removed() {
        let ansi = CrashSummary::new("1.2.3", 1, "boom \u{1b}[31mred", &[]);
        assert!(!ansi.message().contains('\u{1b}'), "{:?}", ansi.message());
        assert!(ansi.message().contains("boom"));
        let long = "x".repeat(MAX_MESSAGE_LEN + 100);
        let bounded = CrashSummary::new("1.2.3", 1, &long, &[]);
        assert_eq!(bounded.message().chars().count(), MAX_MESSAGE_LEN);
    }

    /// Plant a link at `link` that resolves to `target`. Hard links work
    /// everywhere the test directories live; symbolic links are the fallback.
    fn plant_link(target: &Path, link: &Path) -> bool {
        if fs::hard_link(target, link).is_ok() {
            return true;
        }
        #[cfg(unix)]
        {
            if std::os::unix::fs::symlink(target, link).is_ok() {
                return true;
            }
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(target, link).is_ok() {
                return true;
            }
        }
        false
    }

    /// Backdate a fixture's modification time so the stale sweep has a real age
    /// to compare against.
    fn set_age(path: &Path, secs: u64) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("fixture is writable");
        let when = SystemTime::now() - std::time::Duration::from_secs(secs);
        file.set_modified(when).expect("modification time is set");
    }

    #[test]
    fn a_planted_temp_link_is_never_followed() {
        let dir = scratch_dir("temp-link");
        fs::create_dir_all(&dir).expect("directory");
        let victim = scratch_dir("temp-link-victim");
        fs::write(&victim, "keep me").expect("victim");
        let now = unix_now();
        let planted = dir.join(format!("crash-{now}-1.2.3.txt.tmp"));
        assert!(plant_link(&victim, &planted), "could not plant a link");
        let path = write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            now,
            "boom",
            &[],
        )
        .expect("write")
        .expect("report");
        assert_eq!(
            fs::read_to_string(&victim).expect("victim readable"),
            "keep me",
            "the planted link target must not be truncated or overwritten"
        );
        assert!(
            fs::read_to_string(&path)
                .expect("report readable")
                .contains("boom")
        );
        assert!(
            planted.exists(),
            "a fresh planted entry is not swept and is left untouched"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&victim);
    }

    #[test]
    fn a_planted_reservation_link_is_not_replaced_or_followed() {
        let dir = scratch_dir("reserve-link");
        fs::create_dir_all(&dir).expect("directory");
        let victim = scratch_dir("reserve-link-victim");
        fs::write(&victim, "keep me").expect("victim");
        let planted = dir.join("crash-88-1.2.3.txt");
        assert!(plant_link(&victim, &planted), "could not plant a link");
        let path = write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            88,
            "boom",
            &[],
        )
        .expect("write")
        .expect("report");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("crash-88-1.2.3-1.txt"),
            "an occupied name is skipped, not reused"
        );
        assert_eq!(
            fs::read_to_string(&victim).expect("victim readable"),
            "keep me"
        );
        assert!(planted.exists());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&victim);
    }

    #[test]
    fn an_empty_reservation_is_not_a_saved_report() {
        let dir = scratch_dir("empty-reservation");
        fs::create_dir_all(&dir).expect("directory");
        fs::write(dir.join("crash-5-1.2.3.txt"), "").expect("reservation");
        assert!(saved_reports(&dir).is_empty());
        assert!(unacknowledged_reports(&dir).is_empty());
        acknowledge_reports(&dir).expect("acknowledge");
        assert!(!dir.join(ACKNOWLEDGED_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_empty_reservation_is_pruned_but_a_fresh_one_survives() {
        let dir = scratch_dir("old-reservation");
        fs::create_dir_all(&dir).expect("directory");
        let old = dir.join("crash-1-1.2.3.txt");
        let fresh = dir.join(format!("crash-{}-1.2.3.txt", unix_now()));
        fs::write(&old, "").expect("old reservation");
        fs::write(&fresh, "").expect("fresh reservation");
        set_age(&old, STALE_TMP_AGE_SECS + 60);
        write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            2,
            "boom",
            &[],
        )
        .expect("write");
        assert!(!old.exists(), "a stale reservation is removed");
        assert!(fresh.exists(), "a fresh reservation belongs to a writer");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_exact_report_names_are_listed_or_purged() {
        let dir = scratch_dir("grammar");
        fs::create_dir_all(&dir).expect("directory");
        let reports = [
            "crash-1.txt",                    // legacy
            "crash-2-1.0.0.txt",              // generated
            "crash-3-1.0.0-beta.1+build.txt", // version punctuation
            "crash-4-1.0.0-1.txt",            // same-second suffix
            "crash-5-1.0.0.txt.tmp",          // temp
            "crash-6-1.0.0.txt.2.tmp",        // temp fallback
        ];
        let unrelated = [
            "crash-notes.txt",
            "crash-1.2.3.txt",
            "crash--1.0.0.txt",
            "crash-7-1.0.0.txt.evil",
            "crash-8-1.0.0.txt.tmp.tmp",
            "crash-9-1.0.0.log",
            "notes.txt",
            ".acknowledged-other",
        ];
        for name in reports.iter().chain(unrelated.iter()) {
            fs::write(dir.join(name), "x").expect("fixture");
        }
        let listed: Vec<String> = saved_reports(&dir)
            .iter()
            .map(|report| {
                report
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            listed,
            vec![
                "crash-4-1.0.0-1.txt".to_owned(),
                "crash-3-1.0.0-beta.1+build.txt".to_owned(),
                "crash-2-1.0.0.txt".to_owned(),
                "crash-1.txt".to_owned(),
            ]
        );
        let removed = purge_saved_reports(&dir).expect("purge");
        assert_eq!(removed, reports.len());
        for name in unrelated {
            assert!(dir.join(name).exists(), "{name} must survive a purge");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_planted_marker_link_is_replaced_without_touching_its_target() {
        let dir = scratch_dir("marker-link");
        fs::create_dir_all(&dir).expect("directory");
        write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            1,
            "boom",
            &[],
        )
        .expect("write");
        let victim = scratch_dir("marker-link-victim");
        fs::write(&victim, "keep me").expect("victim");
        let marker = dir.join(ACKNOWLEDGED_FILE);
        assert!(plant_link(&victim, &marker), "could not plant a link");
        assert_eq!(unacknowledged_reports(&dir).len(), 1);
        acknowledge_reports(&dir).expect("acknowledge");
        assert_eq!(
            fs::read_to_string(&victim).expect("victim readable"),
            "keep me"
        );
        let metadata = fs::symlink_metadata(&marker).expect("marker");
        assert!(
            metadata.file_type().is_file(),
            "the marker is a real file after publication"
        );
        assert!(
            fs::read_to_string(&marker)
                .expect("marker readable")
                .contains("crash-1-1.2.3.txt")
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&victim);
    }

    #[test]
    fn a_huge_marker_is_read_bounded() {
        let dir = scratch_dir("marker-bound");
        fs::create_dir_all(&dir).expect("directory");
        write_panic_report(
            &dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            1,
            "boom",
            &[],
        )
        .expect("write");
        let mut text = String::new();
        for i in 0..(MAX_ACKNOWLEDGED_NAMES * 4) {
            text.push_str(&format!("crash-{i}-1.0.0.txt\n"));
        }
        text.push_str(&"a".repeat(MAX_ACKNOWLEDGED_BYTES as usize));
        fs::write(dir.join(ACKNOWLEDGED_FILE), text).expect("marker");
        assert!(acknowledged_names(&dir).len() <= MAX_ACKNOWLEDGED_NAMES);
        assert_eq!(unacknowledged_reports(&dir).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_looks_like_a_report_is_never_listed_or_removed() {
        let dir = scratch_dir("report-dir");
        fs::create_dir_all(dir.join("crash-9-1.0.0.txt")).expect("directory entry");
        assert!(saved_reports(&dir).is_empty());
        assert_eq!(purge_saved_reports(&dir).expect("purge"), 0);
        assert!(dir.join("crash-9-1.0.0.txt").is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_root_is_not_traversed_as_a_crash_directory() {
        let not_a_dir = scratch_dir("root-file");
        fs::write(&not_a_dir, "x").expect("file");
        assert!(saved_reports(&not_a_dir).is_empty());
        assert_eq!(purge_saved_reports(&not_a_dir).expect("purge"), 0);
        assert!(acknowledge_reports(&not_a_dir).is_ok());
        assert!(
            write_panic_report(
                &not_a_dir,
                CrashReportingSettings { enabled: true },
                "1.2.3",
                1,
                "boom",
                &[],
            )
            .is_err(),
            "a file is not a crash directory"
        );
        let _ = fs::remove_file(&not_a_dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_crash_directory_is_not_traversed() {
        let target = scratch_dir("linked-target");
        fs::create_dir_all(&target).expect("target");
        fs::write(target.join("crash-1-1.0.0.txt"), "x").expect("report");
        let link = scratch_dir("linked-root");
        std::os::unix::fs::symlink(&target, &link).expect("directory link");
        assert!(saved_reports(&link).is_empty());
        assert_eq!(purge_saved_reports(&link).expect("purge"), 0);
        assert!(acknowledge_reports(&link).is_ok());
        assert!(
            target.join("crash-1-1.0.0.txt").exists(),
            "the link target is untouched"
        );
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn a_failed_publication_removes_its_temp_file() {
        let dir = scratch_dir("publish-fail");
        fs::create_dir_all(&dir).expect("directory");
        let final_path = dir.join("crash-1-1.0.0.txt");
        fs::create_dir(&final_path).expect("blocking directory");
        assert!(write_temp_and_publish(&dir, &final_path, b"text").is_err());
        let temps: Vec<String> = fs::read_dir(&dir)
            .expect("directory readable")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(temps.is_empty(), "temp files left behind: {temps:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
