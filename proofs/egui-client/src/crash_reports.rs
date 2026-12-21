//! Next-launch notice for locally saved crash reports.
//!
//! The saved-report list is read once when the app starts, never from the frame loop.
//! Drawing the notice only reads memory; the crash folder is touched only when the user
//! presses Open folder, Keep, or Delete. Acknowledging and deleting run on a short-lived
//! worker thread and their result is collected with a non-blocking poll, so the frame loop
//! never waits on the disk. Nothing is uploaded, and a report is never deleted unless the
//! user explicitly confirms it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use kattri_client_core::crash_report::{self, SavedReport};

pub(crate) use kattri_client_core::crash_report::CrashReportingGate;

/// The result of one background notice action.
enum NoticeOutcome {
    /// The acknowledgment marker was written; the reports stay on disk.
    Acknowledged,
    /// The purge finished; `remaining` is what is still unacknowledged.
    Deleted {
        removed: usize,
        remaining: Vec<SavedReport>,
    },
    /// The action failed; the text is shown in the notice.
    Failed { action: &'static str, error: String },
}

/// Unacknowledged saved reports shown once after launch.
#[derive(Debug, Default)]
pub(crate) struct CrashReportNotice {
    dir: Option<PathBuf>,
    reports: Vec<SavedReport>,
    /// The Delete button was pressed once; a second press really deletes.
    delete_armed: bool,
    /// The last operation error, shown in the notice until the next successful action.
    message: Option<String>,
    /// A disk action running off the frame loop; polled without blocking.
    pending: Option<Receiver<NoticeOutcome>>,
}

impl CrashReportNotice {
    /// Read the unacknowledged reports once. A missing folder is an empty notice, not an
    /// error, and nothing is deleted or acknowledged here.
    pub(crate) fn load(dir: Option<PathBuf>) -> Self {
        let reports = dir
            .as_deref()
            .map(crash_report::unacknowledged_reports)
            .unwrap_or_default();
        Self {
            dir,
            reports,
            delete_armed: false,
            message: None,
            pending: None,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.reports.is_empty()
    }

    pub(crate) fn report_count(&self) -> usize {
        self.reports.len()
    }

    /// Report file paths, in the newest-first order from the core listing.
    pub(crate) fn display_paths(&self) -> Vec<String> {
        self.reports
            .iter()
            .map(|report| report.path.display().to_string())
            .collect()
    }

    pub(crate) fn delete_armed(&self) -> bool {
        self.delete_armed
    }

    pub(crate) fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Whether a background action is still running.
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Collect a finished background action. Never blocks; call once per frame.
    pub(crate) fn poll(&mut self) {
        let Some(receiver) = self.pending.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(outcome) => {
                self.pending = None;
                self.apply(outcome);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.message = Some("The crash report action did not finish.".to_owned());
            }
        }
    }

    fn apply(&mut self, outcome: NoticeOutcome) {
        match outcome {
            NoticeOutcome::Acknowledged => {
                self.reports.clear();
                self.delete_armed = false;
                self.message = None;
            }
            NoticeOutcome::Deleted { removed, remaining } => {
                self.reports = remaining;
                self.delete_armed = false;
                self.message = if self.reports.is_empty() {
                    None
                } else {
                    Some(format!(
                        "{removed} saved files were removed, but {} reports could not be deleted.",
                        self.reports.len()
                    ))
                };
            }
            NoticeOutcome::Failed { action, error } => {
                self.message = Some(format!("{action}: {error}"));
            }
        }
    }

    /// Run one disk action for the launch folder on a worker thread.
    ///
    /// Only one action runs at a time; a second request is ignored until [`poll`] has
    /// collected the first result. The frame loop never calls the file system through
    /// this path.
    fn start(
        &mut self,
        action: &'static str,
        work: impl FnOnce(&Path) -> io::Result<NoticeOutcome> + Send + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("kattri-crash-notice".to_owned())
            .spawn(move || {
                let outcome = work(&dir).unwrap_or_else(|error| NoticeOutcome::Failed {
                    action,
                    error: error.to_string(),
                });
                // The notice may already be gone; the result is dropped with it.
                let _ = sender.send(outcome);
            });
        match spawned {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.message = Some(format!("{action}: {error}")),
        }
    }

    /// Open the crash folder, never a report file. The folder is the one captured at
    /// launch; no path from a report or a setting is passed to the opener.
    pub(crate) fn open_folder(&mut self) {
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        match open_directory(dir) {
            Ok(()) => self.message = None,
            Err(error) => {
                self.message = Some(format!("The crash folder could not be opened: {error}"));
            }
        }
    }

    /// Mark the saved reports as read on a worker thread. They stay on disk.
    pub(crate) fn acknowledge(&mut self) {
        if self.pending.is_some() {
            return;
        }
        if self.dir.is_none() {
            self.reports.clear();
            self.delete_armed = false;
            return;
        }
        self.start("The reports could not be marked as read", |dir| {
            crash_report::acknowledge_reports(dir)?;
            Ok(NoticeOutcome::Acknowledged)
        });
    }

