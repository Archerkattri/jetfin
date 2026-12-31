use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kattri_client_core::epoch::Epoch;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, Id, JoinSet};

use super::{
    HomeRowKind, WorkerCommand, WorkerEvent, WorkerSink, WorkerState, execute_command, send_event,
};

pub(super) const CONTROL_CAPACITY: usize = 32;
const DISCONNECT_CAPACITY: usize = 32;
const REPORT_CAPACITY: usize = 32;
const UPDATE_CAPACITY: usize = 2;
pub(super) const READ_CAPACITY: usize = 24;
pub(super) const ARTWORK_CAPACITY: usize = 24;
pub(super) const EVENT_CAPACITY: usize = 32;
const READ_CONCURRENCY: usize = 3;
const ARTWORK_CONCURRENCY: usize = 4;
// Metadata discovery can take tens of seconds. A new launch supersedes
// the old one without delaying playback controls or session boundaries.
const STREAM_LAUNCH_KEY: usize = MEDIA_REQUESTS_READ_KEY + 1;
const XRAY_SUPPORT_KEY: usize = STREAM_LAUNCH_KEY + 1;
const XRAY_TIMELINE_KEY: usize = XRAY_SUPPORT_KEY + 1;
const AVATAR_PACK_KEY: usize = XRAY_TIMELINE_KEY + 1;
const TRANSCRIPT_KEY: usize = AVATAR_PACK_KEY + 1;
// A picker lookup and the underlying tab each have their own loading state.
const PICKER_READ_KEY: usize = TRANSCRIPT_KEY + 1;
const READ_KEYS: usize = PICKER_READ_KEY + 1;
/// One read key for every Requests list load. A newer load (or a service
/// reconfiguration) supersedes queued and running older loads.
const MEDIA_REQUESTS_READ_KEY: usize = 40;
const RELEASE_CHECK_KEY: usize = 16;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Submission never waits for HTTP, queue space or event consumption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerSubmitError {
    /// Nothing was queued. The caller must retain/retry or show the rejection.
    Busy,
    /// The worker is closing or its queue could not be accessed.
    Stopped,
}

impl std::fmt::Display for WorkerSubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "The network queue is busy. Please retry.",
            Self::Stopped => "The network worker has stopped.",
        })
    }
}

/// Closing is best effort, not an acknowledgement of server-side completion.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkerShutdownReport {
    /// Accepted ordered commands abandoned after the bounded grace period.
    pub abandoned_commands: usize,
    /// The worker thread did not exit normally.
    pub worker_panicked: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lane {
    Control,
    Report,
    Read,
    Artwork,
    Update,
}

#[derive(Clone, Copy)]
struct Ticket {
    lane: Lane,
    key: Option<usize>,
    revision: u64,
    epoch: u64,
    session_epoch: Epoch,
}

impl Ticket {
    fn is_process_read(self) -> bool {
        self.lane == Lane::Read && matches!(self.key, Some(RELEASE_CHECK_KEY | AVATAR_PACK_KEY))
    }

    fn is_background_read(self) -> bool {
        self.is_process_read() || (self.lane == Lane::Read && matches!(self.key, Some(3..=7 | 39)))
    }
}

struct Queued {
    command: WorkerCommand,
    ticket: Ticket,
    sequence: u64,
}

struct QueueState {
    controls: VecDeque<Queued>,
    reports: VecDeque<Queued>,
    reads: VecDeque<Queued>,
    artwork: VecDeque<Queued>,
    updates: VecDeque<Queued>,
    next_sequence: u64,
    active_photo_requests: HashSet<u64>,
    cancelled_photo_requests: HashSet<u64>,
    versions: [u64; READ_KEYS],
    epoch: u64,
    session_epoch: Epoch,
    closing: bool,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            controls: VecDeque::new(),
            reports: VecDeque::new(),
            reads: VecDeque::new(),
            artwork: VecDeque::new(),
            updates: VecDeque::new(),
            next_sequence: 0,
            active_photo_requests: HashSet::new(),
            cancelled_photo_requests: HashSet::new(),
            versions: [0; READ_KEYS],
            epoch: 0,
            session_epoch: Epoch::NONE,
            closing: false,
        }
    }
}

#[derive(Default)]
pub(super) struct CommandQueue {
    state: Mutex<QueueState>,
    wake: Notify,
}

impl WorkerCommand {
    fn photo_request_id(&self) -> Option<u64> {
        match self {
            Self::LoadPhotoThumbnail { request_id, .. }
            | Self::LoadPhotoFullSize { request_id, .. } => Some(*request_id),
            _ => None,
        }
    }

    fn cancellation_event(&self, in_flight: bool) -> Option<WorkerEvent> {
        let message = if in_flight {
            "Cancelled by disconnect. The in-flight server operation may already have completed."
        } else {
            "Cancelled by disconnect before execution."
        }
        .to_owned();
        match self {
            Self::Connect { request_id, .. }
            | Self::ResumeSignIn { request_id, .. }
            | Self::QuickConnectStart { request_id, .. }
            | Self::QuickConnectAuthenticate { request_id, .. } => {
                Some(WorkerEvent::ConnectionFailed {
                    request_id: Some(*request_id),
                    message,
                })
            }
            Self::LoadAccountPreferences {
                request_id, epoch, ..
            } => Some(WorkerEvent::AccountPreferencesLoaded {
                saved: false,
                request_id: *request_id,
                epoch: *epoch,
                result: Err(jellyfin_api::ErrorClass::Unexpected),
            }),
            Self::LoadMetadataManager {
                request_id, epoch, ..
            } => Some(WorkerEvent::MetadataManagerLoaded {
                request_id: *request_id,
                epoch: *epoch,
                result: Err(jellyfin_api::ErrorClass::Unexpected),
            }),
            Self::AuthorizeQuickConnect {
                request_id, epoch, ..
            } => Some(WorkerEvent::QuickConnectAuthorized {
                request_id: *request_id,
                epoch: *epoch,
                approval: Err(jellyfin_api::ErrorClass::Unexpected),
            }),
            Self::DownloadStart { item_id } => Some(WorkerEvent::DownloadStartFinished {
                item_id: item_id.clone(),
                result: Err(message),
            }),
            Self::DownloadsOpen { .. } => Some(WorkerEvent::DownloadsOpenFailed { message }),
            // Local playback is cancelled like any ordered command, but the page still
            // needs an answer so it does not wait forever for a ready event.
            Self::DownloadPlay {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::DownloadPlayFailed {
                request_id: *request_id,
                item_id: item_id.clone(),
                message,
            }),
            Self::SetPlayed {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::WatchedStateFailed {
                request_id: *request_id,
                item_id: item_id.clone(),
                message,
            }),
            Self::PlayedOfflineRecord {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::PlayedOfflineFailed {
                request_id: *request_id,
                item_id: Some(item_id.clone()),
                message,
            }),
            Self::PlayedOfflineReconcile { request_id, .. } => {
                Some(WorkerEvent::PlayedOfflineFailed {
                    request_id: *request_id,
                    item_id: None,
                    message,
                })
            }
            Self::SetFavorite {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::FavoriteStateFailed {
                request_id: *request_id,
                item_id: item_id.clone(),
                message,
            }),
            Self::PlaybackInfo { request_id, .. } => Some(WorkerEvent::PlaybackInfoFailed {
                epoch: kattri_client_core::epoch::Epoch::NONE,
                request_id: *request_id,
                error_class: jellyfin_api::ErrorClass::Unexpected,
                retry_after: None,
            }),
            Self::PreparePlayback { request_id, .. } => Some(WorkerEvent::PlaybackPrepareFailed {
                request_id: *request_id,
                message,
            }),
            Self::ReportPlayback { request_id, .. } => Some(WorkerEvent::PlaybackReportFailed {
                request_id: *request_id,
                message,
            }),
            Self::QuickConnectPoll { request_id } => Some(WorkerEvent::QuickConnectPolled {
                request_id: *request_id,
                outcome: kattri_client_core::quick_connect_poll::PollOutcome::Error,
            }),
            Self::GetTrickplayResolutions {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::TrickplayResolutionsLoaded {
                request_id: *request_id,
                item_id: item_id.clone(),
                resolutions: Vec::new(),
            }),
            Self::GetTrickplayTile {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::TrickplayTileLoaded {
                request_id: *request_id,
                item_id: item_id.clone(),
                image: None,
            }),
            Self::SearchRemoteSubtitles { request_id, .. } => {
                Some(WorkerEvent::RemoteSubtitlesLoaded {
                    request_id: *request_id,
                    result: Err(super::SubtitleRequestError::Failed),
                })
            }
            Self::ListSubtitleCultures { request_id } => {
                Some(WorkerEvent::SubtitleCulturesLoaded {
                    request_id: *request_id,
                    cultures: Vec::new(),
                })
            }
            Self::DownloadRemoteSubtitle {
                request_id,
                item_id,
                ..
            } => Some(WorkerEvent::RemoteSubtitleDownloaded {
                request_id: *request_id,
                item_id: item_id.clone(),
                result: Err(super::SubtitleRequestError::Failed),
            }),
            Self::CheckLatestRelease { request_id, .. } => {
                Some(WorkerEvent::ReleaseCheckFinished {
                    request_id: *request_id,
                    result: Err(super::release_check::ReleaseCheckError::Network),
                })
            }
            Self::FetchCharacterAvatarPack { request_id, .. } => {
                Some(WorkerEvent::CharacterAvatarPackFailed {
                    request_id: *request_id,
                    message: "Avatar download interrupted. Try syncing again.".to_owned(),
                })
            }
            Self::InstallRelease {
                request_id,
                version,
                ..
            } => Some(WorkerEvent::ReleaseInstallFinished {
                request_id: *request_id,
                version: version.clone(),
                result: Err(super::release_check::ReleaseInstallError::Network),
            }),
            // These are local idempotent barriers; disconnect also clears their secret.
            Self::QuickConnectCancel { .. } | Self::Disconnect { .. } | Self::Shutdown => None,
            _ => None,
        }
    }

