//! Download jobs on the network worker.
//!
//! The worker owns the [`DownloadManager`]. Opening the profile folder, starting, pausing and
//! resuming jobs touch disk or the network, so each runs as a worker command and never on the
//! UI thread. Playing a committed download reads only the profile folder, but it still runs
//! there so the UI never blocks on file checks. The functions here turn manager results into
//! worker events. They hold no state of their own beyond what the manager keeps.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use jellyfin_api::{Session, SessionAuthorization};
use kattri_client_core::downloads::{DownloadJob, DownloadSnapshot, DownloadState, Validators};
use kattri_downloads::driver::FailureReason;
use kattri_downloads::manager::{
    DownloadManager, DownloadOwner, JobView, ManagerError, OfflineReadiness, PlaybackRefusal,
};
use kattri_downloads::messages::{Notice, failure_message, playback_message};

use super::{WorkerCommand, WorkerEvent};
use crate::ui::downloads::{DownloadAction, DownloadIntent, RowOwner};

pub(crate) const NOT_OPEN_MESSAGE: &str = "Downloads are not ready yet. Try again in a moment.";
pub(crate) const SIGN_IN_MESSAGE: &str = "Sign in to the server before downloading.";
const UNTITLED: &str = "Downloaded item";

/// One download as the page shows it. The job is rebuilt with the client-core model, so the
/// page's button checks use the same transitions as the rest of the download code.
// The Downloads page reads these fields once ui/mod.rs routes Page::Downloads to it. Until
// that routing exists, only the tests read them.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct DownloadRow {
    pub item_id: String,
    /// The saved server and user of this download. `user_id` is `None` only for a job
    /// saved before user ownership was recorded.
    pub server_id: String,
    pub user_id: Option<String>,
    pub job: DownloadJob,
    /// A transfer thread owns the job. The page shows it as downloading and offers pause.
    pub running: bool,
    pub notice: Option<Notice>,
    /// Pre-departure readiness check from the download manager (local file & verification).
    pub readiness: OfflineReadiness,
    /// Exact reason a transfer failed, so the row can show it after a restart.
    pub failure: Option<FailureReason>,
}

/// On-demand full SHA-256 verification status stored in memory per item ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerifyOutcome {
    Checking,
    Verified,
    Failed(String),
}

/// Download state the app keeps between worker events.
#[derive(Debug, Default)]
pub struct DownloadsState {
    pub rows: Vec<DownloadRow>,
    /// Titles live only in memory, so the job list file never holds them.
    titles: HashMap<String, String>,
    verify_outcomes: HashMap<String, (u64, VerifyOutcome)>,
    pub opened: bool,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
}

impl DownloadsState {
    pub fn apply_rows(&mut self, rows: Vec<DownloadRow>) {
        self.rows = rows;
        // A late background error is one-shot: keep it until an explicit user action
        // clears it. An automatic refresh must not erase a just-delivered error.
    }

    /// Called only from an explicit user action, never from a refresh or tick.
    pub fn clear_error(&mut self) {
        self.error = None;
    }

    pub fn fail(&mut self, message: String) {
        self.error = Some(message);
    }

    pub fn remember_title(&mut self, item_id: &str, title: &str) {
        self.titles.insert(item_id.to_owned(), title.to_owned());
    }

    pub fn mark_verifying(&mut self, item_id: &str, request_id: u64) {
        self.verify_outcomes
            .insert(item_id.to_owned(), (request_id, VerifyOutcome::Checking));
    }

    pub fn mark_verify_result(&mut self, item_id: &str, request_id: u64, error: Option<String>) {
        if let Some((expected_id, _)) = self.verify_outcomes.get(item_id)
            && *expected_id != request_id
        {
            return;
        }
        let outcome = match error {
            None => VerifyOutcome::Verified,
            Some(message) => VerifyOutcome::Failed(message),
        };
        self.verify_outcomes
            .insert(item_id.to_owned(), (request_id, outcome));
    }

    pub fn verify_outcome(&self, item_id: &str) -> Option<&VerifyOutcome> {
        self.verify_outcomes
            .get(item_id)
            .map(|(_, outcome)| outcome)
    }

    /// The page's title for a row. Read by the page once it is routed.
    #[allow(dead_code)]
    pub fn title(&self, item_id: &str) -> &str {
        self.titles.get(item_id).map_or(UNTITLED, String::as_str)
    }

    pub fn has_running(&self) -> bool {
        self.rows.iter().any(|row| row.running)
    }
}

