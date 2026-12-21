//! Map external-player IPC observations onto Jellyfin playback reports.
//!
//! The pure policy lives in [`crate::external_player`]: it parses the IPC
//! stream and latches the single terminal event. This adapter only turns those
//! typed changes into the existing [`PlaybackReportScheduler`] inputs, so an
//! external player produces exactly the same Start/Progress/Stop reports as
//! the embedded player.

use std::time::Duration;

use jellyfin_api::JellyfinTicks;

use crate::external_player::{EndReason, ExternalProgress, IpcSample, TrackedEvent};
use crate::playback_reporting::{
    InvalidProgressCadence, PlaybackReportAction, PlaybackReportInput, PlaybackReportMetadata,
    PlaybackReportScheduler, PlaybackReportSessionId,
};

/// Report adapter for one external player session.
///
/// The scheduler owns the progress cadence and refuses a second Stop for the
/// same session, while [`ExternalProgress`] latches completion. Both layers
/// must agree before a duplicate terminal report could be emitted.
pub struct ExternalReport {
    scheduler: PlaybackReportScheduler,
    metadata: PlaybackReportMetadata,
    session: PlaybackReportSessionId,
    progress: ExternalProgress,
}

impl ExternalReport {
    /// `session_generation` must be unique per started playback, the same key
    /// the embedded player uses for its report lifecycle.
    pub fn new(
        metadata: PlaybackReportMetadata,
        session_generation: u64,
        cadence: Duration,
        initial_position: Option<i64>,
    ) -> Result<Self, InvalidProgressCadence> {
        Ok(Self {
            scheduler: PlaybackReportScheduler::new(cadence)?,
            metadata,
            session: PlaybackReportSessionId::new(session_generation),
            progress: ExternalProgress::new(initial_position),
        })
    }

    pub fn position_ticks(&self) -> Option<i64> {
        self.progress.position_ticks()
    }

    /// Whether a Start report has been emitted for this session.
    pub fn has_active_report(&self) -> bool {
        self.scheduler.active_session().is_some()
    }

    /// Apply one IPC observation. The first accepted snapshot emits Start.
    pub fn observe(&mut self, at: Duration, sample: IpcSample) -> Vec<PlaybackReportAction> {
        let events = self.progress.apply(sample);
        self.apply_events(at, events)
    }

    /// Close the session once. Returns no Stop when Start was never emitted.
    pub fn finish(&mut self, at: Duration, reason: EndReason) -> Vec<PlaybackReportAction> {
        let terminal = self.progress.finish(reason).into_iter().collect();
        self.apply_events(at, terminal)
    }

