//! Downloads page: one row per download job with its state, an optional notice,
//! and play, pause and resume controls.
//!
//! The page is a view. It performs no disk or network I/O. A click becomes a
//! [`DownloadIntent`] for the caller to send to the worker. The button rules
//! ([`controls`]) and the label ([`row_label`]) are pure functions, so the page
//! and its tests read the same values.

use super::ui_text;
use egui::{RichText, Ui};
#[cfg(test)]
use kattri_client_core::downloads::DownloadTransitionError;
use kattri_client_core::downloads::{DownloadJob, DownloadState};
use kattri_downloads::manager::OfflineReadiness;
use kattri_downloads::messages::Notice;
use kattri_i18n::ids;

use crate::theme::{self, Palette};

/// Rows laid out by one call to [`show`]. The job list comes from the caller, so it is bounded.
pub(crate) const MAX_ROWS: usize = 200;
/// Titles come from the server. Long names are cut so one row cannot take the page.
const MAX_TITLE_CHARS: usize = 256;
/// Shown when a row was saved without a user: Play would have no proven owner.
const OWNER_UNKNOWN_HINT: &str = "Download again";
/// Shown when another account owns the row and is signed in.
const SIGN_OUT_HINT: &str = "Sign out to play this download";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadAction {
    Play,
    StartOver,
    Verify,
    Pause,
    Resume,
}

/// On-demand full SHA-256 verification state for one committed download row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VerifyStatus<'a> {
    Checking,
    Verified,
    Failed(&'a str),
}

/// The saved owner of the row a control belongs to. Owned, because an intent outlives the row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RowOwner {
    pub server_id: String,
    /// `None` only for a job saved before user ownership was recorded.
    pub user_id: Option<String>,
}

/// The signed-in account, when one exists, for comparing with a row's saved owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SessionOwner<'a> {
    pub server_id: &'a str,
    pub user_id: &'a str,
}

/// A control the user pressed. The caller forwards it to the worker. Public because the app's
/// public download method takes it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadIntent {
    pub id: String,
    pub action: DownloadAction,
    /// The saved owner of the row. A play intent is never built from an item ID alone.
    pub owner: RowOwner,
}

/// One job as the page shows it. Borrowed from the caller; no URL is carried here.
pub(crate) struct DownloadRow<'a> {
    pub id: &'a str,
    pub resume_ticks: Option<i64>,
    pub title: &'a str,
    /// The saved server and user of the download.
    pub server_id: &'a str,
    pub user_id: Option<&'a str>,
    pub job: &'a DownloadJob,
    /// True while a transfer thread owns the job.
    pub running: bool,
    pub notice: Option<Notice>,
    /// Pre-departure readiness check for offline playback.
    pub readiness: OfflineReadiness,
    /// On-demand local SHA-256 check state triggered by "Verify offline file".
    pub verify_status: Option<VerifyStatus<'a>>,
    /// Exact failure text, shown when a job is in `Failed`.
    pub failure: Option<&'static str>,
}

impl DownloadRow<'_> {
    fn owner(&self) -> RowOwner {
        RowOwner {
            server_id: self.server_id.to_owned(),
            user_id: self.user_id.map(str::to_owned),
        }
    }
}

/// The text shown for one job, computed without any UI state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StatusLines {
    pub label: &'static str,
    pub notice: Option<&'static str>,
}

/// Which buttons a row offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Controls {
    pub play: bool,
    pub pause: bool,
    pub resume: bool,
}