pub(crate) fn open(dir: &Path) -> Result<DownloadManager, &'static str> {
    DownloadManager::open(dir).map_err(|error| message_for(&error))
}

/// Rows for every saved job, sorted by item ID as the manager returns them.
pub(crate) fn rows(manager: &DownloadManager) -> Vec<DownloadRow> {
    rows_from_views(&manager.list())
}

fn rows_from_views(views: &[JobView]) -> Vec<DownloadRow> {
    views.iter().map(row_from_view).collect()
}

fn row_from_view(view: &JobView) -> DownloadRow {
    // The manager does not expose a live state while a transfer runs. The saved job is
    // Queued in that case, and the row shows Downloading from `running`.
    let state = match view.state {
        DownloadState::Negotiating | DownloadState::Downloading => DownloadState::Queued,
        other => other,
    };
    let snapshot = DownloadSnapshot {
        state,
        validators: Validators::default(),
        expected_total_length: view.expected_total_length,
        durable_offset: view.durable_offset,
    };
    DownloadRow {
        item_id: view.item_id.clone(),
        server_id: view.server_id.clone(),
        user_id: view.user_id.clone(),
        // The manager saves only snapshots that `from_snapshot` accepts. The fallback keeps the
        // row on the page instead of dropping a saved download if that ever changes.
        job: DownloadJob::from_snapshot(snapshot).unwrap_or_default(),
        running: view.running,
        notice: view.notice,
        readiness: view.readiness,
        failure: view.failure,
    }
}

pub(crate) fn list_event(manager: Option<&DownloadManager>) -> WorkerEvent {
    WorkerEvent::DownloadsUpdated {
        rows: manager.map(rows).unwrap_or_default(),
    }
}

/// Resolves one committed download for offline playback as `owner`.
///
/// The signature deliberately takes no server address or authorization. This path therefore
/// cannot make a server request or read credentials, whether or not the app is connected. A
/// refusal carries its own explicit reason from the download manager. The request id is
/// echoed so the app can refuse an answer to an older Play press.
pub(crate) fn play_event(
    manager: Option<&DownloadManager>,
    request_id: u64,
    item_id: &str,
    owner: &DownloadOwner,
) -> WorkerEvent {
    let Some(manager) = manager else {
        return play_failed(request_id, item_id, NOT_OPEN_MESSAGE);
    };
    match manager.playable_download(item_id, owner) {
        Ok(download) => WorkerEvent::DownloadPlayReady {
            request_id,
            item_id: download.item_id,
            server_id: download.server_id,
            user_id: download.user_id,
            path: download.path,
            verification: download.verification,
        },
        Err(refusal) => play_failed(request_id, item_id, playback_message(refusal)),
    }
}

/// Verifies one committed download locally (full SHA-256 + owner/size check) without
/// touching the player or any network connection.
pub(crate) fn verify_event(
    manager: Option<&DownloadManager>,
    request_id: u64,
    item_id: &str,
    owner: &DownloadOwner,
) -> WorkerEvent {
    let error = match manager {
        None => Some(NOT_OPEN_MESSAGE.to_owned()),
        Some(manager) => match manager.playable_download(item_id, owner) {
            Ok(_) => None,
            Err(refusal) => Some(playback_message(refusal).to_owned()),
        },
    };
    WorkerEvent::DownloadVerified {
        request_id,
        item_id: item_id.to_owned(),
        error,
    }
}

pub(crate) fn verify_failed(request_id: u64, item_id: &str, message: &str) -> WorkerEvent {
    WorkerEvent::DownloadVerified {
        request_id,
        item_id: item_id.to_owned(),
        error: Some(message.to_owned()),
    }
}

/// A refused local play, carrying the request id of the Play press it answers.
pub(crate) fn play_failed(request_id: u64, item_id: &str, message: &str) -> WorkerEvent {
    WorkerEvent::DownloadPlayFailed {
        request_id,
        item_id: item_id.to_owned(),
        message: message.to_owned(),
    }
}

/// A signed-out play whose saved row has no user: there is no proven owner to act for.
pub(crate) fn owner_unknown_event(request_id: u64, item_id: &str) -> WorkerEvent {
    play_failed(
        request_id,
        item_id,
        playback_message(PlaybackRefusal::OwnerUnknown),
    )
}

/// Drains a transfer thread's late error into a `DownloadFailed` event. Called after a
/// refresh so the error surfaces even when list polling has stopped.
pub(crate) fn background_error_event(manager: Option<&DownloadManager>) -> Option<WorkerEvent> {
    manager
        .and_then(DownloadManager::take_background_error)
        .map(|error| failure_event(message_for(&error)))
}