    fn read_key(&self) -> Option<usize> {
        use super::HomeCatalogKind;
        match self {
            Self::StartExternalStream { .. } | Self::StartTorrentStream { .. } => {
                Some(STREAM_LAUNCH_KEY)
            }
            Self::CheckLatestRelease { .. } => Some(RELEASE_CHECK_KEY),
            Self::FetchCharacterAvatarPack { .. } => Some(AVATAR_PACK_KEY),
            Self::CheckServer { .. } => Some(0),
            Self::FetchItems { .. } => Some(1),
            // A tab load and a catalog page are the same navigation read: a newer one supersedes
            // a queued request and Back/disconnect cancels both.
            Self::ListLibrarySuggestions { .. } | Self::ListUpcomingEpisodes { .. } => Some(1),
            Self::GetItem { .. } => Some(2),
            Self::LoadHomeRow { row, .. } => Some(home_row_read_key(*row)),
            Self::LoadHomeCatalog { kind, .. } => Some(match kind {
                HomeCatalogKind::Libraries => 6,
                HomeCatalogKind::Collections => 7,
            }),
            Self::ListSeasons { .. } => Some(8),
            Self::ListEpisodes { .. } => Some(9),
            Self::ListSimilar { .. } => Some(10),
            Self::ListPersonItems { .. } => Some(11),
            Self::CheckQuickConnect { .. } => Some(12),
            Self::GetTrickplayResolutions { .. } => Some(13),
            Self::SearchRemoteSubtitles { .. } => Some(14),
            Self::ListSubtitleCultures { .. } => Some(15),
            Self::ThemeMedia { .. } => Some(17),
            Self::GetAdjacentEpisodes { .. } => Some(18),
            Self::ListSeasonSiblings { .. } => Some(19),
            Self::ListExtras { .. } => Some(20),
            Self::GetLyrics { .. } => Some(21),
            Self::CheckXRaySupport { .. } => Some(XRAY_SUPPORT_KEY),
            Self::LoadXRayTimeline { .. } => Some(XRAY_TIMELINE_KEY),
            Self::ReadTranscript { .. } => Some(TRANSCRIPT_KEY),
            Self::ListMediaSegments { .. } => Some(22),
            Self::GetSeriesNextUp { .. } => Some(23),
            Self::ListGenres { .. } => Some(24),
            Self::ListMusicAlbumTracks { .. } => Some(25),
            Self::ListPlaylistItems { .. } => Some(26),
            Self::ListUserPlaylists { .. } => Some(27),
            Self::ListMenuCollections { .. } => Some(28),
            Self::LoadPlaylistCandidates { .. } => Some(29),
            Self::LoadLiveTvChannels { .. } => Some(30),
            Self::SearchLiveTvChannels { .. } => Some(31),
            Self::LoadLiveTvPrograms { .. } => Some(32),
            Self::LoadRecordings { .. } => Some(33),
            Self::RestoreQueueItems { .. } => Some(34),
            Self::ShuffleSeries { .. } => Some(35),
            Self::LoadDashboard { .. } => Some(36),
            Self::LoadAdminUsers { .. } => Some(37),
            Self::LoadMetadataManager { .. } => Some(38),
            Self::MediaRequests { command } if command.is_read() => {
                Some(if command.tab().is_some() {
                    MEDIA_REQUESTS_READ_KEY
                } else {
                    PICKER_READ_KEY
                })
            }
            _ => None,
        }
    }

    fn lane(&self) -> Lane {
        match self {
            Self::GetPersonArtwork { .. }
            | Self::GetChapterArtwork { .. }
            | Self::GetPrimaryArtwork { .. }
            | Self::LoadPhotoThumbnail { .. }
            | Self::LoadPhotoFullSize { .. }
            | Self::GetBackdropArtwork { .. }
            | Self::GetLogoArtwork { .. }
            | Self::LoadCustomBackdrop { .. }
            | Self::GetLiveTvLogo { .. }
            | Self::MetadataThumbnail { .. }
            | Self::GetTrickplayTile { .. } => Lane::Artwork,

            // A linked read holds no shared session state and is cancellable
            // like any other read, but it has no single read key: several
            // servers can be in flight for one catalog page.
            Self::LinkedRead { .. } => Lane::Read,
            Self::ReportPlayback { .. } | Self::PlayedOfflineReconcile { .. } => Lane::Report,
            Self::ApplyUpdate { .. }
            | Self::RollbackUpdate { .. }
            | Self::InstallRelease { .. }
            | Self::ReconcileUpdate { .. }
            | Self::MarkUpdateHealthy { .. } => Lane::Update,
            Self::ConfigureMediaRequests { .. } | Self::ConfigureStreamAddon { .. } => {
                Lane::Control
            }
            // Requests list loads share the cancellable read lane; requests
            // mutations stay ordered on the control lane.
            Self::MediaRequests { command } if command.is_read() => Lane::Read,
            Self::LoadExternalArtwork { .. } => Lane::Artwork,
            command if command.read_key().is_some() => Lane::Read,
            _ => Lane::Control,
        }
    }

    pub(super) fn is_boundary(&self) -> bool {
        matches!(
            self,
            Self::Connect { .. }
                | Self::ResumeSignIn { .. }
                | Self::Disconnect { .. }
                | Self::QuickConnectStart { .. }
                | Self::QuickConnectAuthenticate { .. }
                | Self::QuickConnectCancel { .. }
        )
    }
}