pub(crate) fn state_label(state: DownloadState) -> &'static str {
    match state {
        DownloadState::Queued => ui_text(ids::DOWNLOADS_STATE_QUEUED),
        DownloadState::Negotiating => ui_text(ids::DOWNLOADS_STATE_NEGOTIATING),
        DownloadState::Downloading => ui_text(ids::DOWNLOADS_STATE_DOWNLOADING),
        DownloadState::Verifying => ui_text(ids::DOWNLOADS_STATE_VERIFYING),
        DownloadState::Committed => ui_text(ids::DOWNLOADS_STATE_COMMITTED),
        DownloadState::Paused => ui_text(ids::DOWNLOADS_STATE_PAUSED),
        DownloadState::Cancelled => ui_text(ids::DOWNLOADS_STATE_CANCELLED),
        DownloadState::Failed => ui_text(ids::DOWNLOADS_STATE_FAILED),
        DownloadState::NeedsAuth => ui_text(ids::DOWNLOADS_STATE_NEEDS_AUTH),
    }
}

/// A running job shows as downloading whatever its saved state is.
pub(crate) fn row_label(state: DownloadState, running: bool) -> &'static str {
    if running {
        state_label(DownloadState::Downloading)
    } else {
        state_label(state)
    }
}

pub(crate) fn status_lines(state: DownloadState, notice: Option<Notice>) -> StatusLines {
    StatusLines {
        label: state_label(state),
        notice: notice.map(Notice::text),
    }
}

/// Pause is offered while a transfer owns the job, or where the state machine allows it.
/// Resume is offered only for a stopped job that the model can resume. The probes work on
/// clones and leave the job unchanged.
pub(crate) fn controls(job: &DownloadJob, running: bool) -> Controls {
    Controls {
        // Play is only offered for an idle committed job. The manager still re-checks the
        // file, and refuses an incomplete or damaged one with an explicit reason.
        play: !running && job.snapshot().state == DownloadState::Committed,
        pause: running || can_pause(job),
        resume: !running && can_resume(job),
    }
}

fn can_pause(job: &DownloadJob) -> bool {
    matches!(
        job.snapshot().state,
        DownloadState::Negotiating | DownloadState::Downloading
    ) && job.clone().pause().is_ok()
}

fn can_resume(job: &DownloadJob) -> bool {
    match job.snapshot().state {
        DownloadState::Paused => job.clone().resume().is_ok(),
        DownloadState::NeedsAuth => job.clone().credentials_restored().is_ok(),
        DownloadState::Verifying => job.clone().restart_verification().is_ok(),
        DownloadState::Queued => true,
        _ => false,
    }
}

/// Applies a pause or resume the same way the worker will. The page only builds intents,
/// so the tests use this to check the button rules against the model: a resumed job may be
/// queued already, waiting for credentials, or restored in `Verifying`.
#[cfg(test)]
pub(crate) fn apply_action(
    job: &mut DownloadJob,
    action: DownloadAction,
) -> Result<(), DownloadTransitionError> {
    match action {
        // Play and Verify inspect the file without changing the job.
        DownloadAction::Play | DownloadAction::StartOver | DownloadAction::Verify => Ok(()),
        DownloadAction::Pause => job.pause(),
        DownloadAction::Resume => match job.snapshot().state {
            DownloadState::Queued => Ok(()),
            DownloadState::NeedsAuth => job.credentials_restored(),
            DownloadState::Verifying => job.restart_verification(),
            _ => job.resume(),
        },
    }
}

fn display_title(title: &str) -> String {
    title.chars().take(MAX_TITLE_CHARS).collect()
}

/// The saved owner as one muted line. The job list stores IDs, not server or user names.
pub(crate) fn owner_label(server_id: &str, user_id: Option<&str>) -> String {
    match user_id {
        Some(user_id) => format!("{server_id} / {user_id}"),
        None => format!("{server_id} / no saved user"),
    }
}

/// Why Play is not offered for this row beyond its job state.
///
/// A row without a saved user has no proven owner, so it is refused even while signed in. A
/// row owned by another server or user is refused while that account is signed in: signing
/// out makes the saved row the only identity, and the manager then admits it.
pub(crate) fn play_hint(
    server_id: &str,
    user_id: Option<&str>,
    session: Option<SessionOwner<'_>>,
) -> Option<&'static str> {
    match user_id {
        None => Some(OWNER_UNKNOWN_HINT),
        Some(user_id) => match session {
            Some(session) if session.server_id != server_id || session.user_id != user_id => {
                Some(SIGN_OUT_HINT)
            }
            _ => None,
        },
    }
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