/// Human text for a job failure. Uses the download crate's exhaustive message table.
pub(crate) fn failure_text(reason: &FailureReason) -> &'static str {
    failure_message(reason)
}

pub(crate) fn failure_event(message: &str) -> WorkerEvent {
    WorkerEvent::DownloadFailed {
        message: message.to_owned(),
    }
}

/// After a command that changed a job, the event carries the new list. A refused command
/// carries its message instead.
fn after(manager: Option<&DownloadManager>, result: Result<(), &'static str>) -> WorkerEvent {
    match result {
        Ok(()) => list_event(manager),
        Err(message) => failure_event(message),
    }
}

/// The server and user that own a download started from this session.
///
/// Both IDs are needed: an item ID is unique only inside one server, and one server can have
/// several users. A server that reported no ID cannot scope a download.
pub(crate) fn session_owner(session: &Session) -> Result<DownloadOwner, &'static str> {
    owner_for(session.server_id.as_deref(), &session.user.id)
}

fn owner_for(server_id: Option<&str>, user_id: &str) -> Result<DownloadOwner, &'static str> {
    let server_id =
        server_id.ok_or("This server did not report an ID, so downloads are unavailable.")?;
    DownloadOwner::new(server_id, user_id)
        .map_err(|_| "This account did not give a usable ID for downloads.")
}

pub(crate) fn start_job(
    manager: Option<&DownloadManager>,
    owner: &DownloadOwner,
    base: &str,
    item_id: &str,
    auth: &SessionAuthorization,
) -> Result<Vec<DownloadRow>, &'static str> {
    let manager = manager.ok_or(NOT_OPEN_MESSAGE)?;
    manager
        .start(owner, base, item_id, auth)
        .map_err(|error| message_for(&error))?;
    Ok(rows(manager))
}

pub(crate) fn resume_event(
    manager: Option<&DownloadManager>,
    owner: &DownloadOwner,
    base: &str,
    item_id: &str,
    auth: &SessionAuthorization,
) -> WorkerEvent {
    let result = match manager {
        None => Err(NOT_OPEN_MESSAGE),
        Some(manager) => manager
            .resume(owner, base, item_id, auth)
            .map_err(|error| message_for(&error)),
    };
    after(manager, result)
}

pub(crate) fn pause_event(manager: Option<&DownloadManager>, item_id: &str) -> WorkerEvent {
    let result = match manager {
        None => Err(NOT_OPEN_MESSAGE),
        Some(manager) => manager.pause(item_id).map_err(|error| message_for(&error)),
    };
    after(manager, result)
}

/// Asks every running transfer to stop. Called on sign-out, because a transfer keeps the
/// bearer header it started with until it stops.
pub(crate) fn pause_running(manager: &DownloadManager) {
    for view in manager.list().into_iter().filter(|view| view.running) {
        // A job that finished in the meantime has nothing left to pause.
        let _ = manager.pause(&view.item_id);
    }
}

/// Maps a page intent to the worker command that carries it out. The request id is the app's
/// id for this press; only Play echoes it back.
pub(super) fn command_for_intent(intent: &DownloadIntent, request_id: u64) -> WorkerCommand {
    match intent.action {
        DownloadAction::Play | DownloadAction::StartOver => WorkerCommand::DownloadPlay {
            request_id,
            item_id: intent.id.clone(),
            row_owner: saved_owner(&intent.owner),
        },
        DownloadAction::Verify => WorkerCommand::DownloadVerify {
            request_id,
            item_id: intent.id.clone(),
            row_owner: saved_owner(&intent.owner),
        },
        DownloadAction::Pause => WorkerCommand::DownloadPause {
            item_id: intent.id.clone(),
        },
        DownloadAction::Resume => WorkerCommand::DownloadResume {
            item_id: intent.id.clone(),
        },
    }
}

/// The validated owner saved on a row, or `None` when the row has no saved user.
fn saved_owner(owner: &RowOwner) -> Option<DownloadOwner> {
    let user_id = owner.user_id.as_deref()?;
    DownloadOwner::new(owner.server_id.as_str(), user_id).ok()
}