    fn apply_events(
        &mut self,
        at: Duration,
        events: Vec<TrackedEvent>,
    ) -> Vec<PlaybackReportAction> {
        let mut actions = Vec::new();
        for event in events {
            let input = match event {
                // Runtime is kept by the tracker and used for completion.
                TrackedEvent::Duration(_) => continue,
                TrackedEvent::Paused(_) => PlaybackReportInput::Snapshot {
                    session: self.session,
                    at,
                    report: self.metadata.progress_info(
                        self.progress
                            .position_ticks()
                            .map(JellyfinTicks::from_ticks),
                        Some(self.progress.paused()),
                    ),
                },
                TrackedEvent::Position { ticks, seek } => {
                    let report = self.metadata.progress_info(
                        Some(JellyfinTicks::from_ticks(ticks)),
                        Some(self.progress.paused()),
                    );
                    if seek {
                        PlaybackReportInput::Seek {
                            session: self.session,
                            at,
                            report,
                        }
                    } else {
                        PlaybackReportInput::Snapshot {
                            session: self.session,
                            at,
                            report,
                        }
                    }
                }
                TrackedEvent::Ended {
                    final_position,
                    failed,
                } => PlaybackReportInput::Stop {
                    session: self.session,
                    item_id: self.metadata.item_id.clone(),
                    final_position: final_position.map(JellyfinTicks::from_ticks),
                    failed,
                },
            };
            actions.extend(self.scheduler.apply(input));
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::{PlayMethod, PlaybackProgressInfo};

    fn metadata() -> PlaybackReportMetadata {
        PlaybackReportMetadata {
            item_id: "movie".into(),
            media_source_id: Some("source".into()),
            live_stream_id: None,
            live_tune_started_at: None,
            audio_stream_index: None,
            subtitle_stream_index: None,
            play_session_id: Some("play-session".into()),
            play_method: PlayMethod::DirectPlay,
            can_seek: Some(true),
            repeat_mode: None,
            playback_order: None,
            now_playing_queue: None,
        }
    }

    fn report(cadence: Duration) -> ExternalReport {
        ExternalReport::new(metadata(), 7, cadence, Some(0)).expect("valid cadence")
    }

    fn position(ticks: i64) -> IpcSample {
        IpcSample {
            position_ticks: Some(ticks),
            ..IpcSample::default()
        }
    }

    fn keys(actions: &[PlaybackReportAction]) -> Vec<(&'static str, Option<i64>)> {
        actions
            .iter()
            .map(|action| match action {
                PlaybackReportAction::Started(report) => {
                    ("start", report.position_ticks.map(|ticks| ticks.as_ticks()))
                }
                PlaybackReportAction::Progress(report) => (
                    "progress",
                    report.position_ticks.map(|ticks| ticks.as_ticks()),
                ),
                PlaybackReportAction::Stopped(report) => {
                    ("stop", report.position_ticks.map(|ticks| ticks.as_ticks()))
                }
            })
            .collect()
    }

    #[test]
    fn first_observation_starts_then_cadence_limits_progress() {
        let mut report = report(Duration::from_secs(10));
        assert_eq!(
            keys(&report.observe(Duration::ZERO, position(30_000_000))),
            [("start", Some(30_000_000))]
        );
        assert!(
            report
                .observe(Duration::from_secs(3), position(60_000_000))
                .is_empty()
        );
        assert_eq!(
            keys(&report.observe(Duration::from_secs(10), position(120_000_000))),
            [("progress", Some(120_000_000))]
        );
    }

    #[test]
    fn a_pause_change_reports_immediately_with_the_pause_flag() {
        let mut report = report(Duration::from_secs(10));
        report.observe(Duration::ZERO, position(0));
        let actions = report.observe(
            Duration::from_secs(1),
            IpcSample {
                paused: Some(true),
                ..IpcSample::default()
            },
        );
        assert!(matches!(
            actions.as_slice(),
            [PlaybackReportAction::Progress(progress)] if progress.is_paused == Some(true)
        ));
    }

    #[test]
    fn finish_stops_exactly_once() {
        let mut report = report(Duration::from_secs(10));
        report.observe(Duration::ZERO, position(10));
        assert_eq!(
            keys(&report.finish(Duration::from_secs(2), EndReason::Stopped)),
            [("stop", Some(10))]
        );
        assert!(
            report
                .finish(Duration::from_secs(3), EndReason::Failed)
                .is_empty()
        );
        assert!(!report.has_active_report());
    }

    #[test]
    fn near_end_observation_completes_at_the_runtime() {
        let mut report = report(Duration::from_secs(10));
        report.observe(
            Duration::ZERO,
            IpcSample {
                duration_ticks: Some(1_000),
                ..IpcSample::default()
            },
        );
        let actions = report.observe(Duration::from_secs(1), position(950));
        assert_eq!(keys(&actions).last().copied(), Some(("stop", Some(1_000))));
        assert!(
            report
                .finish(Duration::from_secs(2), EndReason::Stopped)
                .is_empty()
        );
    }

    #[test]
    fn a_seek_back_is_reported_as_seek_progress_immediately() {
        let mut report = report(Duration::from_secs(10));
        report.observe(Duration::ZERO, position(900));
        assert_eq!(
            keys(&report.observe(Duration::from_secs(1), position(100))),
            [("progress", Some(100))]
        );
    }

    #[test]
    fn no_start_means_no_stop_report() {
        let mut report = report(Duration::from_secs(10));
        assert!(report.finish(Duration::ZERO, EndReason::Stopped).is_empty());
        assert!(!report.has_active_report());
    }

    #[test]
    fn zero_cadence_is_refused() {
        assert!(ExternalReport::new(metadata(), 1, Duration::ZERO, None).is_err());
    }

    // Keep the DTO import used: the metadata builder is the only report source.
    #[test]
    fn metadata_progress_carries_the_item() {
        let progress: PlaybackProgressInfo = metadata().progress_info(None, Some(false));
        assert_eq!(progress.item_id, "movie");
    }
}