/// Human-readable pre-departure readiness line for one download row.
pub(crate) fn readiness_label(
    readiness: OfflineReadiness,
    job: &DownloadJob,
) -> Option<(String, bool)> {
    match readiness {
        OfflineReadiness::ReadyVerified { bytes } => Some((
            format!("Ready offline · Verified · {}", format_bytes(bytes)),
            false,
        )),
        OfflineReadiness::ReadyLocalOnly { bytes } => Some((
            format!("Ready offline · Local file · {}", format_bytes(bytes)),
            false,
        )),
        OfflineReadiness::MissingOnDisk => Some((
            "Local file missing — download again before going offline".to_owned(),
            true,
        )),
        OfflineReadiness::SizeMismatch => Some((
            "Local file size changed — re-download to verify before going offline".to_owned(),
            true,
        )),
        OfflineReadiness::NotComplete => {
            let snap = job.snapshot();
            match (snap.durable_offset, snap.expected_total_length) {
                (done, Some(total)) if total > 0 && done > 0 => {
                    let pct = ((done.min(total) as f64 / total as f64) * 100.0).round() as u32;
                    Some((
                        format!(
                            "{}% · {} / {}",
                            pct,
                            format_bytes(done),
                            format_bytes(total)
                        ),
                        false,
                    ))
                }
                _ => None,
            }
        }
    }
}