impl CommandQueue {
    pub(super) fn send(&self, command: WorkerCommand) -> Result<(), WorkerSubmitError> {
        if matches!(command, WorkerCommand::Shutdown) {
            self.shutdown();
            return Ok(());
        }
        let mut state = self.state.lock().map_err(|_| WorkerSubmitError::Stopped)?;
        if state.closing {
            return Err(WorkerSubmitError::Stopped);
        }
        // Replacing the service clients makes every older Requests read
        // obsolete, including one already running.
        if matches!(&command, WorkerCommand::ConfigureMediaRequests { .. }) {
            Self::invalidate_media_request_reads(&mut state);
        }
        let lane = command.lane();
        let key = command.read_key();
        match lane {
            Lane::Control => {
                if let WorkerCommand::Disconnect { forget_saved } = &command {
                    // Idempotent consecutive barriers share one slot. Never evict a
                    // preceding mutation, authentication or playback command.
                    if let Some(Queued {
                        command:
                            WorkerCommand::Disconnect {
                                forget_saved: pending_forget,
                            },
                        ..
                    }) = state.controls.back_mut()
                    {
                        *pending_forget |= *forget_saved;
                        return Ok(());
                    }
                    if state.controls.len() >= CONTROL_CAPACITY + DISCONNECT_CAPACITY {
                        return Err(WorkerSubmitError::Busy);
                    }
                } else if state.controls.len() >= CONTROL_CAPACITY + DISCONNECT_CAPACITY
                    || state
                        .controls
                        .iter()
                        .filter(|entry| !matches!(entry.command, WorkerCommand::Disconnect { .. }))
                        .count()
                        >= CONTROL_CAPACITY
                {
                    return Err(WorkerSubmitError::Busy);
                }
            }
            Lane::Report => {
                if state.reports.len() >= REPORT_CAPACITY {
                    return Err(WorkerSubmitError::Busy);
                }
            }
            Lane::Read => {
                if state.reads.len() >= READ_CAPACITY
                    && !state.reads.iter().any(|entry| entry.ticket.key == key)
                {
                    return Err(WorkerSubmitError::Busy);
                }
            }
            Lane::Artwork if state.artwork.len() >= ARTWORK_CAPACITY => {
                return Err(WorkerSubmitError::Busy);
            }
            Lane::Artwork => {}
            Lane::Update if state.updates.len() >= UPDATE_CAPACITY => {
                return Err(WorkerSubmitError::Busy);
            }
            Lane::Update => {}
        }
        if command.is_boundary() {
            state.session_epoch = state.session_epoch.next();
            Self::invalidate_reads(&mut state);
        }
        let revision = if let Some(key) = key {
            state.versions[key] = state.versions[key].wrapping_add(1);
            state.reads.retain(|entry| entry.ticket.key != Some(key));
            state.versions[key]
        } else {
            0
        };
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.wrapping_add(1);
        let queued = Queued {
            command,
            ticket: Ticket {
                lane,
                key,
                revision,
                epoch: state.epoch,
                session_epoch: state.session_epoch,
            },
            sequence,
        };
        match lane {
            Lane::Control => state.controls.push_back(queued),
            Lane::Report => state.reports.push_back(queued),
            Lane::Read => state.reads.push_back(queued),
            Lane::Artwork => state.artwork.push_back(queued),
            Lane::Update => state.updates.push_back(queued),
        }
        drop(state);
        self.wake.notify_one();
        Ok(())
    }

    /// Drains queued work for tests that assert which request the UI issued. The production
    /// worker loop is the only consumer of the queue otherwise.
    #[cfg(test)]
    pub(super) fn take_commands_for_test(&self) -> Vec<WorkerCommand> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        let mut commands = Vec::new();
        commands.extend(state.controls.drain(..).map(|queued| queued.command));
        commands.extend(state.reports.drain(..).map(|queued| queued.command));
        commands.extend(state.reads.drain(..).map(|queued| queued.command));
        commands.extend(state.artwork.drain(..).map(|queued| queued.command));
        commands.extend(state.updates.drain(..).map(|queued| queued.command));
        commands
    }

    fn invalidate_reads(state: &mut QueueState) {
        state.epoch = state.epoch.wrapping_add(1);
        state.reads.retain(|entry| entry.ticket.is_process_read());
        state.artwork.clear();
    }

    fn invalidate_media_request_reads(state: &mut QueueState) {
        let keys = [MEDIA_REQUESTS_READ_KEY, PICKER_READ_KEY];
        for key in keys {
            state.versions[key] = state.versions[key].wrapping_add(1);
        }
        state
            .reads
            .retain(|entry| entry.ticket.key.is_none_or(|key| !keys.contains(&key)));
    }

    /// Call only when the UI invalidates the corresponding read/loading state.
    pub(super) fn cancel_reads(&self) {
        if let Ok(mut state) = self.state.lock() {
            Self::invalidate_reads(&mut state);
        }
        self.wake.notify_one();
    }

    pub(super) fn cancel_navigation_reads(&self) {
        const NAVIGATION: [usize; 14] = [1, 2, 8, 9, 10, 11, 19, 20, 21, 22, 23, 24, 25, 26];
        if let Ok(mut state) = self.state.lock() {
            for key in NAVIGATION {
                state.versions[key] = state.versions[key].wrapping_add(1);
            }
            state
                .reads
                .retain(|entry| entry.ticket.key.is_none_or(|k| !NAVIGATION.contains(&k)));
        }
        self.wake.notify_one();
    }

    pub(super) fn cancel_home_rows(&self, rows: &[HomeRowKind]) {
        let keys: HashSet<_> = rows.iter().copied().map(home_row_read_key).collect();
        if keys.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            for key in &keys {
                state.versions[*key] = state.versions[*key].wrapping_add(1);
            }
            state
                .reads
                .retain(|entry| entry.ticket.key.is_none_or(|key| !keys.contains(&key)));
        }
        self.wake.notify_one();
    }

    /// Remove queued photo jobs and signal active matching jobs for abort. Only
    /// active IDs are retained, so cancellation bookkeeping is bounded by the
    /// artwork concurrency limit; unrelated work is never selected by this path.
    pub(super) fn cancel_photo_image_requests(
        &self,
        request_ids: Vec<u64>,
    ) -> Result<(), WorkerSubmitError> {
        let mut state = self.state.lock().map_err(|_| WorkerSubmitError::Stopped)?;
        let request_ids: HashSet<u64> = request_ids.into_iter().collect();
        state.artwork.retain(|entry| {
            entry
                .command
                .photo_request_id()
                .is_none_or(|request_id| !request_ids.contains(&request_id))
        });
        let active_matches: Vec<_> = request_ids
            .into_iter()
            .filter(|request_id| state.active_photo_requests.contains(request_id))
            .collect();
        state.cancelled_photo_requests.extend(active_matches);
        drop(state);
        self.wake.notify_one();
        Ok(())
    }

    fn take_photo_cancellations(&self) -> HashSet<u64> {
        self.state.lock().map_or_else(
            |_| HashSet::new(),
            |mut state| std::mem::take(&mut state.cancelled_photo_requests),
        )
    }

    fn finish_photo_request(&self, request_id: Option<u64>) {
        if let Some(request_id) = request_id
            && let Ok(mut state) = self.state.lock()
        {
            state.active_photo_requests.remove(&request_id);
            state.cancelled_photo_requests.remove(&request_id);
        }
    }

    pub(super) fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closing = true;
            Self::invalidate_reads(&mut state);
            state.reads.clear();
        }
        self.wake.notify_one();
    }

    pub(super) fn current_session(&self, epoch: Epoch) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| !state.closing && epoch.is_current_for(state.session_epoch))
    }

    fn current(&self, ticket: Ticket) -> bool {
        self.state.lock().is_ok_and(|state| {
            !state.closing
                && (ticket.is_process_read() || ticket.epoch == state.epoch)
                && ticket
                    .key
                    .is_none_or(|key| ticket.revision == state.versions[key])
        })
    }

    fn closing(&self) -> bool {
        self.state.lock().map_or(true, |state| state.closing)
    }

    fn pop(&self, lane: Lane) -> Option<Queued> {
        let mut state = self.state.lock().ok()?;
        let queued = match lane {
            Lane::Control => state.controls.pop_front(),
            Lane::Report => state.reports.pop_front(),
            Lane::Read => state.reads.pop_front(),
            Lane::Artwork => state.artwork.pop_front(),
            Lane::Update => state.updates.pop_front(),
        };
        if let Some(request_id) = queued
            .as_ref()
            .and_then(|entry| entry.command.photo_request_id())
        {
            state.active_photo_requests.insert(request_id);
        }
        queued
    }

    fn pop_read(&self, allow_background: bool, prefer_background: bool) -> Option<Queued> {
        let mut state = self.state.lock().ok()?;
        let background = |entry: &Queued| entry.ticket.is_background_read();
        let preferred = prefer_background
            .then(|| state.reads.iter().position(background))
            .flatten();
        let position = preferred.or_else(|| {
            state
                .reads
                .iter()
                .position(|entry| allow_background || !background(entry))
        })?;
        state.reads.remove(position)
    }

    fn has_foreground_read(&self) -> bool {
        self.state.lock().is_ok_and(|state| {
            state
                .reads
                .iter()
                .any(|entry| !entry.ticket.is_background_read())
        })
    }

    fn boundary_pending(&self) -> bool {
        self.state.lock().map_or(true, |state| {
            state
                .controls
                .iter()
                .any(|entry| entry.command.is_boundary())
        })
    }

    fn control_len(&self) -> usize {
        self.state.lock().map_or(0, |state| state.controls.len())
    }

    fn report_len(&self) -> usize {
        self.state.lock().map_or(0, |state| state.reports.len())
    }

    fn update_len(&self) -> usize {
        self.state.lock().map_or(0, |state| state.updates.len())
    }

    fn control_ready(&self, active_report_sequence: Option<u64>) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| match state.controls.front() {
                Some(front) if front.command.is_boundary() => {
                    !state
                        .reports
                        .iter()
                        .any(|entry| entry.sequence < front.sequence)
                        && active_report_sequence.is_none_or(|sequence| sequence > front.sequence)
                }
                _ => true,
            })
    }

    fn pop_report(&self, active_boundary: bool) -> Option<Queued> {
        if active_boundary {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        let front_sequence = state.reports.front()?.sequence;
        let boundary_sequence = state
            .controls
            .iter()
            .find(|entry| entry.command.is_boundary())
            .map(|entry| entry.sequence);
        if boundary_sequence.is_some_and(|boundary| front_sequence > boundary) {
            return None;
        }
        state.reports.pop_front()
    }

    fn take_disconnect(&self) -> Option<(bool, Vec<Queued>)> {
        let mut state = self.state.lock().ok()?;
        let position = state
            .controls
            .iter()
            .position(|entry| matches!(entry.command, WorkerCommand::Disconnect { .. }))?;
        let disconnect_sequence = state.controls.get(position)?.sequence;
        let mut cancelled: Vec<Queued> = state.controls.drain(..position).collect();
        let mut remaining_reports = VecDeque::new();
        while let Some(entry) = state.reports.pop_front() {
            if entry.sequence < disconnect_sequence {
                cancelled.push(entry);
            } else {
                remaining_reports.push_back(entry);
            }
        }
        state.reports = remaining_reports;
        let WorkerCommand::Disconnect { forget_saved } = state.controls.pop_front()?.command else {
            return None;
        };
        Some((forget_saved, cancelled))
    }

    #[cfg(test)]
    pub(super) fn recv(&self) -> Result<WorkerCommand, ()> {
        self.pop(Lane::Control)
            .or_else(|| self.pop(Lane::Report))
            .or_else(|| self.pop(Lane::Read))
            .or_else(|| self.pop(Lane::Artwork))
            .or_else(|| self.pop(Lane::Update))
            .map(|entry| entry.command)
            .ok_or(())
    }
}