    /// Arm the delete on the first call and delete on the second. Reports are never
    /// removed by loading the notice or by acknowledging it.
    pub(crate) fn delete(&mut self) {
        if self.pending.is_some() {
            return;
        }
        if !self.delete_armed {
            self.delete_armed = true;
            self.message = None;
            return;
        }
        if self.dir.is_none() {
            self.reports.clear();
            self.delete_armed = false;
            return;
        }
        self.start("The saved reports could not be deleted", |dir| {
            let removed = crash_report::purge_saved_reports(dir)?;
            // Purging is best effort per file; list what is left instead of
            // claiming everything is gone.
            let remaining = crash_report::unacknowledged_reports(dir);
            Ok(NoticeOutcome::Deleted { removed, remaining })
        });
    }
}

/// Open an existing directory with the platform file manager.
///
/// Only a directory is accepted, and no shell is involved: the path is one argument to
/// the opener, so a report file or a crafted name cannot run a command.
fn open_directory(dir: &Path) -> io::Result<()> {
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the crash folder does not exist",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no folder opener on this platform",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kattri_client_core::crash_report::CrashReportingSettings;
    use std::fs;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "kattri-crash-ui-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn write_report(dir: &Path, stamp: u64) -> PathBuf {
        crash_report::write_panic_report(
            dir,
            CrashReportingSettings { enabled: true },
            "1.2.3",
            stamp,
            "boom",
            &[],
        )
        .expect("write succeeds")
        .expect("enabled reporting writes a report")
    }

    /// Poll like the frame loop until the background action finishes.
    fn wait_for_action(notice: &mut CrashReportNotice) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while notice.is_busy() {
            assert!(
                Instant::now() < deadline,
                "the background action did not finish"
            );
            notice.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn load_reads_unacknowledged_reports_without_deleting_them() {
        let dir = scratch_dir("load");
        write_report(&dir, 1);
        write_report(&dir, 2);
        let notice = CrashReportNotice::load(Some(dir.clone()));
        assert!(notice.is_open());
        assert_eq!(notice.report_count(), 2);
        assert_eq!(notice.display_paths().len(), 2);
        assert_eq!(crash_report::saved_reports(&dir).len(), 2);
        assert_eq!(crash_report::unacknowledged_reports(&dir).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_absent_folder_shows_no_notice() {
        let missing = scratch_dir("missing");
        assert!(!CrashReportNotice::load(Some(missing)).is_open());
        assert!(!CrashReportNotice::load(None).is_open());
    }

    #[test]
    fn acknowledge_marks_reports_read_without_deleting_them() {
        let dir = scratch_dir("ack");
        let path = write_report(&dir, 1);
        let mut notice = CrashReportNotice::load(Some(dir.clone()));
        notice.acknowledge();
        // The disk work is off this thread: the result is applied only by poll.
        assert!(notice.is_busy());
        assert!(path.exists(), "acknowledgment never deletes a report");
        wait_for_action(&mut notice);
        assert!(!notice.is_open());
        assert!(path.exists(), "acknowledgment never deletes a report");
        assert!(crash_report::unacknowledged_reports(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_needs_a_second_explicit_click() {
        let dir = scratch_dir("delete");
        let path = write_report(&dir, 1);
        let mut notice = CrashReportNotice::load(Some(dir.clone()));
        notice.delete();
        assert!(path.exists(), "the first click only arms the delete");
        assert!(notice.is_open());
        assert!(notice.delete_armed());
        notice.delete();
        assert!(notice.is_busy());
        wait_for_action(&mut notice);
        assert!(!path.exists(), "the confirmed click deletes");
        assert!(!notice.is_open());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn acknowledging_an_armed_notice_keeps_the_reports() {
        let dir = scratch_dir("armed-ack");
        let path = write_report(&dir, 1);
        let mut notice = CrashReportNotice::load(Some(dir.clone()));
        notice.delete();
        notice.acknowledge();
        wait_for_action(&mut notice);
        assert!(path.exists());
        assert!(!notice.delete_armed());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_request_while_busy_is_ignored() {
        let dir = scratch_dir("busy");
        let path = write_report(&dir, 1);
        let mut notice = CrashReportNotice::load(Some(dir.clone()));
        notice.delete();
        notice.delete();
        assert!(notice.is_busy());
        // A second delete while the first runs must not arm a third click.
        notice.delete();
        wait_for_action(&mut notice);
        assert!(!path.exists());
        assert!(!notice.delete_armed());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_without_a_pending_action_does_nothing() {
        let mut notice = CrashReportNotice::default();
        notice.poll();
        assert!(!notice.is_busy());
        assert!(notice.message().is_none());
    }

    #[test]
    fn open_directory_rejects_missing_paths_and_files() {
        let dir = scratch_dir("open");
        fs::create_dir_all(&dir).expect("directory");
        let file = dir.join("report.txt");
        fs::write(&file, "x").expect("file");
        assert!(open_directory(&file).is_err());
        assert!(open_directory(&dir.join("missing")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