/// Header summary showing how many saved items are ready for offline playback right now.
pub(crate) fn offline_summary(rows: &[DownloadRow<'_>]) -> String {
    let total = rows.len();
    let ready = rows
        .iter()
        .filter(|row| {
            matches!(
                row.readiness,
                OfflineReadiness::ReadyVerified { .. } | OfflineReadiness::ReadyLocalOnly { .. }
            )
        })
        .count();
    let damaged = rows
        .iter()
        .filter(|row| {
            matches!(
                row.readiness,
                OfflineReadiness::MissingOnDisk | OfflineReadiness::SizeMismatch
            )
        })
        .count();
    if damaged > 0 {
        format!("{ready} of {total} ready offline · {damaged} need attention")
    } else {
        format!("{ready} of {total} ready offline")
    }
}

pub(crate) fn show(
    ui: &mut Ui,
    rows: &[DownloadRow<'_>],
    colors: Palette,
    session: Option<SessionOwner<'_>>,
) -> Vec<DownloadIntent> {
    let mut intents = Vec::new();
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(ui_text(ids::DOWNLOADS_HEADING))
                    .color(colors.text)
                    .strong()
                    .size(28.0),
            );
            ui.label(
                RichText::new(if rows.is_empty() {
                    "Offline movies and episodes saved on this device.".to_owned()
                } else {
                    format!(
                        "Offline movies and episodes saved on this device · {}",
                        offline_summary(rows)
                    )
                })
                .color(colors.muted)
                .size(13.0),
            );
        });
    });
    ui.add_space(theme::SPACE_MD);
    if rows.is_empty() {
        ui.add_space(70.0);
        ui.vertical_centered(|ui| {
            super::empty_state_panel(
                ui,
                colors,
                ui_text(ids::DOWNLOADS_EMPTY),
                "Open any movie or episode and select Download to watch offline.",
            );
        });
        return intents;
    }
    let control_radius = theme::corner_radius(theme::RADIUS_CONTROL);
    for (index, row) in rows.iter().take(MAX_ROWS).enumerate() {
        if index > 0 {
            ui.add_space(theme::SPACE_SM);
        }
        let state = row.job.snapshot().state;
        let status = status_lines(state, row.notice);
        let controls = controls(row.job, row.running);
        let hint = play_hint(row.server_id, row.user_id, session);
        let owner = row.owner();
        egui::Frame::new()
            .fill(colors.surface())
            .stroke(colors.rim())
            .corner_radius(theme::corner_radius(theme::RADIUS_CARD))
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(display_title(row.title))
                                .color(colors.text)
                                .strong()
                                .size(16.0),
                        );
                        ui.label(
                            RichText::new(row_label(state, row.running))
                                .color(colors.muted)
                                .size(12.5),
                        );
                        ui.label(
                            RichText::new(owner_label(row.server_id, row.user_id))
                                .color(colors.muted)
                                .size(12.0),
                        );
                        if let Some((text, is_error)) = readiness_label(row.readiness, row.job) {
                            ui.label(
                                RichText::new(text)
                                    .color(if is_error { colors.danger } else { colors.text })
                                    .size(12.0),
                            );
                        }
                    });
                    ui.add_space(theme::SPACE_SM);
                    let playable = controls.play && hint.is_none();
                    let label = match row.resume_ticks.filter(|_| playable) {
                        Some(ticks) => super::primary_play_label(Some(ticks)),
                        None => ui_text(ids::DOWNLOADS_BUTTON_PLAY).to_owned(),
                    };
                    if ui
                        .add_enabled(
                            playable,
                            egui::Button::new(label).corner_radius(control_radius),
                        )
                        .clicked()
                    {
                        intents.push(DownloadIntent {
                            id: row.id.to_owned(),
                            action: DownloadAction::Play,
                            owner: owner.clone(),
                        });
                    }
                    if playable {
                        if row.resume_ticks.is_some()
                            && ui
                                .button(ui_text(ids::PLAYBACK_BUTTON_START_OVER))
                                .clicked()
                        {
                            intents.push(DownloadIntent {
                                id: row.id.to_owned(),
                                action: DownloadAction::StartOver,
                                owner: owner.clone(),
                            });
                        }
                        let checking = matches!(row.verify_status, Some(VerifyStatus::Checking));
                        let verify_label = if checking {
                            ui_text(ids::DOWNLOADS_CHECKING)
                        } else {
                            ui_text(ids::DOWNLOADS_CHECK)
                        };
                        if ui
                            .add_enabled(
                                !checking,
                                egui::Button::new(verify_label).corner_radius(control_radius),
                            )
                            .clicked()
                        {
                            intents.push(DownloadIntent {
                                id: row.id.to_owned(),
                                action: DownloadAction::Verify,
                                owner: owner.clone(),
                            });
                        }
                    }
                    if !controls.play
                        && ui
                            .add_enabled(
                                controls.pause,
                                egui::Button::new(ui_text(ids::DOWNLOADS_BUTTON_PAUSE))
                                    .corner_radius(control_radius),
                            )
                            .clicked()
                    {
                        intents.push(DownloadIntent {
                            id: row.id.to_owned(),
                            action: DownloadAction::Pause,
                            owner: owner.clone(),
                        });
                    }
                    if !controls.play
                        && ui
                            .add_enabled(
                                controls.resume,
                                egui::Button::new(ui_text(ids::DOWNLOADS_BUTTON_RESUME))
                                    .corner_radius(control_radius),
                            )
                            .clicked()
                    {
                        intents.push(DownloadIntent {
                            id: row.id.to_owned(),
                            action: DownloadAction::Resume,
                            owner: owner.clone(),
                        });
                    }
                });
                if let Some(hint) = hint {
                    ui.label(RichText::new(hint).size(12.5).color(colors.muted));
                }
                if let Some(verify) = row.verify_status {
                    match verify {
                        VerifyStatus::Checking => {
                            ui.label(
                                RichText::new(ui_text(ids::DOWNLOADS_CHECKING))
                                    .size(12.5)
                                    .color(colors.muted),
                            );
                        }
                        VerifyStatus::Verified => {
                            ui.label(
                                RichText::new(ui_text(ids::DOWNLOADS_CHECKED))
                                    .size(12.5)
                                    .color(colors.text),
                            );
                        }
                        VerifyStatus::Failed(message) => {
                            ui.label(RichText::new(message).size(12.5).color(colors.danger));
                        }
                    }
                }
                if let Some(notice) = status.notice {
                    ui.label(RichText::new(notice).size(12.5).color(colors.muted));
                }
                if let Some(failure) = row.failure {
                    ui.label(RichText::new(failure).size(12.5).color(colors.danger));
                }
            });
    }
    intents
}