fn home_row_read_key(row: HomeRowKind) -> usize {
    match row {
        HomeRowKind::ContinueWatching => 3,
        HomeRowKind::NextUp => 4,
        HomeRowKind::LatestMovies => 5,
        HomeRowKind::LatestShows => 39,
    }
}

struct Active {
    ticket: Ticket,
    sequence: u64,
    abort: AbortHandle,
    boundary: bool,
    invalidation: u64,
    cancellation: Option<WorkerEvent>,
    disconnected: bool,
    photo_request_id: Option<u64>,
}

struct Completed {
    state: WorkerState,
    reauthentication: bool,
}

pub(super) async fn run(
    queue: Arc<CommandQueue>,
    events: WorkerSink,
    device_id: String,
) -> WorkerShutdownReport {
    run_with_grace(queue, events, device_id, SHUTDOWN_GRACE).await
}

async fn run_with_grace(
    queue: Arc<CommandQueue>,
    events: WorkerSink,
    device_id: String,
    grace: Duration,
) -> WorkerShutdownReport {
    let mut state = WorkerState::default();
    let mut read_state = state.read_snapshot();
    let mut jobs = JoinSet::new();
    let mut active: HashMap<Id, Active> = HashMap::new();
    let mut closing_at = None;
    let mut invalidation = 0u64;
    loop {
        // Register before looking at the queues: enqueue/complete cannot lose a wake.
        let notified = queue.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if queue.closing() && closing_at.is_none() {
            closing_at = Some(tokio::time::Instant::now() + grace);
            events.cancel_subtitle_tasks();
        }
        if let Some((forget_saved, cancelled)) = queue.take_disconnect() {
            // A local sign-out is an explicit cancellation boundary, not queue
            // pressure. Acknowledge every affected ordered HTTP operation.
            invalidation = invalidation.wrapping_add(1);
            events.cancel_subtitle_tasks();
            state.clear_authentication(forget_saved);
            read_state.clear_authentication(forget_saved);
            for job in active.values_mut().filter(|job| {
                !job.ticket.is_process_read()
                    && job.ticket.lane != Lane::Update
                    && !job.abort.is_finished()
            }) {
                job.abort.abort();
                job.disconnected = true;
                if let Some(event) = job.cancellation.take() {
                    send_event(&events, &events.ctx, event).await;
                }
            }
            for entry in cancelled {
                if let Some(event) = entry.command.cancellation_event(false) {
                    send_event(&events, &events.ctx, event).await;
                }
            }
        }
        for request_id in queue.take_photo_cancellations() {
            for job in active
                .values()
                .filter(|job| job.photo_request_id == Some(request_id))
            {
                job.abort.abort();
            }
        }
        for job in active.values() {
            if matches!(job.ticket.lane, Lane::Read | Lane::Artwork) && !queue.current(job.ticket) {
                job.abort.abort();
            }
        }
        let active_boundary = active.values().any(|job| job.boundary);
        if !active.values().any(|job| job.ticket.lane == Lane::Report)
            && let Some(queued) = queue.pop_report(active_boundary)
        {
            let cancellation = queued.command.cancellation_event(true);
            let mut command_state = read_state.read_snapshot();
            let sink = events.for_request(queued.ticket.session_epoch);
            let device = device_id.clone();
            let abort = jobs.spawn(async move {
                let authenticated = command_state.session.is_some();
                execute_command(queued.command, &mut command_state, &sink, &device).await;
                let reauthentication = authenticated
                    && (command_state.session.is_none() || sink.authentication_expired());
                Completed {
                    state: command_state,
                    reauthentication,
                }
            });
            active.insert(
                abort.id(),
                Active {
                    ticket: queued.ticket,
                    sequence: queued.sequence,
                    abort,
                    boundary: false,
                    invalidation,
                    cancellation,
                    disconnected: false,
                    photo_request_id: None,
                },
            );
        }
        if !active.values().any(|job| job.ticket.lane == Lane::Update)
            && let Some(queued) = queue.pop(Lane::Update)
        {
            let cancellation = queued.command.cancellation_event(true);
            let mut command_state = read_state.read_snapshot();
            let sink = events.for_request(queued.ticket.session_epoch);
            let device = device_id.clone();
            let abort = jobs.spawn(async move {
                execute_command(queued.command, &mut command_state, &sink, &device).await;
                Completed {
                    state: command_state,
                    reauthentication: false,
                }
            });
            active.insert(
                abort.id(),
                Active {
                    ticket: queued.ticket,
                    sequence: queued.sequence,
                    abort,
                    boundary: false,
                    invalidation,
                    cancellation,
                    disconnected: false,
                    photo_request_id: None,
                },
            );
        }
        let active_report_sequence = active
            .values()
            .find(|job| job.ticket.lane == Lane::Report)
            .map(|job| job.sequence);
        if !active.values().any(|job| job.ticket.lane == Lane::Control)
            && queue.control_ready(active_report_sequence)
            && let Some(queued) = queue.pop(Lane::Control)
        {
            let boundary = queued.command.is_boundary();
            let cancellation = queued.command.cancellation_event(true);
            let photo_request_id = queued.command.photo_request_id();
            let mut command_state = std::mem::take(&mut state);
            // A disconnect can arrive while the ordered task is awaiting I/O.
            state.downloads.clone_from(&command_state.downloads);
            state.saved_sign_in.clone_from(&command_state.saved_sign_in);
            let sink = events.for_request(queued.ticket.session_epoch);
            let device = device_id.clone();
            let abort = jobs.spawn(async move {
                let authenticated = command_state.session.is_some();
                execute_command(queued.command, &mut command_state, &sink, &device).await;
                let reauthentication = authenticated
                    && (command_state.session.is_none() || sink.authentication_expired())
                    && !boundary;
                Completed {
                    state: command_state,
                    reauthentication,
                }
            });
            active.insert(
                abort.id(),
                Active {
                    ticket: queued.ticket,
                    sequence: queued.sequence,
                    abort,
                    boundary,
                    invalidation,
                    cancellation,
                    disconnected: false,
                    photo_request_id,
                },
            );
        }
        let boundary = queue.boundary_pending() || active.values().any(|job| job.boundary);
        if closing_at.is_none() && !boundary {
            for (lane, limit) in [
                (Lane::Read, READ_CONCURRENCY),
                (Lane::Artwork, ARTWORK_CONCURRENCY),
            ] {
                let count = active
                    .values()
                    .filter(|job| job.ticket.lane == lane)
                    .count();
                for _ in count..limit {
                    let background_count = active
                        .values()
                        .filter(|job| job.ticket.is_background_read())
                        .count();
                    let queued = if lane == Lane::Read {
                        let active_reads = active
                            .values()
                            .filter(|job| job.ticket.lane == Lane::Read)
                            .count();
                        let has_foreground = queue.has_foreground_read();
                        queue.pop_read(
                            background_count == 0 && !has_foreground,
                            active_reads >= 2 && background_count == 0,
                        )
                    } else {
                        queue.pop(lane)
                    };
                    let Some(queued) = queued else { break };
                    let photo_request_id = queued.command.photo_request_id();
                    let mut command_state = read_state.read_snapshot();
                    let sink = events.for_request(queued.ticket.session_epoch);
                    let device = device_id.clone();
                    let abort = jobs.spawn(async move {
                        let authenticated = command_state.session.is_some();
                        execute_command(queued.command, &mut command_state, &sink, &device).await;
                        let reauthentication = authenticated
                            && (command_state.session.is_none() || sink.authentication_expired());
                        Completed {
                            state: command_state,
                            reauthentication,
                        }
                    });
                    active.insert(
                        abort.id(),
                        Active {
                            ticket: queued.ticket,
                            sequence: queued.sequence,
                            abort,
                            boundary: false,
                            invalidation,
                            cancellation: None,
                            disconnected: false,
                            photo_request_id,
                        },
                    );
                }
            }
        }
        if closing_at.is_some()
            && active.is_empty()
            && queue.control_len() == 0
            && queue.report_len() == 0
            && queue.update_len() == 0
        {
            return WorkerShutdownReport::default();
        }
        let deadline =
            closing_at.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86400));
        tokio::select! {
            _ = &mut notified => {},
            result = jobs.join_next_with_id(), if !active.is_empty() => {
                match result {
                    Some(Ok((id, completed))) => if let Some(job) = active.remove(&id) {
                        queue.finish_photo_request(job.photo_request_id);
                        let current = !job.disconnected
                            && (matches!(job.ticket.lane, Lane::Control | Lane::Update)
                                || queue.current(job.ticket));
                        if completed.reauthentication && current && queue.current_session(job.ticket.session_epoch) {
                            invalidation = invalidation.wrapping_add(1);
                            queue.cancel_reads();
                            state.clear_authentication(true);
                            read_state.clear_authentication(true);
                        }
                        if job.ticket.lane == Lane::Control && !job.disconnected {
                            state = completed.state;
                            if job.invalidation != invalidation { state.clear_authentication(true); }
                            read_state = state.read_snapshot();
                        }
                    },
                    Some(Err(error)) => {
                        let job = active.remove(&error.id());
                        queue.finish_photo_request(job.as_ref().and_then(|job| job.photo_request_id));
                        if !error.is_cancelled() {
                            queue.shutdown();
                            let abandoned = queue.control_len()
                                + queue.report_len()
                                + queue.update_len()
                                + active
                                    .values()
                                    .filter(|job| {
                                        matches!(
                                            job.ticket.lane,
                                            Lane::Control | Lane::Report | Lane::Update
                                        )
                                    })
                                    .count()
                                + usize::from(job.is_some_and(|job| {
                                    matches!(job.ticket.lane, Lane::Control | Lane::Report | Lane::Update)
                                }));
                            jobs.abort_all();
                            return WorkerShutdownReport { abandoned_commands: abandoned, worker_panicked: true };
                        }
                    }
                    None => {}
                }
            },
            _ = tokio::time::sleep_until(deadline), if closing_at.is_some() => {
                let abandoned_commands = queue.control_len()
                    + queue.report_len()
                    + queue.update_len()
                    + active
                        .values()
                        .filter(|job| matches!(job.ticket.lane, Lane::Control | Lane::Report | Lane::Update))
                        .count();
                jobs.abort_all();
                while jobs.join_next().await.is_some() {}
                return WorkerShutdownReport { abandoned_commands, worker_panicked: false };
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod photo_cancellation_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use tokio::sync::mpsc as tokio_mpsc;

    fn photo(request_id: u64) -> WorkerCommand {
        WorkerCommand::LoadPhotoThumbnail {
            request_id,
            item_id: format!("photo-{request_id}"),
            image_tag: None,
            photo_index: request_id as usize,
            visible: true,
        }
    }

    #[test]
    fn disconnect_keeps_its_policy_and_advances_session_scope() {
        let queue = CommandQueue::default();
        assert!(queue.current_session(Epoch::NONE));
        queue
            .send(WorkerCommand::Disconnect {
                forget_saved: false,
            })
            .unwrap();
        assert!(!queue.current_session(Epoch::NONE));
        assert!(!queue.take_disconnect().unwrap().0);

        queue
            .send(WorkerCommand::Disconnect {
                forget_saved: false,
            })
            .unwrap();
        queue
            .send(WorkerCommand::Disconnect { forget_saved: true })
            .unwrap();
        assert!(queue.take_disconnect().unwrap().0);
    }

    #[test]
    fn only_latest_stream_launch_survives_without_blocking_controls() {
        for pattern in 0..16 {
            let queue = CommandQueue::default();
            let mut previous = None;
            for generation in 0..4 {
                let command = if pattern & (1 << generation) == 0 {
                    WorkerCommand::StartExternalStream {
                        generation,
                        title: String::new(),
                        url: Default::default(),
                        headers: Vec::new(),
                    }
                } else {
                    WorkerCommand::StartTorrentStream {
                        generation,
                        title: String::new(),
                        magnet_or_hash: Default::default(),
                        file_idx: None,
                    }
                };
                queue.send(command).unwrap();
                assert!(queue.pop(Lane::Control).is_none());
                if let Some(ticket) = previous {
                    assert!(!queue.current(ticket));
                }
                let queued = queue.pop(Lane::Read).unwrap();
                assert!(queue.current(queued.ticket));
                previous = Some(queued.ticket);
            }
            queue.cancel_reads();
            assert!(!queue.current(previous.unwrap()));
        }
    }

    #[test]
    fn avatar_sync_never_queues_behind_playback_controls_or_outlives_a_newer_pack() {
        let queue = CommandQueue::default();
        let mut previous = None;
        for request_id in 0..100 {
            let sync = WorkerCommand::FetchCharacterAvatarPack {
                request_id,
                pack: ["dp", "nf"][request_id as usize % 2].into(),
            };
            queue.send(sync).unwrap();
            assert_eq!(queue.control_len(), 0);
            if let Some(ticket) = previous {
                assert!(!queue.current(ticket));
            }
            if request_id % 2 == 1 {
                assert!(queue.pop_read(false, false).is_none());
                let job = queue.pop_read(true, false).unwrap();
                assert!(
                    matches!(job.command, WorkerCommand::FetchCharacterAvatarPack { request_id: n, .. } if n == request_id)
                );
                assert!(queue.pop_read(true, false).is_none());
                queue.cancel_navigation_reads();
                assert!(queue.current(job.ticket));
                previous = Some(job.ticket);
            }
        }
    }

    #[test]
    fn release_check_survives_session_boundary_and_home_rows_stay_background() {
        let queue = CommandQueue::default();
        queue
            .send(WorkerCommand::CheckLatestRelease {
                request_id: 1,
                channel: kattri_settings::UpdateChannel::Stable,
            })
            .unwrap();
        queue
            .send(WorkerCommand::Disconnect {
                forget_saved: false,
            })
            .unwrap();
        let check = queue.pop(Lane::Read).expect("process check");
        assert!(queue.current(check.ticket));

        let mut keys = HashSet::from([
            MEDIA_REQUESTS_READ_KEY,
            PICKER_READ_KEY,
            RELEASE_CHECK_KEY,
            STREAM_LAUNCH_KEY,
            AVATAR_PACK_KEY,
            XRAY_SUPPORT_KEY,
            XRAY_TIMELINE_KEY,
        ]);
        assert_eq!(
            keys.len(),
            7,
            "independent reads must not cancel one another"
        );
        for kind in [
            super::super::HomeCatalogKind::Libraries,
            super::super::HomeCatalogKind::Collections,
        ] {
            let command = WorkerCommand::LoadHomeCatalog {
                request_id: 1,
                epoch: Epoch::NONE,
                kind,
            };
            assert!(keys.insert(command.read_key().unwrap()));
        }
        for row in HomeRowKind::ALL {
            let key = home_row_read_key(row);
            assert!(
                key < READ_KEYS && keys.insert(key),
                "colliding home key {key}"
            );
            let ticket = Ticket {
                lane: Lane::Read,
                key: Some(home_row_read_key(row)),
                revision: 0,
                epoch: 0,
                session_epoch: Epoch::NONE,
            };
            assert!(ticket.is_background_read());
        }
    }

    #[test]
    fn release_checks_are_coalesced_reads_and_cancellation_finishes_request() {
        let queue = CommandQueue::default();
        queue
            .send(WorkerCommand::CheckLatestRelease {
                request_id: 1,
                channel: kattri_settings::UpdateChannel::Stable,
            })
            .expect("queue first release check");
        queue
            .send(WorkerCommand::CheckLatestRelease {
                request_id: 2,
                channel: kattri_settings::UpdateChannel::Nightly,
            })
            .expect("queue newer release check");
        let commands = queue.take_commands_for_test();
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands.first(),
            Some(WorkerCommand::CheckLatestRelease {
                request_id: 2,
                channel: kattri_settings::UpdateChannel::Nightly,
            })
        ));
        let cancelled = WorkerCommand::CheckLatestRelease {
            request_id: 3,
            channel: kattri_settings::UpdateChannel::Stable,
        }
        .cancellation_event(false);
        assert!(matches!(
            cancelled,
            Some(WorkerEvent::ReleaseCheckFinished { request_id: 3, .. })
        ));
    }

    #[test]
    fn queued_photo_cancellation_removes_only_matching_photo_jobs() {
        let queue = CommandQueue::default();
        queue.send(photo(10)).expect("queue photo");
        queue.send(photo(11)).expect("queue second photo");
        queue
            .send(WorkerCommand::GetPrimaryArtwork {
                request_id: 12,
                item_id: "poster".into(),
                image_tag: None,
            })
            .expect("queue unrelated artwork");
        queue
            .send(WorkerCommand::GetItem {
                request_id: 13,
                epoch: kattri_client_core::epoch::Epoch::NONE,
                item_id: "metadata".into(),
            })
            .expect("queue unrelated API read");

        queue
            .cancel_photo_image_requests(vec![10])
            .expect("cancel matching queued photo");

        let state = queue.state.lock().expect("queue lock");
        assert_eq!(state.artwork.len(), 2);
        assert!(!state.artwork.iter().any(|entry| {
            matches!(
                entry.command,
                WorkerCommand::LoadPhotoThumbnail { request_id: 10, .. }
            )
        }));
        assert!(state.artwork.iter().any(|entry| {
            matches!(
                entry.command,
                WorkerCommand::LoadPhotoThumbnail { request_id: 11, .. }
            )
        }));
        assert!(state.artwork.iter().any(|entry| {
            matches!(
                entry.command,
                WorkerCommand::GetPrimaryArtwork { request_id: 12, .. }
            )
        }));
        assert_eq!(state.reads.len(), 1);
        assert!(state.cancelled_photo_requests.is_empty());
    }

    #[test]
    fn active_photo_cancellation_targets_only_matching_photo_request() {
        let queue = CommandQueue::default();
        queue.send(photo(20)).expect("queue first photo");
        queue.send(photo(21)).expect("queue second photo");
        queue
            .send(WorkerCommand::GetPrimaryArtwork {
                request_id: 22,
                item_id: "poster".into(),
                image_tag: None,
            })
            .expect("queue unrelated artwork");

        let first = queue.pop(Lane::Artwork).expect("start first photo");
        let second = queue.pop(Lane::Artwork).expect("start second photo");
        let unrelated = queue.pop(Lane::Artwork).expect("start artwork");
        assert_eq!(first.command.photo_request_id(), Some(20));
        assert_eq!(second.command.photo_request_id(), Some(21));
        assert_eq!(unrelated.command.photo_request_id(), None);

        queue
            .cancel_photo_image_requests(vec![20, 22, 999])
            .expect("cancel matching active photo");

        assert_eq!(queue.take_photo_cancellations(), HashSet::from([20]));
        assert!(queue.take_photo_cancellations().is_empty());
        let state = queue.state.lock().expect("queue lock");
        assert_eq!(state.active_photo_requests, HashSet::from([20, 21]));
        assert!(state.cancelled_photo_requests.is_empty());
    }

    #[test]
    fn subtitle_and_trickplay_reads_are_invalidated_and_download_disconnect_is_reported() {
        let queue = CommandQueue::default();
        queue
            .send(WorkerCommand::SearchRemoteSubtitles {
                request_id: 30,
                item_id: "video".into(),
                language: "eng".into(),
            })
            .expect("queue subtitle search");
        let active_search = queue.pop(Lane::Read).expect("start subtitle search");
        queue
            .send(WorkerCommand::SearchRemoteSubtitles {
                request_id: 31,
                item_id: "video".into(),
                language: "fra".into(),
            })
            .expect("queue newer subtitle search");
        assert!(!queue.current(active_search.ticket));

        let cancelled = WorkerCommand::DownloadRemoteSubtitle {
            request_id: 32,
            item_id: "video".into(),
            subtitle_id: "mock-eng-1".into(),
            for_player: true,
        }
        .cancellation_event(true);
        assert!(matches!(
            cancelled,
            Some(WorkerEvent::RemoteSubtitleDownloaded {
                request_id: 32,
                item_id,
                result: Err(super::super::SubtitleRequestError::Failed),
            }) if item_id == "video"
        ));

        let mut tile = WorkerCommand::GetTrickplayTile {
            request_id: 33,
            item_id: "video".into(),
            media_source_id: None,
            width: 64,
            sheet: 0,
        };
        assert_eq!(tile.lane(), Lane::Artwork);
        queue.send(tile).expect("queue trickplay tile");
        let active_tile = queue.pop(Lane::Artwork).expect("start trickplay tile");
        queue.cancel_reads();
        assert!(!queue.current(active_tile.ticket));
        tile = active_tile.command;
        assert!(matches!(
            tile.cancellation_event(true),
            Some(WorkerEvent::TrickplayTileLoaded {
                request_id: 33,
                image: None,
                ..
            })
        ));
    }

    struct RequestGate {
        released: Mutex<bool>,
        changed: Condvar,
    }

    impl RequestGate {
        fn new() -> Self {
            Self {
                released: Mutex::new(false),
                changed: Condvar::new(),
            }
        }

        fn wait(&self) {
            let mut released = self.released.lock().expect("gate lock");
            while !*released {
                released = self.changed.wait(released).expect("gate wait");
            }
        }

        fn release(&self) {
            *self.released.lock().expect("gate lock") = true;
            self.changed.notify_all();
        }
    }

    struct FixtureState {
        requests: tokio_mpsc::UnboundedSender<String>,
        gates: Mutex<HashMap<String, Arc<RequestGate>>>,
        stopping: AtomicBool,
        accepted: AtomicUsize,
        request_lines: AtomicUsize,
        seen_paths: Mutex<Vec<String>>,
    }

    struct PhotoFixture {
        url: String,
        requests: tokio_mpsc::UnboundedReceiver<String>,
        state: Arc<FixtureState>,
        listener: Option<JoinHandle<()>>,
    }

    impl PhotoFixture {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind photo fixture");
            listener
                .set_nonblocking(true)
                .expect("set nonblocking listener");
            let url = format!("http://{}", listener.local_addr().expect("fixture address"));
            let (request_tx, requests) = tokio_mpsc::unbounded_channel();
            let state = Arc::new(FixtureState {
                requests: request_tx,
                gates: Mutex::new(HashMap::new()),
                stopping: AtomicBool::new(false),
                accepted: AtomicUsize::new(0),
                request_lines: AtomicUsize::new(0),
                seen_paths: Mutex::new(Vec::new()),
            });
            let thread_state = state.clone();
            let listener_thread = thread::spawn(move || {
                while !thread_state.stopping.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            thread_state.accepted.fetch_add(1, Ordering::Relaxed);
                            let state = thread_state.clone();
                            thread::spawn(move || serve_photo_fixture(stream, state));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::park_timeout(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                url,
                requests,
                state,
                listener: Some(listener_thread),
            }
        }

        fn gate(&self, item_id: &str) -> Arc<RequestGate> {
            let gate = Arc::new(RequestGate::new());
            self.state
                .gates
                .lock()
                .expect("fixture gate map")
                .insert(item_id.into(), gate.clone());
            gate
        }
    }

    impl Drop for PhotoFixture {
        fn drop(&mut self) {
            if let Ok(gates) = self.state.gates.lock() {
                for gate in gates.values() {
                    gate.release();
                }
            }
            self.state.stopping.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
            if let Some(listener) = self.listener.take() {
                let _ = listener.join();
            }
        }
    }

    fn serve_photo_fixture(mut stream: TcpStream, state: Arc<FixtureState>) {
        let _ = stream.set_nonblocking(false);
        let Ok(cloned) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(cloned);
        let mut first_line = String::new();
        if reader.read_line(&mut first_line).is_err() || first_line.is_empty() {
            return;
        }
        state.request_lines.fetch_add(1, Ordering::Relaxed);
        let path = first_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_owned();
        if let Ok(mut paths) = state.seen_paths.lock() {
            paths.push(path.clone());
        }
        let mut content_length = 0;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
        let mut body = vec![0; content_length];
        if content_length != 0 && reader.read_exact(&mut body).is_err() {
            return;
        }
        let _ = state.requests.send(path.clone());

        if let Some(gate) = state.gates.lock().ok().and_then(|gates| {
            gates
                .iter()
                .find(|(item_id, _)| path.contains(item_id.as_str()))
                .map(|(_, gate)| gate.clone())
        }) {
            gate.wait();
        }

        let (status, response) = if path.contains("/System/Info/Public") {
            (
                "200 OK",
                r#"{"ServerName":"Fixture","Version":"1.0","Id":"fixture"}"#,
            )
        } else if path.contains("/Users/AuthenticateByName") {
            (
                "200 OK",
                r#"{"AccessToken":"fixture-token","ServerId":"fixture","User":{"Id":"user-1","Name":"fixture"}}"#,
            )
        } else if path.contains("/PlaybackInfo") {
            ("200 OK", r#"{"MediaSources":[]}"#)
        } else if path.contains("/Sessions/Playing") {
            ("204 No Content", "")
        } else if path.contains("/Items") && !path.contains("/Images/") {
            (
                "200 OK",
                r#"{"Items":[],"TotalRecordCount":0,"StartIndex":0}"#,
            )
        } else {
            ("404 Not Found", "")
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(response.as_bytes());
    }

    async fn next_path(
        requests: &mut tokio_mpsc::UnboundedReceiver<String>,
        contains: &str,
        queue: &CommandQueue,
        fixture: &FixtureState,
    ) -> String {
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let path = requests.recv().await.expect("fixture request stream");
                if path.contains(contains) {
                    return path;
                }
            }
        })
        .await;
        result.unwrap_or_else(|_| {
            let state = queue.state.lock().expect("photo queue state");
            panic!(
                "timed out waiting for fixture request containing {contains}; accepted_connections={}, request_lines={}, seen_paths={:?}, active={:?}, queued_artwork={}, cancelled={:?}",
                fixture.accepted.load(Ordering::Relaxed),
                fixture.request_lines.load(Ordering::Relaxed),
                fixture.seen_paths.lock().expect("seen fixture paths"),
                state.active_photo_requests,
                state.artwork.len(),
                state.cancelled_photo_requests
            )
        })
    }

    async fn next_matching_event(
        events: &mut tokio_mpsc::Receiver<WorkerEvent>,
        label: &str,
        matches: impl Fn(&WorkerEvent) -> bool,
    ) -> WorkerEvent {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.expect("worker event stream");
                if matches(&event) {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for worker event: {label}"))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scheduler_aborts_only_the_cancelled_active_photo_future() {
        let mut fixture = PhotoFixture::start();
        let cancel_gate = fixture.gate("photo-cancel");
        let keep_gate = fixture.gate("photo-keep");
        let queue = Arc::new(CommandQueue::default());
        let (event_sender, mut events) = tokio_mpsc::channel(EVENT_CAPACITY);
        let sink = WorkerSink::for_test(event_sender);
        let worker_queue = queue.clone();
        let worker = tokio::spawn(run_with_grace(
            worker_queue,
            sink,
            "photo-cancel-test".into(),
            Duration::from_secs(2),
        ));

        queue
            .send(WorkerCommand::Connect {
                request_id: 1,
                server_url: fixture.url.clone(),
                username: "fixture".into(),
                password: zeroize::Zeroizing::new("fixture".into()),
                allow_insecure_remote_http: false,
                saved: crate::worker::SavedSignInRequest::not_remembered(),
            })
            .expect("enqueue fixture connection");
        assert!(
            next_path(
                &mut fixture.requests,
                "System/Info/Public",
                &queue,
                &fixture.state
            )
            .await
            .contains("System/Info/Public")
        );
        let checked = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("timed out waiting for initial worker event")
            .expect("worker event stream closed");
        match checked {
            WorkerEvent::CheckingServer { request_id: 1 } => {}
            WorkerEvent::ConnectionFailed { message, .. } => {
                panic!("fixture connection failed before checking: {message}");
            }
            _ => panic!("worker did not begin the fixture connection"),
        }
        let connected = next_matching_event(&mut events, "fixture catalog", |event| {
            matches!(
                event,
                WorkerEvent::ItemsLoaded { request_id: 1, .. }
                    | WorkerEvent::ConnectionFailed {
                        request_id: Some(1),
                        ..
                    }
                    | WorkerEvent::ItemsFailed { request_id: 1, .. }
            )
        })
        .await;
        match connected {
            WorkerEvent::ItemsLoaded { request_id: 1, .. } => {}
            WorkerEvent::ConnectionFailed { message, .. } => {
                panic!("fixture connection failed: {message}");
            }
            WorkerEvent::ItemsFailed { error_class, .. } => {
                panic!("fixture library request failed: {error_class:?}");
            }
            _ => panic!("worker did not finish loading the fixture library"),
        }

        let fill_gates: Vec<_> = (0..(ARTWORK_CONCURRENCY - 2))
            .map(|index| {
                (
                    format!("photo-fill-{index}"),
                    fixture.gate(&format!("photo-fill-{index}")),
                )
            })
            .collect();

        queue
            .send(WorkerCommand::LoadPhotoThumbnail {
                request_id: 100,
                item_id: "photo-cancel".into(),
                image_tag: None,
                photo_index: 0,
                visible: true,
            })
            .expect("enqueue cancellable photo");
        queue
            .send(WorkerCommand::LoadPhotoFullSize {
                request_id: 101,
                item_id: "photo-keep".into(),
                image_tag: None,
                photo_index: 1,
                visible: true,
            })
            .expect("enqueue photo to preserve");
        for (index, (item_id, _)) in fill_gates.iter().enumerate() {
            queue
                .send(WorkerCommand::GetPrimaryArtwork {
                    request_id: 200 + index as u64,
                    item_id: item_id.clone(),
                    image_tag: None,
                })
                .expect("enqueue filler artwork to occupy concurrency slot");
        }
        queue
            .send(WorkerCommand::GetPrimaryArtwork {
                request_id: 102,
                item_id: "poster-keep".into(),
                image_tag: None,
            })
            .expect("enqueue unrelated artwork");

        let (cancel_path, keep_path) = tokio::time::timeout(Duration::from_secs(5), async {
            let (mut cancel_path, mut keep_path, mut seen_fill) = (None, None, 0usize);
            while cancel_path.is_none() || keep_path.is_none() || seen_fill < fill_gates.len() {
                let path = fixture
                    .requests
                    .recv()
                    .await
                    .expect("photo fixture request stream");
                if path.contains("photo-cancel") {
                    cancel_path = Some(path);
                } else if path.contains("photo-keep") {
                    keep_path = Some(path);
                } else if path.contains("photo-fill-") {
                    seen_fill += 1;
                }
            }
            (cancel_path, keep_path)
        })
        .await
        .expect("all concurrent artwork slots reach the fixture");
        assert!(cancel_path.expect("cancel request").contains("Images"));
        assert!(keep_path.expect("preserved request").contains("Images"));

        queue
            .cancel_photo_image_requests(vec![100])
            .expect("cancel active photo request");

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let active = queue
                    .state
                    .lock()
                    .expect("photo queue state")
                    .active_photo_requests
                    .contains(&100);
                if !active {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("cancelled request must release its artwork slot");

        // The queued request cannot start until the scheduler observes the abort and
        // removes that active job, proving the cancellation reached run_with_grace.
        assert!(
            next_path(&mut fixture.requests, "poster-keep", &queue, &fixture.state)
                .await
                .contains("Images")
        );
        cancel_gate.release();
        keep_gate.release();
        for (_, gate) in &fill_gates {
            gate.release();
        }
        let (preserved_photo, preserved_art, remaining_fillers) =
            tokio::time::timeout(Duration::from_secs(5), async {
                let (mut photo, mut artwork) = (false, false);
                let mut fillers: HashSet<u64> =
                    (0..fill_gates.len()).map(|i| 200 + i as u64).collect();
                while !photo || !artwork || !fillers.is_empty() {
                    match events.recv().await.expect("worker event stream") {
                        WorkerEvent::PhotoThumbnailLoaded {
                            request_id: 100, ..
                        }
                        | WorkerEvent::PhotoThumbnailFailed {
                            request_id: 100, ..
                        } => panic!("cancelled photo emitted a completion"),
                        WorkerEvent::PhotoFullSizeFailed {
                            request_id: 101, ..
                        } => photo = true,
                        WorkerEvent::PrimaryArtworkNotFound { request_id }
                        | WorkerEvent::PrimaryArtworkFailed { request_id } => {
                            if request_id == 102 {
                                artwork = true;
                            } else {
                                fillers.remove(&request_id);
                            }
                        }
                        _ => {}
                    }
                }
                (photo, artwork, fillers)
            })
            .await
            .expect("timed out waiting for preserved image jobs");
        assert!(preserved_photo && preserved_art && remaining_fillers.is_empty());

        queue.shutdown();
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("scheduler shut down")
            .expect("scheduler task joined");
        assert!(
            events.try_recv().is_err(),
            "cancelled photo emitted a completion"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn metadata_reads_use_read_lane_and_do_not_block_playback_control() {
        let epoch = kattri_client_core::epoch::Epoch::NONE;
        let read_commands = [
            WorkerCommand::ThemeMedia {
                request_id: 10,
                epoch,
                item_id: "read-gate-theme".into(),
            },
            WorkerCommand::GetAdjacentEpisodes {
                canon: false,
                request_id: 11,
                epoch,
                series_id: "read-gate-adj".into(),
                episode_id: "ep-1".into(),
            },
            WorkerCommand::ListSeasonSiblings {
                request_id: 12,
                epoch,
                series_id: "read-gate-sib".into(),
                season: 1,
            },
            WorkerCommand::ListExtras {
                request_id: 13,
                epoch,
                item_id: "read-gate-extras".into(),
            },
            WorkerCommand::GetLyrics {
                request_id: 14,
                epoch,
                item_id: "read-gate-lyrics".into(),
            },
        ];

        let mut seen_keys = HashSet::new();
        for command in &read_commands {
            assert_eq!(command.lane(), Lane::Read);
            let key = command.read_key().expect("read key assigned");
            assert!(key < READ_KEYS);
            assert!(seen_keys.insert(key), "duplicate read key {key}");
        }

        let playback_info = WorkerCommand::PlaybackInfo {
            request_id: 200,
            epoch,
            item_id: "play-item".into(),
            is_audio: false,
            request: Box::new(jellyfin_api::PlaybackInfoRequest::default()),
        };
        let prepare_playback = WorkerCommand::PreparePlayback {
            request_id: 201,
            negotiation_id: 1,
            item_id: "play-item".into(),
            source_index: 0,
            play_method: jellyfin_api::PlayMethod::DirectPlay,
            start_time_ticks: None,
            burn_in_subtitles: false,
            subtitle_stream_index_override: None,
            live_device_profile: None,
            live_tune_started_at: None,
        };
        assert_eq!(playback_info.lane(), Lane::Control);
        assert_eq!(prepare_playback.lane(), Lane::Control);

        let mut fixture = PhotoFixture::start();
        let read_gate = fixture.gate("read-gate-");
        let queue = Arc::new(CommandQueue::default());
        let (event_sender, mut events) = tokio_mpsc::channel(EVENT_CAPACITY);
        let sink = WorkerSink::for_test(event_sender);
        let worker = tokio::spawn(run_with_grace(
            queue.clone(),
            sink,
            "read-lane-playback-test".into(),
            Duration::from_secs(2),
        ));

        queue
            .send(WorkerCommand::Connect {
                request_id: 1,
                server_url: fixture.url.clone(),
                username: "fixture".into(),
                password: zeroize::Zeroizing::new("fixture".into()),
                allow_insecure_remote_http: false,
                saved: crate::worker::SavedSignInRequest::not_remembered(),
            })
            .expect("enqueue fixture connection");
        next_matching_event(&mut events, "fixture catalog", |event| {
            matches!(event, WorkerEvent::ItemsLoaded { request_id: 1, .. })
        })
        .await;

        for command in read_commands {
            queue.send(command).expect("enqueue metadata read");
        }

        // Fill all READ_CONCURRENCY slots with held metadata reads while the remaining
        // two wait on Lane::Read.
        for _ in 0..READ_CONCURRENCY {
            assert!(
                next_path(&mut fixture.requests, "read-gate-", &queue, &fixture.state)
                    .await
                    .contains("read-gate-")
            );
        }

        queue.send(playback_info).expect("enqueue PlaybackInfo");
        next_matching_event(&mut events, "PlaybackInfo while reads held", |event| {
            matches!(
                event,
                WorkerEvent::PlaybackInfoLoaded {
                    request_id: 200,
                    ..
                }
            )
        })
        .await;

        queue
            .send(prepare_playback)
            .expect("enqueue PreparePlayback");
        next_matching_event(&mut events, "PreparePlayback while reads held", |event| {
            matches!(
                event,
                WorkerEvent::PlaybackPrepareFailed {
                    request_id: 201,
                    ..
                }
            )
        })
        .await;

        read_gate.release();
        queue.shutdown();
        let report = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("scheduler shut down")
            .expect("scheduler task joined");
        assert_eq!(report, WorkerShutdownReport::default());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_playback_report_does_not_block_playback_info_or_prepare() {
        let mut fixture = PhotoFixture::start();
        let report_gate = fixture.gate("Sessions/Playing");
        let queue = Arc::new(CommandQueue::default());
        let (event_sender, mut events) = tokio_mpsc::channel(EVENT_CAPACITY);
        let sink = WorkerSink::for_test(event_sender);
        let worker = tokio::spawn(run_with_grace(
            queue.clone(),
            sink,
            "report-lane-playback-test".into(),
            Duration::from_secs(2),
        ));

        queue
            .send(WorkerCommand::Connect {
                request_id: 1,
                server_url: fixture.url.clone(),
                username: "fixture".into(),
                password: zeroize::Zeroizing::new("fixture".into()),
                allow_insecure_remote_http: false,
                saved: crate::worker::SavedSignInRequest::not_remembered(),
            })
            .expect("enqueue fixture connection");
        next_matching_event(&mut events, "fixture catalog", |event| {
            matches!(event, WorkerEvent::ItemsLoaded { request_id: 1, .. })
        })
        .await;

        queue
            .send(WorkerCommand::ReportPlayback {
                request_id: 40,
                action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                    jellyfin_api::PlaybackProgressInfo::new("report-item"),
                ),
            })
            .expect("enqueue slow playback report");
        next_path(
            &mut fixture.requests,
            "Sessions/Playing",
            &queue,
            &fixture.state,
        )
        .await;

        queue
            .send(WorkerCommand::PlaybackInfo {
                request_id: 41,
                epoch: Epoch::NONE,
                item_id: "play-item".into(),
                is_audio: false,
                request: Box::new(jellyfin_api::PlaybackInfoRequest::default()),
            })
            .expect("enqueue PlaybackInfo while report is held");
        next_matching_event(&mut events, "PlaybackInfo while report held", |event| {
            matches!(
                event,
                WorkerEvent::PlaybackInfoLoaded { request_id: 41, .. }
            )
        })
        .await;

        queue
            .send(WorkerCommand::PreparePlayback {
                request_id: 42,
                negotiation_id: 41,
                item_id: "play-item".into(),
                source_index: 0,
                play_method: jellyfin_api::PlayMethod::DirectPlay,
                start_time_ticks: None,
                burn_in_subtitles: false,
                subtitle_stream_index_override: None,
                live_device_profile: None,
                live_tune_started_at: None,
            })
            .expect("enqueue PreparePlayback while report is held");
        next_matching_event(&mut events, "PreparePlayback while report held", |event| {
            matches!(
                event,
                WorkerEvent::PlaybackPrepareFailed { request_id: 42, .. }
            )
        })
        .await;

        report_gate.release();
        queue.shutdown();
        let report = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("scheduler shut down")
            .expect("scheduler task joined");
        assert_eq!(report, WorkerShutdownReport::default());
    }
}