/// User text for a manager error. The match is exhaustive, so a new error variant fails to
/// compile until it has a message. Paths, server addresses and tokens never appear here.
fn message_for(error: &ManagerError) -> &'static str {
    match error {
        ManagerError::Io(_)
        | ManagerError::Fs(_)
        | ManagerError::Persist(_)
        | ManagerError::Encode
        | ManagerError::ListTooLarge => {
            "Downloads could not be saved. Check the profile folder and try again."
        }
        ManagerError::Driver(_) => "The download could not start.",
        ManagerError::InvalidServerId => "This server did not give a usable ID for downloads.",
        ManagerError::InvalidUserId => "This account did not give a usable ID for downloads.",
        ManagerError::UserMismatch => "This download belongs to a different user.",
        ManagerError::OwnerUnknown => {
            "This download was saved without an owner. Download it again to play it."
        }
        ManagerError::AlreadyOpen => "Downloads are already open in another Jetfin window.",
        ManagerError::AlreadyTracked => "This item already has a download.",
        ManagerError::UnknownItem => "This download is no longer in the list.",
        ManagerError::AlreadyRunning => "This download is already running.",
        ManagerError::NotPausable => "This download cannot be paused right now.",
        ManagerError::NotResumable => "This download cannot be resumed right now.",
        ManagerError::ServerMismatch => "This download belongs to a different server.",
        ManagerError::ThreadStart => "The download could not start. Try again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_owner() -> RowOwner {
        RowOwner {
            server_id: "server-1".to_owned(),
            user_id: Some("user-1".to_owned()),
        }
    }

    fn play_owner() -> DownloadOwner {
        DownloadOwner::new("server-1", "user-1").expect("valid owner")
    }

    fn view(
        item_id: &str,
        state: DownloadState,
        running: bool,
        durable_offset: u64,
        expected_total_length: Option<u64>,
        notice: Option<Notice>,
    ) -> JobView {
        JobView {
            item_id: item_id.to_owned(),
            server_id: "server-1".to_owned(),
            user_id: Some("user-1".to_owned()),
            state,
            running,
            durable_offset,
            expected_total_length,
            notice,
            verification: None,
            readiness: OfflineReadiness::NotComplete,
            failure: None,
        }
    }

    #[test]
    fn pause_intent_maps_to_the_pause_command() {
        let intent = DownloadIntent {
            id: "item-1".to_owned(),
            action: DownloadAction::Pause,
            owner: row_owner(),
        };
        let WorkerCommand::DownloadPause { item_id } = command_for_intent(&intent, 0) else {
            panic!("a pause intent must send DownloadPause");
        };
        assert_eq!(item_id, "item-1");
    }

    #[test]
    fn resume_intent_maps_to_a_command_without_a_caller_supplied_base() {
        let intent = DownloadIntent {
            id: "item-2".to_owned(),
            action: DownloadAction::Resume,
            owner: row_owner(),
        };
        let WorkerCommand::DownloadResume { item_id } = command_for_intent(&intent, 0) else {
            panic!("a resume intent must send DownloadResume");
        };
        assert_eq!(item_id, "item-2");
    }

    #[test]
    fn play_intent_maps_to_the_local_play_command_with_its_owner() {
        let intent = DownloadIntent {
            id: "item-3".to_owned(),
            action: DownloadAction::Play,
            owner: row_owner(),
        };
        let WorkerCommand::DownloadPlay {
            request_id,
            item_id,
            row_owner: sent_owner,
        } = command_for_intent(&intent, 7)
        else {
            panic!("a play intent must send DownloadPlay");
        };
        assert_eq!(request_id, 7);
        assert_eq!(item_id, "item-3");
        assert_eq!(sent_owner, Some(play_owner()));
    }

    #[test]
    fn a_row_without_a_saved_user_carries_no_owner() {
        let intent = DownloadIntent {
            id: "item-4".to_owned(),
            action: DownloadAction::Play,
            owner: RowOwner {
                server_id: "server-1".to_owned(),
                user_id: None,
            },
        };
        let WorkerCommand::DownloadPlay {
            row_owner: sent_owner,
            ..
        } = command_for_intent(&intent, 8)
        else {
            panic!("a play intent must send DownloadPlay");
        };
        assert_eq!(sent_owner, None, "an unknown user is never guessed");
    }

    #[test]
    fn owner_for_refuses_a_missing_server_or_an_unusable_user() {
        assert_eq!(
            owner_for(None, "user-1"),
            Err("This server did not report an ID, so downloads are unavailable.")
        );
        assert_eq!(
            owner_for(Some("server-1"), "bad id"),
            Err("This account did not give a usable ID for downloads.")
        );
        assert_eq!(owner_for(Some("server-1"), "user-1"), Ok(play_owner()));
    }

    #[test]
    fn rows_keep_the_saved_owner() {
        let rows = rows_from_views(&[view("a", DownloadState::Committed, false, 0, None, None)]);
        assert_eq!(rows[0].server_id, "server-1");
        assert_eq!(rows[0].user_id.as_deref(), Some("user-1"));
    }

    #[test]
    fn list_result_updates_the_page_rows() {
        let views = [
            view(
                "paused",
                DownloadState::Paused,
                false,
                512,
                Some(1024),
                Some(Notice::RangesIgnored),
            ),
            view("live", DownloadState::Downloading, true, 0, Some(10), None),
        ];
        let rows = rows_from_views(&views);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item_id, "paused");
        assert_eq!(rows[0].job.snapshot().state, DownloadState::Paused);
        assert_eq!(rows[0].job.snapshot().durable_offset, 512);
        assert!(!rows[0].running);
        // A live state is not saved, so the running row is rebuilt as Queued.
        assert_eq!(rows[1].job.snapshot().state, DownloadState::Queued);
        assert!(rows[1].running);

        let mut state = DownloadsState::default();
        state.apply_rows(rows);
        assert_eq!(state.rows.len(), 2);
        assert!(state.has_running());
        assert_eq!(state.error, None);
    }

    #[test]
    fn restart_notice_reaches_the_row() {
        let rows = rows_from_views(&[view(
            "a",
            DownloadState::Queued,
            false,
            0,
            None,
            Some(Notice::RangesIgnored),
        )]);
        let text = rows[0].notice.map(Notice::text);
        assert_eq!(
            text,
            Some(
                "This server does not support resuming downloads. The download started again from the beginning."
            )
        );
    }

    #[test]
    fn automatic_rows_do_not_clear_a_late_background_error() {
        let mut state = DownloadsState::default();
        state.fail("late save error".to_owned());
        state.apply_rows(Vec::new());
        assert_eq!(state.error.as_deref(), Some("late save error"));
        state.clear_error();
        assert_eq!(state.error, None);
    }

    #[test]
    fn failure_reason_reaches_the_row_and_keeps_its_exact_text() {
        let mut views = vec![view("failed", DownloadState::Failed, false, 0, None, None)];
        views[0].failure = Some(FailureReason::Http(503));
        let rows = rows_from_views(&views);
        assert_eq!(rows[0].failure, Some(FailureReason::Http(503)));
        assert_eq!(
            failure_text(&rows[0].failure.expect("failure")),
            "The server returned an error. The download stopped."
        );
    }

    #[test]
    fn titles_fall_back_to_a_neutral_label() {
        let mut state = DownloadsState::default();
        state.remember_title("known", "A Film");
        assert_eq!(state.title("known"), "A Film");
        assert_eq!(state.title("unknown"), UNTITLED);
    }

    #[test]
    fn restored_verifying_view_rebuilds_a_resumable_row() {
        let rows = rows_from_views(&[view(
            "verifying",
            DownloadState::Verifying,
            false,
            1024,
            Some(1024),
            None,
        )]);
        assert_eq!(rows[0].job.snapshot().state, DownloadState::Verifying);
        assert_eq!(rows[0].job.snapshot().durable_offset, 1024);
        let controls = crate::ui::downloads::controls(&rows[0].job, rows[0].running);
        assert!(!controls.pause);
        assert!(controls.resume, "a restored verifying row can be resumed");
    }

    const PLAY_TEMP: &str = "0123456789abcdef.part";

    /// Opens a manager over a seeded folder. No session, client or server exists here.
    fn seeded_manager(
        label: &str,
        file_bytes: Option<&[u8]>,
        record_state: &str,
        offset: u64,
        total: u64,
        verification: Option<&str>,
    ) -> (std::path::PathBuf, DownloadManager) {
        let downloads =
            std::env::temp_dir().join(format!("kattri-fm19-play-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&downloads);
        std::fs::create_dir_all(downloads.join("tmp")).expect("temp dir");
        if let Some(bytes) = file_bytes {
            std::fs::write(downloads.join("tmp").join(PLAY_TEMP), bytes).expect("temp bytes");
        }
        let verification = verification
            .map(|value| format!(r#","verification":"{value}""#))
            .unwrap_or_default();
        let list = format!(
            r#"{{"schemaVersion":1,"jobs":[{{"itemId":"item-1","serverId":"server-1","userId":"user-1","record":{{"version":1,"state":"{record_state}","etag":null,"last_modified":null,"expected_total_length":{total},"durable_offset":{offset},"temp_name":"{PLAY_TEMP}"}}{verification}}}]}}"#
        );
        std::fs::write(downloads.join("download-jobs.json"), list).expect("job list");
        let manager = DownloadManager::open(&downloads).expect("open seeded manager");
        (downloads, manager)
    }

    #[test]
    fn committed_download_resolves_to_a_local_play_without_a_session() {
        let (downloads, manager) = seeded_manager(
            "ready",
            Some(b"offline bytes"),
            "committed",
            13,
            13,
            Some("verified"),
        );
        match play_event(Some(&manager), 11, "item-1", &play_owner()) {
            WorkerEvent::DownloadPlayReady {
                request_id,
                item_id,
                server_id,
                user_id,
                path,
                verification,
            } => {
                assert_eq!(request_id, 11);
                assert_eq!(item_id, "item-1");
                assert_eq!(server_id, "server-1");
                assert_eq!(user_id, "user-1");
                assert_eq!(std::fs::read(path).expect("bytes"), b"offline bytes");
                assert_eq!(
                    verification,
                    kattri_downloads::verify::Verification::Verified
                );
            }
            _ => panic!("a committed download must resolve to a local play"),
        }
        drop(manager);
        let _ = std::fs::remove_dir_all(downloads);
    }

    #[test]
    fn a_stale_identity_is_refused_with_its_exact_reason() {
        let (downloads, manager) = seeded_manager(
            "stale-owner",
            Some(b"offline bytes"),
            "committed",
            13,
            13,
            Some("verified"),
        );
        for (owner, expected) in [
            (
                DownloadOwner::new("server-2", "user-1").expect("owner"),
                "This download belongs to a different server.",
            ),
            (
                DownloadOwner::new("server-1", "user-2").expect("owner"),
                "This download belongs to a different user.",
            ),
        ] {
            match play_event(Some(&manager), 21, "item-1", &owner) {
                WorkerEvent::DownloadPlayFailed {
                    request_id,
                    item_id,
                    message,
                } => {
                    assert_eq!(request_id, 21);
                    assert_eq!(item_id, "item-1");
                    assert_eq!(message, expected);
                }
                _ => panic!("a stale identity must be refused"),
            }
        }
        drop(manager);
        let _ = std::fs::remove_dir_all(downloads);
    }

    #[test]
    fn a_play_without_a_proven_owner_is_refused_as_unknown() {
        match owner_unknown_event(23, "item-1") {
            WorkerEvent::DownloadPlayFailed {
                request_id,
                item_id,
                message,
            } => {
                assert_eq!(request_id, 23);
                assert_eq!(item_id, "item-1");
                assert_eq!(
                    message,
                    "This download was saved without an owner. Download it again to play it."
                );
            }
            _ => panic!("an unknown owner must be refused"),
        }
    }

    #[test]
    fn incomplete_and_missing_downloads_are_refused_with_text() {
        let (downloads, manager) = seeded_manager("incomplete", Some(b"ab"), "paused", 2, 4, None);
        match play_event(Some(&manager), 12, "item-1", &play_owner()) {
            WorkerEvent::DownloadPlayFailed {
                request_id,
                item_id,
                message,
            } => {
                assert_eq!(request_id, 12);
                assert_eq!(item_id, "item-1");
                assert_eq!(message, "This download is not complete yet.");
            }
            _ => panic!("an incomplete download must be refused"),
        }
        drop(manager);
        let _ = std::fs::remove_dir_all(downloads);

        let (downloads, manager) =
            seeded_manager("missing", None, "committed", 4, 4, Some("verified"));
        match play_event(Some(&manager), 13, "item-1", &play_owner()) {
            WorkerEvent::DownloadPlayFailed { message, .. } => {
                assert_eq!(
                    message,
                    "The downloaded file is missing. Download it again."
                );
            }
            _ => panic!("a missing file must be refused"),
        }
        drop(manager);
        let _ = std::fs::remove_dir_all(downloads);
    }

    #[test]
    fn play_without_an_open_downloads_folder_is_refused() {
        match play_event(None, 14, "item-1", &play_owner()) {
            WorkerEvent::DownloadPlayFailed {
                request_id,
                item_id,
                message,
            } => {
                assert_eq!(request_id, 14);
                assert_eq!(item_id, "item-1");
                assert_eq!(message, NOT_OPEN_MESSAGE);
            }
            _ => panic!("downloads must be open first"),
        }
    }
}