#[cfg(test)]
mod tests {
    use super::*;
    use kattri_client_core::downloads::{DownloadSnapshot, RangeResponse, Validators};

    const SPEC_NOTICE: &str = "This server does not support resuming downloads. The download started again from the beginning.";

    const ALL_STATES: [DownloadState; 9] = [
        DownloadState::Queued,
        DownloadState::Negotiating,
        DownloadState::Downloading,
        DownloadState::Verifying,
        DownloadState::Committed,
        DownloadState::Paused,
        DownloadState::Cancelled,
        DownloadState::Failed,
        DownloadState::NeedsAuth,
    ];

    /// A job in `Downloading` with `offset` bytes flushed out of 10.
    fn downloading_at(offset: u64) -> DownloadJob {
        let mut job = DownloadJob::new();
        job.begin_negotiation().expect("negotiate");
        job.handle_response(RangeResponse::Ok {
            content_length: Some(10),
            validators: Validators::default(),
        })
        .expect("start");
        job.record_durable_bytes(offset).expect("flush");
        job
    }

    #[test]
    fn every_state_has_its_own_label() {
        let expected = [
            "Queued",
            "Checking the server",
            "Downloading",
            "Verifying",
            "Downloaded",
            "Paused",
            "Cancelled",
            "Failed",
            "Sign in needed",
        ];
        for (state, label) in ALL_STATES.into_iter().zip(expected) {
            assert_eq!(state_label(state), label, "{state:?}");
        }
    }

    #[test]
    fn notice_shows_for_each_state_only_when_one_is_set() {
        for state in ALL_STATES {
            assert_eq!(
                status_lines(state, None),
                StatusLines {
                    label: state_label(state),
                    notice: None,
                },
                "{state:?} without notice"
            );
            assert_eq!(
                status_lines(state, Some(Notice::RangesIgnored)),
                StatusLines {
                    label: state_label(state),
                    notice: Some(SPEC_NOTICE),
                },
                "{state:?} with RangesIgnored"
            );
        }
    }

    #[test]
    fn ranges_ignored_notice_is_the_spec_sentence_without_links_or_tokens() {
        let text = Notice::RangesIgnored.text();
        assert_eq!(text, SPEC_NOTICE);
        assert!(!text.contains("://"));
        assert!(!text.contains("api_key"));
        assert!(!text.contains("token"));
    }

    #[test]
    fn running_job_is_labelled_downloading_and_can_pause() {
        let job = downloading_at(4);
        assert_eq!(row_label(DownloadState::Queued, true), "Downloading");
        assert_eq!(row_label(DownloadState::Paused, false), "Paused");
        assert_eq!(
            controls(&job, true),
            Controls {
                play: false,
                pause: true,
                resume: false,
            }
        );
    }

    #[test]
    fn paused_job_offers_resume_only() {
        let mut job = downloading_at(4);
        apply_action(&mut job, DownloadAction::Pause).expect("pause");
        assert_eq!(
            controls(&job, false),
            Controls {
                play: false,
                pause: false,
                resume: true,
            }
        );
    }

    #[test]
    fn pause_then_resume_follows_the_state_machine() {
        let mut job = downloading_at(4);
        assert!(can_pause(&job));
        assert!(!can_resume(&job));

        apply_action(&mut job, DownloadAction::Pause).expect("pause");
        assert_eq!(job.snapshot().state, DownloadState::Paused);
        assert_eq!(job.snapshot().durable_offset, 4);
        assert!(!can_pause(&job));
        assert!(can_resume(&job));

        apply_action(&mut job, DownloadAction::Resume).expect("resume");
        assert_eq!(job.snapshot().state, DownloadState::Queued);
        assert_eq!(job.snapshot().durable_offset, 4);
    }

    #[test]
    fn resume_is_refused_while_downloading() {
        let mut job = downloading_at(4);
        assert_eq!(
            apply_action(&mut job, DownloadAction::Resume),
            Err(DownloadTransitionError::InvalidTransition {
                from: DownloadState::Downloading,
                to: DownloadState::Paused,
            })
        );
        assert_eq!(job.snapshot().state, DownloadState::Downloading);
    }

    #[test]
    fn pause_is_refused_after_commit() {
        let mut job = downloading_at(10);
        job.finish_download().expect("finish");
        job.commit_verified().expect("commit");
        assert!(!can_pause(&job));
        assert_eq!(
            apply_action(&mut job, DownloadAction::Pause),
            Err(DownloadTransitionError::InvalidTransition {
                from: DownloadState::Committed,
                to: DownloadState::Paused,
            })
        );
    }

    #[test]
    fn committed_idle_job_offers_play_and_nothing_else() {
        let mut job = downloading_at(10);
        job.finish_download().expect("finish");
        job.commit_verified().expect("commit");
        assert_eq!(
            controls(&job, false),
            Controls {
                play: true,
                pause: false,
                resume: false,
            }
        );
        assert_eq!(
            controls(&job, true),
            Controls {
                play: false,
                pause: true,
                resume: false,
            },
            "a running transfer is not handed to the player"
        );
        apply_action(&mut job, DownloadAction::Play).expect("play leaves the job unchanged");
        assert_eq!(job.snapshot().state, DownloadState::Committed);
    }

    #[test]
    fn button_probes_do_not_change_the_job() {
        let job = downloading_at(4);
        let before = job.clone();
        let _ = can_pause(&job);
        let _ = can_resume(&job);
        assert_eq!(job, before);
    }

    #[test]
    fn long_titles_are_cut_to_the_limit() {
        let long = "a".repeat(MAX_TITLE_CHARS + 44);
        assert_eq!(display_title(&long).chars().count(), MAX_TITLE_CHARS);
        assert_eq!(display_title("Short"), "Short");
    }

    #[test]
    fn readiness_labels_and_summary_surface_verified_missing_and_damaged_files() {
        let job = DownloadJob::new();
        let (verified, err) = readiness_label(
            OfflineReadiness::ReadyVerified {
                bytes: 2 * 1024 * 1024 * 1024,
            },
            &job,
        )
        .expect("verified");
        assert!(!err);
        assert!(
            verified.contains("Ready offline")
                && verified.contains("Verified")
                && verified.contains("2.0 GB")
        );

        let (local, err) = readiness_label(
            OfflineReadiness::ReadyLocalOnly {
                bytes: 512 * 1024 * 1024,
            },
            &job,
        )
        .expect("local");
        assert!(!err);
        assert!(local.contains("Local file") && local.contains("512.0 MB"));

        let (missing, err) =
            readiness_label(OfflineReadiness::MissingOnDisk, &job).expect("missing");
        assert!(err);
        assert!(missing.contains("missing"));

        let (mismatch, err) =
            readiness_label(OfflineReadiness::SizeMismatch, &job).expect("mismatch");
        assert!(err);
        assert!(mismatch.contains("size changed"));

        let rows = [
            DownloadRow {
                id: "1",
                resume_ticks: None,
                title: "A",
                server_id: "s",
                user_id: Some("u"),
                job: &job,
                running: false,
                notice: None,
                readiness: OfflineReadiness::ReadyVerified { bytes: 1024 },
                verify_status: None,
                failure: None,
            },
            DownloadRow {
                id: "2",
                resume_ticks: None,
                title: "B",
                server_id: "s",
                user_id: Some("u"),
                job: &job,
                running: false,
                notice: None,
                readiness: OfflineReadiness::MissingOnDisk,
                verify_status: None,
                failure: None,
            },
        ];
        assert_eq!(
            offline_summary(&rows),
            "1 of 2 ready offline · 1 need attention"
        );
    }

    /// A restored job whose body finished: `Verifying` with every byte durable.
    fn verifying_at(total: u64) -> DownloadJob {
        DownloadJob::from_snapshot(DownloadSnapshot {
            state: DownloadState::Verifying,
            validators: Validators {
                etag: Some("\"v1\"".to_owned()),
                last_modified: None,
            },
            expected_total_length: Some(total),
            durable_offset: total,
        })
        .expect("completed body restores")
    }

    #[test]
    fn restored_verifying_job_offers_resume_and_restarts_verification() {
        let mut job = verifying_at(10);
        assert_eq!(
            controls(&job, false),
            Controls {
                play: false,
                pause: false,
                resume: true,
            }
        );
        apply_action(&mut job, DownloadAction::Resume).expect("verification restarts");
        assert_eq!(job.snapshot().state, DownloadState::Queued);
        assert_eq!(job.snapshot().durable_offset, 10, "no byte is lost");
        assert_eq!(job.snapshot().expected_total_length, Some(10));
    }

    #[test]
    fn queued_job_offers_resume_without_a_transition() {
        let mut job = DownloadJob::new();
        assert_eq!(
            controls(&job, false),
            Controls {
                play: false,
                pause: false,
                resume: true,
            }
        );
        apply_action(&mut job, DownloadAction::Resume).expect("queued is already resumable");
        assert_eq!(job.snapshot().state, DownloadState::Queued);
    }

    #[test]
    fn needs_auth_job_offers_resume_after_credentials() {
        let mut job = DownloadJob::new();
        job.require_auth().expect("auth required");
        assert_eq!(
            controls(&job, false),
            Controls {
                play: false,
                pause: false,
                resume: true,
            }
        );
        apply_action(&mut job, DownloadAction::Resume).expect("credentials restored");
        assert_eq!(job.snapshot().state, DownloadState::Queued);
    }

    #[test]
    fn a_row_without_a_saved_user_never_offers_play() {
        let session = SessionOwner {
            server_id: "server-1",
            user_id: "user-1",
        };
        assert_eq!(play_hint("server-1", None, None), Some(OWNER_UNKNOWN_HINT));
        assert_eq!(
            play_hint("server-1", None, Some(session)),
            Some(OWNER_UNKNOWN_HINT),
            "a signed-in account is never assigned to an unowned row"
        );
    }

    #[test]
    fn another_account_blocks_play_with_a_sign_out_hint() {
        let session = SessionOwner {
            server_id: "server-1",
            user_id: "user-1",
        };
        assert_eq!(play_hint("server-1", Some("user-1"), Some(session)), None);
        assert_eq!(
            play_hint("server-2", Some("user-1"), Some(session)),
            Some(SIGN_OUT_HINT)
        );
        assert_eq!(
            play_hint("server-1", Some("user-2"), Some(session)),
            Some(SIGN_OUT_HINT)
        );
    }

    #[test]
    fn signed_out_rows_with_a_saved_owner_stay_playable() {
        assert_eq!(play_hint("server-1", Some("user-1"), None), None);
    }

    #[test]
    fn the_owner_line_shows_the_saved_ids_and_never_a_name() {
        assert_eq!(owner_label("server-1", Some("user-1")), "server-1 / user-1");
        assert_eq!(owner_label("server-1", None), "server-1 / no saved user");
    }
}
