use std::cell::RefCell;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Semaphore, mpsc};

mod avatar_pack;
mod canon;
pub(crate) use canon::is_filler;
mod body;
mod clock_sampler;
mod custom_backdrop;
pub(crate) mod device_identity;
pub(crate) mod downloads;
pub(crate) mod downloads_batch;
/// FM-01 linked-server read scope and merge state.
pub(crate) mod linked;
pub(crate) mod linked_sync_executor;
pub(crate) mod media_requests;
pub(crate) mod played_offline;
pub(crate) mod release_check;
mod saved_sign_in;
mod scheduler;
mod session_socket;
pub(crate) mod torrent_stream;
pub(crate) mod update;
use scheduler::{CommandQueue, EVENT_CAPACITY};
pub use scheduler::{WorkerShutdownReport, WorkerSubmitError};
use std::thread::JoinHandle;

use self::linked_sync_executor::{
    MAX_SYNC_ATTEMPTS_PER_TARGET, SyncFailure, SyncTargetRequest, SyncTargetResult,
};
use crate::ui::admin::{AdminLoad, AdminSnapshot, AdminUserMutationKind};
use crate::ui::downloads::DownloadIntent;
use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use jellyfin_api::remote_command::RemoteCommand;
use jellyfin_api::websocket::MAX_SYNCPLAY_QUEUE_ITEMS;
use jellyfin_api::{
    AdminUser, AdminUserPolicyChanges, ApiError, BackdropImageError, BaseItemDto, BurnInSubtitle,
    ClientConfig, DeviceProfile, ErrorClass, GuideWindow, ItemFilter, ItemQuery, ItemSortBy,
    ItemSortOrder, ItemsResponse, JellyfinClient, JellyfinTicks, LiveTvChannelPage,
    LiveTvProgramPage, PlayMethod, PlaybackInfoRequest, PlaybackInfoResponse,
    PlaybackRequestOverrides, PlaybackSourceRequestOptions, PlaylistEntry, PublicSystemInfo,
    QuickConnectRequest, QuickConnectStatus, Session, UserDto, UserItemDataDto, UserView,
    XRayTimeline,
};
use jellyfin_playback_relay::{RelayHandle, RelayPlaybackUrl};
use kattri_client_core::epoch::Epoch;
use kattri_client_core::linked_scope::{ProfileKey, ScopeTag, ServerKey, UserDataKind};
use kattri_client_core::playback_plan::PlaybackMethod as PlanMethod;
use kattri_client_core::playback_reporting::{PlaybackReportAction, PlaybackReportMetadata};
use kattri_client_core::played_offline::{OutboxScope, PlayedEdit};
use kattri_client_core::queue::MAX_QUEUE_LEN;
use kattri_client_core::quick_connect_poll::PollOutcome;
use kattri_client_core::remote::LocalAction;
use kattri_downloads::manager::{DownloadManager, DownloadOwner};
use kattri_downloads::verify::Verification;
use release_check::{
    ReleaseCheckError, ReleaseCheckResult, ReleaseInstallError, ReleaseInstallOutcome,
    ReleaseInstallStage,
};
pub(crate) use saved_sign_in::SavedSignInRequest;
use saved_sign_in::{SavedEntry, SavedSignInStore};
use update::{ApplyJob, StartupUpdate, UpdateOutcome};
use zeroize::{Zeroize, Zeroizing};

/// Items requested per home-screen row. Bounded so one row cannot grow the UI without limit.
pub const HOME_ROW_LIMIT: u32 = 16;
const CATALOG_PAGE_SIZE: u32 = 50;
/// Suggestions and upcoming episodes are one capped page; the server endpoints clamp here too.
pub(crate) const LIBRARY_TAB_LIMIT: u32 = 50;
const MAX_ADMIN_USER_ID_BYTES: usize = 36;
const MAX_ADMIN_USER_NAME_BYTES: usize = 256;
const MAX_ADMIN_USER_PASSWORD_BYTES: usize = 4_096;
/// Libraries whose item count is read per dashboard load. A server with more
/// libraries shows the first ones and reports the rest without a count.
const MAX_COUNTED_LIBRARIES: usize = 32;

/// The home-screen rows, each loaded and retried independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeRowKind {
    ContinueWatching,
    NextUp,
    LatestMovies,
    LatestShows,
}

impl HomeRowKind {
    pub const ALL: [Self; 4] = [
        Self::ContinueWatching,
        Self::NextUp,
        Self::LatestMovies,
        Self::LatestShows,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeCatalogKind {
    Libraries,
    Collections,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistMutationKind {
    Added,
    Removed,
    Moved,
}

impl HomeCatalogKind {
    pub const ALL: [Self; 2] = [Self::Libraries, Self::Collections];
}

pub enum HomeCatalogData {
    Libraries(Vec<UserView>),
    Collections(Vec<BaseItemDto>),
}

impl HomeCatalogData {
    pub(crate) fn kind(&self) -> HomeCatalogKind {
        match self {
            Self::Libraries(_) => HomeCatalogKind::Libraries,
            Self::Collections(_) => HomeCatalogKind::Collections,
        }
    }
}

/// Paths to the optional TLS material for a private CA and mutual TLS. Set once per worker
/// thread, because every client the worker builds uses the same profile settings.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClientTlsFiles {
    pub custom_ca: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

thread_local! {
    static CLIENT_TLS: RefCell<ClientTlsFiles> = RefCell::new(crate::worker::ClientTlsFiles::default());
}

pub(crate) const WORKER_FRAME_EVENT_BUDGET: usize = EVENT_CAPACITY;

pub struct ApiWorker {
    commands: Arc<CommandQueue>,
    events: Mutex<mpsc::Receiver<WorkerEvent>>,
    thread: Option<JoinHandle<WorkerShutdownReport>>,
    #[cfg(feature = "photo-counters")]
    photo_decode_counters: kattri_client_core::photo_grid::DecodeCounters,
}

#[derive(Clone)]
pub struct ServerIdentity {
    pub name: String,
    pub version: Option<String>,
    /// The server's own id, used to name its saved sign-in. Never shown.
    pub(crate) id: Option<String>,
}

pub struct PreparedPlayback {
    direct_file_bytes: Option<i64>,
    url: RelayPlaybackUrl,
    relay: Option<RelayHandle>,
    report_metadata: PlaybackReportMetadata,
    start_time_ticks: Option<i64>,
    /// A relay replacement (subtitle or quality) keeps the current pause state.
    preserve_paused: Option<bool>,
    subtitle_replacement: bool,
    /// A quality change negotiated a fresh relay; the host must not tear down report state.
    quality_replacement: bool,
    quality_selection: Option<(usize, PlaybackInfoResponse)>,
    /// Series GUID for an episode, used by the per-series language memory (M2-10).
    series_id: Option<String>,
    /// External text subtitle files fetched from Jellyfin for `sub-add` on load.
    external_subtitles: Vec<DownloadedSubtitle>,
    /// 0-based embedded subtitle index when Jellyfin specifies a default embedded subtitle.
    default_embedded_subtitle_ordinal: Option<usize>,
}

/// Data needed to renegotiate the active item's stream under a new bitrate cap.
///
/// Unlike a subtitle switch, a quality change needs fresh PlaybackInfo so the
/// requested cap reaches both the request and the device profile.
#[derive(Clone, PartialEq, Eq)]
pub struct QualityChange {
    pub playback_generation: u64,
    /// The PlaybackInfo negotiation currently backing the active stream.
    pub negotiation_id: u64,
    pub item_id: String,
    /// The media source id to keep across renegotiation, when it has one.
    pub source_id: Option<String>,
    /// Requested cap in bits per second; `None` restores original quality.
    pub bitrate_cap: Option<u64>,
    pub start_time_ticks: Option<i64>,
    /// Whether the active stream was burned-in subtitled, so the choice survives.
    pub burn_in_subtitles: bool,
    pub subtitle_stream_index: Option<i32>,
}

impl std::fmt::Debug for QualityChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("QualityChange")
            .field("playback_generation", &self.playback_generation)
            .field("negotiation_id", &self.negotiation_id)
            .field("item_id", &self.item_id)
            .field("source_id", &self.source_id)
            .field("bitrate_cap", &self.bitrate_cap)
            .field("start_time_ticks", &self.start_time_ticks)
            .field("burn_in_subtitles", &self.burn_in_subtitles)
            .field("subtitle_stream_index", &self.subtitle_stream_index)
            .finish()
    }
}

/// Start-of-playback choices that are not part of the negotiated source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaybackStartOptions {
    /// Resume position in Jellyfin ticks. Zero and negative values mean the start.
    pub start_time_ticks: Option<i64>,
    /// Burn the selected subtitle into a server transcode (`subtitles.burn_in`).
    pub burn_in_subtitles: bool,
    /// Explicit burn-in subtitle stream choice. `None` keeps the server default;
    /// `Some(None)` means the viewer/series memory turned subtitles off.
    pub subtitle_stream_index_override: Option<Option<i32>>,
}

/// Data needed to replace the subtitle in an active server transcode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BurnInSubtitleReplacement {
    /// Current playback generation; stale replacements are dropped by the UI.
    pub playback_generation: u64,
    /// PlaybackInfo negotiation that selected the active source.
    pub negotiation_id: u64,
    /// Item being played.
    pub item_id: String,
    /// Media source index from that negotiation.
    pub source_index: usize,
    /// Jellyfin subtitle stream index, or `None` to turn burn-in off.
    pub subtitle_stream_index: Option<i32>,
    /// Position to resume at after the replacement is ready, in Jellyfin ticks.
    pub start_time_ticks: Option<i64>,
}

impl PreparedPlayback {
    /// Test-only constructor for a synthetic prepared relay.
    #[cfg(test)]
    pub(crate) fn for_test(
        item_id: impl Into<String>,
        quality_replacement: bool,
        start_time_ticks: Option<i64>,
        preserve_paused: Option<bool>,
    ) -> Self {
        use jellyfin_api::PlayMethod;
        use kattri_client_core::playback_reporting::PlaybackReportMetadata;
        Self {
            direct_file_bytes: None,
            url: jellyfin_playback_relay::RelayPlaybackUrl::for_test(
                "http://127.0.0.1:1/r/test/resource",
            ),
            relay: Some(jellyfin_playback_relay::RelayHandle::for_test()),
            report_metadata: PlaybackReportMetadata {
                item_id: item_id.into(),
                media_source_id: Some("source-id".into()),
                live_stream_id: None,
                live_tune_started_at: None,
                audio_stream_index: None,
                subtitle_stream_index: None,
                play_session_id: Some("play-session".into()),
                play_method: PlayMethod::Transcode,
                can_seek: Some(true),
                repeat_mode: None,
                playback_order: None,
                now_playing_queue: None,
            },
            start_time_ticks,
            preserve_paused,
            subtitle_replacement: false,
            quality_replacement,
            quality_selection: None,
            series_id: None,
            external_subtitles: Vec::new(),
            default_embedded_subtitle_ordinal: None,
        }
    }

    pub fn direct_file_bytes(&self) -> Option<i64> {
        self.direct_file_bytes
    }

    pub(crate) fn live_stream_id(&self) -> Option<&str> {
        self.report_metadata.live_stream_id.as_deref()
    }

    pub fn series_id(&self) -> Option<&str> {
        self.series_id.as_deref()
    }

    /// The media source the server chose for this playback, when it named one.
    pub(crate) fn media_source_id(&self) -> Option<&str> {
        self.report_metadata.media_source_id.as_deref()
    }

    pub(crate) fn set_series_id(&mut self, series_id: Option<String>) {
        self.series_id = series_id;
    }

    pub(crate) fn set_resume_position_ticks(&mut self, position_ticks: Option<i64>) {
        self.start_time_ticks = position_ticks.filter(|ticks| *ticks >= 0);
    }

    pub(crate) fn set_preserve_paused(&mut self, paused: Option<bool>) {
        self.preserve_paused = paused;
    }

    pub fn preserve_paused(&self) -> Option<bool> {
        self.preserve_paused
    }

    pub fn is_subtitle_replacement(&self) -> bool {
        self.subtitle_replacement
    }

    pub(crate) fn take_quality_selection(
        &mut self,
    ) -> Option<(usize, PlayMethod, PlaybackInfoResponse)> {
        self.quality_selection
            .take()
            .map(|(index, info)| (index, self.report_metadata.play_method, info))
    }

    pub fn is_quality_replacement(&self) -> bool {
        self.quality_replacement
    }

    pub fn subtitle_stream_index(&self) -> Option<i32> {
        self.report_metadata.subtitle_stream_index
    }

    pub fn take_external_subtitles(&mut self) -> Vec<DownloadedSubtitle> {
        std::mem::take(&mut self.external_subtitles)
    }

    pub fn default_embedded_subtitle_ordinal(&self) -> Option<usize> {
        self.default_embedded_subtitle_ordinal
    }

    pub(crate) fn set_queue_report_context(
        &mut self,
        repeat_mode: jellyfin_api::session_reporting::RepeatMode,
        playback_order: jellyfin_api::session_reporting::PlaybackOrder,
        now_playing_queue: Vec<jellyfin_api::session_reporting::QueueItem>,
    ) {
        self.report_metadata.repeat_mode = Some(repeat_mode);
        self.report_metadata.playback_order = Some(playback_order);
        self.report_metadata.now_playing_queue = Some(now_playing_queue);
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// Server-scoped report context for a player that runs outside libmpv.
    /// The relay capability URL is not part of it.
    pub fn report_metadata(&self) -> &PlaybackReportMetadata {
        &self.report_metadata
    }

    /// Only standalone video playback can be handed to a desktop process.
    pub fn external_resume_position(&self) -> Option<Option<i64>> {
        (self.relay.is_some()
            && self.live_stream_id().is_none()
            && !self.is_subtitle_replacement()
            && !self.is_quality_replacement())
        .then_some(self.start_time_ticks)
    }

    pub fn into_parts(
        self,
    ) -> (
        RelayPlaybackUrl,
        Option<RelayHandle>,
        PlaybackReportMetadata,
        Option<i64>,
    ) {
        (
            self.url,
            self.relay,
            self.report_metadata,
            self.start_time_ticks,
        )
    }
}

/// A group command for the SyncPlay group, sent when the local player changes (M4-11).
/// Pause and unpause carry no position: the server applies them to the group's position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPlayCommand {
    Pause,
    Unpause,
    /// Jellyfin ticks (100-nanosecond units).
    Seek {
        position_ticks: u64,
    },
}

/// The SyncPlay REST operation whose response is being reported to the app. An accepted
/// request only confirms the HTTP operation; it does not imply that the group is ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPlayAction {
    SetNewQueue,
    Ready,
    Buffering,
    Stop,
    Pause,
    Unpause,
    Seek,
}

/// Boxed because a replacement queue can contain many item IDs.
pub(crate) struct SyncPlayNewQueue {
    item_ids: Vec<String>,
    playing_item_position: i32,
    start_position_ticks: i64,
}

/// An administrator action from the card menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemAdminAction {
    RefreshMetadata,
    Delete,
    AddToCollection,
}

/// One step of an administrator metadata dialog (edit, identify or images).
#[derive(Clone, Debug)]
pub(crate) enum MetadataOp {
    Load,
    Save {
        item: Box<jellyfin_api::EditableItem>,
        fields: Box<jellyfin_api::MetadataFields>,
    },
    Search {
        item_type: String,
        query: jellyfin_api::RemoteSearchQuery,
    },
    Apply {
        result: Box<jellyfin_api::RemoteSearchResult>,
        replace_images: bool,
    },
    ListImages,
    RemoteImages {
        image_type: jellyfin_api::ImageType,
        all_languages: bool,
        /// Zero-based offset of the requested page on the server.
        start_index: usize,
        /// Page size; the API crate clamps it to its per-page cap.
        limit: usize,
    },
    Download {
        image_type: jellyfin_api::ImageType,
        url: String,
    },
    DeleteImage {
        image_type: jellyfin_api::ImageType,
        index: u32,
    },
}

/// The server's answer to a [`MetadataOp`].
#[derive(Debug)]
pub(crate) enum MetadataReply {
    Loaded(Box<jellyfin_api::EditableItem>),
    Saved,
    SearchResults(Vec<jellyfin_api::RemoteSearchResult>),
    Applied,
    Images(Vec<jellyfin_api::ItemImage>),
    /// One bounded page of remote images plus the server's echoed offset
    /// and total when it sends them, so the dialog can request the next
    /// page without holding the whole result set.
    RemoteImagesPage {
        start_index: usize,
        total_record_count: Option<usize>,
        images: Vec<jellyfin_api::RemoteImage>,
    },
    /// An image was downloaded or deleted; the list needs a reload.
    ImagesChanged,
}

/// Where a metadata dialog preview comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ThumbnailSource {
    /// One of the item's current images, from the Jellyfin server.
    Item {
        item_id: String,
        image: jellyfin_api::ItemImage,
    },
    /// A provider address; fetched without Jellyfin credentials.
    Remote(String),
}

/// A change to the Live TV recording schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimerChange {
    /// Record this program with the server's default timer.
    Record { program_id: String },
    /// Cancel this scheduled recording.
    Cancel { timer_id: String },
}

/// Most episodes one shuffle queues.
const MAX_SHUFFLE_EPISODES: u32 = 200;

/// How many playlists the card menu lists under Add to playlist.
const MAX_MENU_PLAYLISTS: u32 = 100;

/// One command sent to another Jellyfin session (FM-13). The UI builds it; the worker
/// sends it and never turns it into local playback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteControlAction {
    PlayItem {
        item_id: String,
        start_position_ticks: Option<jellyfin_api::JellyfinTicks>,
    },
    Pause,
    Resume,
    Stop,
    NextTrack,
    PreviousTrack,
    Seek {
        position: jellyfin_api::JellyfinTicks,
    },
    SetVolume {
        volume: u8,
    },
    ToggleMute,
    SendMessage {
        header: String,
        text: String,
    },
}

/// The action family, for the UI's in-flight bookkeeping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteControlKind {
    PlayItem,
    Pause,
    Resume,
    Stop,
    NextTrack,
    PreviousTrack,
    Seek,
    SetVolume,
    ToggleMute,
    SendMessage,
}

impl RemoteControlAction {
    pub(crate) fn kind(&self) -> RemoteControlKind {
        match self {
            Self::PlayItem { .. } => RemoteControlKind::PlayItem,
            Self::Pause => RemoteControlKind::Pause,
            Self::Resume => RemoteControlKind::Resume,
            Self::Stop => RemoteControlKind::Stop,
            Self::NextTrack => RemoteControlKind::NextTrack,
            Self::PreviousTrack => RemoteControlKind::PreviousTrack,
            Self::Seek { .. } => RemoteControlKind::Seek,
            Self::SetVolume { .. } => RemoteControlKind::SetVolume,
            Self::ToggleMute => RemoteControlKind::ToggleMute,
            Self::SendMessage { .. } => RemoteControlKind::SendMessage,
        }
    }
}

pub enum WorkerEvent {
    TranscriptLoaded {
        request_id: u64,
        epoch: Epoch,
        transcript: kattri_client_core::timed_text::Transcript,
    },
    SessionScoped {
        epoch: Epoch,
        event: Box<WorkerEvent>,
    },
    UpdateFinished {
        request_id: u64,
        outcome: UpdateOutcome,
    },
    UpdateReconciled {
        result: StartupUpdate,
    },
    ReleaseCheckFinished {
        request_id: u64,
        result: Result<ReleaseCheckResult, ReleaseCheckError>,
    },
    ReleaseInstallProgress {
        request_id: u64,
        version: String,
        stage: ReleaseInstallStage,
    },
    ReleaseInstallFinished {
        request_id: u64,
        version: String,
        result: Result<ReleaseInstallOutcome, ReleaseInstallError>,
    },
    CheckingServer {
        request_id: u64,
    },
    DashboardLoaded {
        request_id: u64,
        load: AdminLoad,
    },
    AdminActionFinished {
        request_id: u64,
        message: Option<String>,
        error: Option<String>,
    },
    AdminUsersLoaded {
        request_id: u64,
        generation: u64,
        result: Result<Vec<AdminUser>, ErrorClass>,
    },
    AdminUserMutationFinished {
        request_id: u64,
        generation: u64,
        kind: AdminUserMutationKind,
        result: Result<Option<AdminUser>, ErrorClass>,
    },
    ServerChecked {
        request_id: u64,
        server: ServerIdentity,
    },
    ServerCheckFailed {
        request_id: u64,
        message: String,
    },
    Authenticating {
        request_id: u64,
        server: ServerIdentity,
    },
    CatalogLoading {
        request_id: u64,
        server: ServerIdentity,
        user: UserDto,
    },
    ItemsLoaded {
        request_id: u64,
        epoch: Epoch,
        server: ServerIdentity,
        user: UserDto,
        page: ItemsResponse,
    },
    ItemsFailed {
        request_id: u64,
        epoch: Epoch,
        unsupported_filter: Option<ItemFilter>,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    /// One linked server's page of a linked read (FM-01). `tag` is the scope
    /// the page was requested under; `origin` is the server identity that
    /// actually answered, so a crossed reply is refused before the merge.
    LinkedPage {
        request_id: u64,
        epoch: Epoch,
        tag: ScopeTag,
        origin: ServerKey,
        #[allow(dead_code)] // FM-01: carried for upcoming origin-bound UI badge slice.
        server: ServerIdentity,
        page: ItemsResponse,
    },
    /// One linked server could not answer. Only that server's badge changes.
    LinkedPageFailed {
        request_id: u64,
        epoch: Epoch,
        tag: ScopeTag,
        error: linked::LinkedSearchError,
    },
    /// Every target of a linked read has answered or failed.
    LinkedReadFinished {
        #[allow(dead_code)] // FM-01: carried for upcoming request_id completion matching.
        request_id: u64,
        epoch: Epoch,
    },
    /// One cross-server watched/favorite target finished, after bounded retries.
    /// The app re-checks the request, profile and target generation before it
    /// records anything.
    LinkedSyncTargetFinished {
        request_id: u64,
        epoch: Epoch,
        profile: ProfileKey,
        server: ServerKey,
        generation: u64,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync matching/logging.
        origin_item_id: String,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync matching/logging.
        target_item_id: String,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync matching/logging.
        kind: UserDataKind,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync matching/logging.
        desired: bool,
        attempts: u8,
        result: linked_sync_executor::SyncTargetResult,
    },
    /// Every target of one cross-server write batch has answered.
    LinkedSyncFinished {
        request_id: u64,
        epoch: Epoch,
        profile: ProfileKey,
    },
    ItemDetailsLoaded {
        request_id: u64,
        epoch: Epoch,
        item: Box<BaseItemDto>,
    },
    ItemDetailsFailed {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        message: String,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    WatchedStateUpdated {
        request_id: u64,
        item_id: String,
        played: bool,
        user_data: Box<UserItemDataDto>,
    },
    WatchedStateFailed {
        request_id: u64,
        item_id: String,
        message: String,
    },
    FavoriteStateUpdated {
        request_id: u64,
        item_id: String,
        favorite: bool,
        user_data: Box<UserItemDataDto>,
    },
    FavoriteStateFailed {
        request_id: u64,
        item_id: String,
        message: String,
    },
    HomeRowLoaded {
        request_id: u64,
        epoch: Epoch,
        row: HomeRowKind,
        items: Vec<BaseItemDto>,
    },
    HomeRowFailed {
        request_id: u64,
        epoch: Epoch,
        row: HomeRowKind,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    HomeCatalogLoaded {
        request_id: u64,
        epoch: Epoch,
        data: HomeCatalogData,
    },
    HomeCatalogFailed {
        request_id: u64,
        epoch: Epoch,
        kind: HomeCatalogKind,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    LiveTvChannelsLoaded {
        request_id: u64,
        epoch: Epoch,
        page: LiveTvChannelPage,
    },
    LiveTvChannelsFailed {
        request_id: u64,
        epoch: Epoch,
        error_class: ErrorClass,
    },
    LiveTvSearchResultsLoaded {
        request_id: u64,
        epoch: Epoch,
        items: Vec<BaseItemDto>,
        start_index: u32,
        total_record_count: Option<u32>,
    },
    LiveTvSearchResultsFailed {
        request_id: u64,
        epoch: Epoch,
    },
    LiveTvProgramsLoaded {
        request_id: u64,
        epoch: Epoch,
        page: LiveTvProgramPage,
    },
    LiveTvProgramsFailed {
        request_id: u64,
        epoch: Epoch,
        error_class: ErrorClass,
    },
    SeriesSeasonsLoaded {
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        seasons: Vec<BaseItemDto>,
    },
    SeriesSeasonsFailed {
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        message: String,
    },
    SeriesEpisodesLoaded {
        request_id: u64,
        epoch: Epoch,
        season_id: String,
        episodes: Vec<BaseItemDto>,
    },
    SeriesEpisodesFailed {
        request_id: u64,
        epoch: Epoch,
        season_id: String,
        message: String,
    },
    /// The server answered a forgot-password request.
    ForgotPasswordFinished {
        request_id: u64,
        result: Result<jellyfin_api::ForgotPasswordResult, ErrorClass>,
    },
    /// A metadata dialog request finished.
    MetadataFinished {
        request_id: u64,
        result: Result<MetadataReply, ErrorClass>,
    },
    /// A metadata dialog preview, decoded. `None` when it could not be loaded.
    MetadataThumbnailLoaded {
        request_id: u64,
        image: Option<(u32, u32, Vec<u8>)>,
    },
    /// An administrator action on one item finished.
    ItemAdminFinished {
        request_id: u64,
        item_id: String,
        action: ItemAdminAction,
        result: Result<(), ErrorClass>,
    },
    /// Genre names and studios `(id, name)` for the library page's filters. Empty on failure.
    GenresLoaded {
        request_id: u64,
        epoch: Epoch,
        genres: Vec<String>,
        studios: Vec<(String, String)>,
    },
    /// The server's suggestions for the library page's Suggestions tab.
    LibrarySuggestionsLoaded {
        request_id: u64,
        epoch: Epoch,
        items: Vec<BaseItemDto>,
    },
    LibrarySuggestionsFailed {
        request_id: u64,
        epoch: Epoch,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    /// Episodes that have not premiered yet, for the series library's Upcoming tab.
    UpcomingEpisodesLoaded {
        request_id: u64,
        items: Vec<BaseItemDto>,
    },
    UpcomingEpisodesFailed {
        request_id: u64,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    /// Trickplay resolutions of the playing item's media source. Empty when it has none or on
    /// failure.
    TrickplayResolutionsLoaded {
        request_id: u64,
        item_id: String,
        resolutions: Vec<jellyfin_api::trickplay::TrickplayInfo>,
    },
    /// One trickplay sheet ready for texture upload, or `None` on failure.
    TrickplayTileLoaded {
        request_id: u64,
        item_id: String,
        image: Option<egui::ColorImage>,
    },
    /// Remote subtitle search results for the subtitle search dialog.
    RemoteSubtitlesLoaded {
        request_id: u64,
        result: Result<Vec<jellyfin_api::RemoteSubtitleInfo>, SubtitleRequestError>,
    },
    /// The server's languages for the subtitle search dialog. Empty on failure.
    SubtitleCulturesLoaded {
        request_id: u64,
        cultures: Vec<jellyfin_api::CultureDto>,
    },
    /// A remote subtitle was downloaded to the server. `files` are the new external text
    /// subtitles the worker copied to local files for the player (only when asked).
    RemoteSubtitleDownloaded {
        request_id: u64,
        item_id: String,
        result: Result<Vec<DownloadedSubtitle>, SubtitleRequestError>,
    },
    /// Lyrics of the track on screen. Empty when it has none or on failure.
    LyricsLoaded {
        request_id: u64,
        epoch: Epoch,
        lines: Vec<jellyfin_api::LyricLine>,
    },
    /// Trailers and special features of the item on screen. Empty on failure.
    ExtrasLoaded {
        request_id: u64,
        epoch: Epoch,
        extras: Vec<BaseItemDto>,
    },
    /// The episodes of the season an episode page belongs to. Empty on failure.
    SeasonSiblingsLoaded {
        request_id: u64,
        epoch: Epoch,
        episodes: Vec<BaseItemDto>,
    },
    /// Live TV recordings and scheduled timers.
    RecordingsLoaded {
        request_id: u64,
        result: Result<(Vec<BaseItemDto>, Vec<jellyfin_api::LiveTvTimer>), ErrorClass>,
    },
    /// A recording was scheduled or cancelled, or the server refused.
    TimerChanged {
        request_id: u64,
        result: Result<(), ErrorClass>,
    },
    /// A series' episodes in random order. Empty on failure.
    ShuffleLoaded {
        request_id: u64,
        episodes: Vec<BaseItemDto>,
    },
    /// The server's collections as `(id, name)`, for the card menu. Empty on failure.
    MenuCollectionsLoaded {
        request_id: u64,
        collections: Vec<(String, String)>,
    },
    /// The signed-in user's playlists as `(id, name)`, for the card menu. Empty on failure.
    UserPlaylistsLoaded {
        request_id: u64,
        playlists: Vec<(String, String)>,
    },
    /// The episode to play next in `series_id`. `None` when there is none or the request failed.
    SeriesNextUpLoaded {
        request_id: u64,
        series_id: String,
        episode: Option<Box<BaseItemDto>>,
    },
    /// The episodes either side of `episode_id`. Both are `None` when the request failed.
    AdjacentEpisodesLoaded {
        request_id: u64,
        epoch: Epoch,
        episode_id: String,
        previous: Option<Box<BaseItemDto>>,
        next: Option<Box<BaseItemDto>>,
    },
    MusicAlbumTracksLoaded {
        request_id: u64,
        epoch: Epoch,
        album_id: String,
        tracks: Vec<BaseItemDto>,
    },
    MusicAlbumTracksFailed {
        request_id: u64,
        epoch: Epoch,
        album_id: String,
        error_class: ErrorClass,
    },
    PlaylistItemsLoaded {
        request_id: u64,
        epoch: Epoch,
        playlist_id: String,
        entries: Vec<PlaylistEntry>,
    },
    PlaylistItemsFailed {
        request_id: u64,
        epoch: Epoch,
        playlist_id: String,
        error_class: ErrorClass,
    },
    PlaylistCandidatesLoaded {
        request_id: u64,
        items: Vec<BaseItemDto>,
    },
    PlaylistCandidatesFailed {
        request_id: u64,
        error_class: ErrorClass,
    },
    QueueItemsRestored {
        request_id: u64,
        epoch: Epoch,
        items: Vec<BaseItemDto>,
    },
    QueueItemsRestoreFailed {
        request_id: u64,
        epoch: Epoch,
        error_class: ErrorClass,
    },
    PlaylistCreated {
        request_id: u64,
        playlist_id: String,
        name: String,
    },
    PlaylistCreateFailed {
        request_id: u64,
        error_class: ErrorClass,
    },
    PlaylistMutationCompleted {
        request_id: u64,
        playlist_id: String,
        kind: PlaylistMutationKind,
    },
    PlaylistMutationFailed {
        request_id: u64,
        playlist_id: String,
        kind: PlaylistMutationKind,
        error_class: ErrorClass,
    },
    SimilarItemsLoaded {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        items: Vec<BaseItemDto>,
    },
    SimilarItemsFailed {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    /// Theme media for one detail page. An empty pair means the item has no theme.
    ThemeMediaLoaded {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        videos: Vec<BaseItemDto>,
        songs: Vec<BaseItemDto>,
    },
    /// A theme lookup failed silently; the detail page simply shows no Theme action.
    ThemeMediaFailed {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    PersonItemsLoaded {
        request_id: u64,
        epoch: Epoch,
        person_id: String,
        items: Vec<BaseItemDto>,
    },
    PersonItemsFailed {
        request_id: u64,
        epoch: Epoch,
        person_id: String,
        message: String,
    },
    PersonImageLoaded {
        request_id: u64,
        name: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    PersonImageFailed {
        request_id: u64,
    },
    PrimaryArtworkLoaded {
        request_id: u64,
        item_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    PrimaryArtworkFailed {
        request_id: u64,
    },
    /// The server has no primary image for this item/tag. Callers suppress further
    /// fetches for the same identity/tag instead of treating it as transient.
    PrimaryArtworkNotFound {
        request_id: u64,
    },
    PhotoThumbnailLoaded {
        request_id: u64,
        item_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    PhotoThumbnailFailed {
        request_id: u64,
        item_id: String,
    },
    PhotoFullSizeLoaded {
        request_id: u64,
        item_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    PhotoFullSizeFailed {
        request_id: u64,
        item_id: String,
    },
    BackdropArtworkLoaded {
        request_id: u64,
        item_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    LogoArtworkLoaded {
        generation: u64,
        item_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// No backdrop exists; callers should continue with the detail view's fallback artwork.
    BackdropArtworkUnavailable {
        request_id: u64,
        item_id: String,
    },
    BackdropArtworkFailed {
        request_id: u64,
        item_id: String,
    },
    CustomBackdropLoaded {
        request_id: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    CustomBackdropFailed {
        request_id: u64,
    },
    CharacterAvatarPackLoaded {
        request_id: u64,
        pack: String,
        paths: Vec<PathBuf>,
        missing: usize,
    },
    CharacterAvatarPackFailed {
        request_id: u64,
        message: String,
    },
    LiveTvLogoLoaded {
        request_id: u64,
        epoch: Epoch,
        channel_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    LiveTvLogoFailed {
        request_id: u64,
        epoch: Epoch,
        channel_id: String,
    },
    PlaybackInfoLoaded {
        request_id: u64,
        epoch: Epoch,
        response: PlaybackInfoResponse,
    },
    PlaybackInfoFailed {
        request_id: u64,
        epoch: Epoch,
        error_class: ErrorClass,
        retry_after: Option<std::time::Duration>,
    },
    PlaybackPrepared {
        request_id: u64,
        item_id: String,
        playback: Box<PreparedPlayback>,
    },
    /// External text subtitle files fetched asynchronously after playback preparation.
    PlaybackExternalSubtitlesLoaded {
        playback_generation: u64,
        item_id: String,
        subtitles: Vec<DownloadedSubtitle>,
    },
    /// A newly negotiated transcode relay for the active item's burned-in subtitle.
    PlaybackSubtitleReplacementPrepared {
        request_id: u64,
        playback_generation: u64,
        item_id: String,
        playback: Box<PreparedPlayback>,
    },
    /// Replacement negotiation failed; the active relay remains untouched.
    PlaybackSubtitleReplacementFailed {
        request_id: u64,
        playback_generation: u64,
        item_id: String,
    },
    /// A freshly negotiated relay for an explicit bitrate-cap change.
    PlaybackQualityPrepared {
        request_id: u64,
        playback_generation: u64,
        item_id: String,
        playback: Box<PreparedPlayback>,
    },
    /// Quality renegotiation failed; the active relay remains untouched.
    PlaybackQualityFailed {
        request_id: u64,
        playback_generation: u64,
        item_id: String,
        message: Option<String>,
    },
    /// Whether the Jellyfin X-Ray plugin answered its info endpoint (`GET /XRay/Info`).
    /// A 404 or any failure is reported as unavailable.
    XRaySupport {
        epoch: Epoch,
        available: bool,
    },
    /// The X-Ray timeline fetched for one media source. `None` when the server answered 404
    /// or the request failed; the player then shows no X-Ray controls.
    XRayTimelineLoaded {
        epoch: Epoch,
        request_id: u64,
        item_id: String,
        timeline: Option<XRayTimeline>,
    },
    /// Intro and outro segments for one item. Only sent when a skip setting is on (M2-08).
    MediaSegmentsLoaded {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        segments: Vec<kattri_client_core::segments::MediaSegment>,
    },
    /// The segments request failed. Not shown to the viewer: playback continues without skip.
    MediaSegmentsFailed {
        request_id: u64,
        epoch: Epoch,
    },
    /// A remote session command, parsed on the worker, that asks for this player action (M4-13).
    RemoteAction {
        action: LocalAction,
    },
    /// A command read from the session socket. The app maps it with the local volume maximum,
    /// which the worker does not know (M4-13).
    RemoteCommandReceived {
        command: RemoteCommand,
    },
    /// The session socket connected. Remote control needs capabilities advertised for the session
    /// record carrying that socket, so the app asks for a fresh advertisement on this event.
    SessionSocketConnected,
    /// The controllable-session list finished (FM-13). It carries display data only.
    RemoteSessionsLoaded {
        request_id: u64,
        result: Result<Vec<jellyfin_api::RemoteSession>, jellyfin_api::ErrorClass>,
    },
    /// One remote-control command finished for `target_session_id` (FM-13). This is never a
    /// local playback event: the worker sends no player intent for it.
    RemoteControlFinished {
        request_id: u64,
        target_session_id: String,
        result: Result<(), jellyfin_api::ErrorClass>,
    },
    /// A SyncPlay playback command from the joined group, read from the session socket. The app
    /// maps it with its group clock and echo guard (M4-11).
    SyncPlayCommandReceived {
        command: jellyfin_api::websocket::SyncPlayMessage,
    },
    /// Group membership, participant, and state updates read from the session socket.
    SyncPlayGroupUpdate {
        update: jellyfin_api::websocket::SyncPlayGroupUpdate,
    },
    SyncPlayGroupsLoaded {
        request_id: u64,
        groups: Vec<jellyfin_api::SyncPlayGroup>,
    },
    SyncPlayGroupsFailed {
        request_id: u64,
    },
    SyncPlayGroupCreated {
        request_id: u64,
        group: jellyfin_api::SyncPlayGroup,
    },
    SyncPlayGroupCreateFailed {
        request_id: u64,
    },
    /// A server clock reading for the SyncPlay clock estimate (M4-11). `sent_at` and
    /// `received_at` bracket the request on the worker's monotonic clock. The app converts
    /// them to its own clock. `server_ms` is the server's reply time in Unix milliseconds.
    ServerClockSampled {
        sent_at: std::time::Instant,
        received_at: std::time::Instant,
        server_ms: i64,
    },
    /// Outcome of a SyncPlay join or leave (M4-11). `request_id` is the command's.
    SyncPlayJoined {
        request_id: u64,
        epoch: Epoch,
        group_id: String,
    },
    SyncPlayJoinFailed {
        request_id: u64,
        epoch: Epoch,
    },
    SyncPlayLeft {
        request_id: u64,
        epoch: Epoch,
    },
    SyncPlayLeaveFailed {
        request_id: u64,
        epoch: Epoch,
    },
    /// The named REST operation returned success. This is not a group-readiness signal.
    SyncPlayActionAccepted {
        request_id: u64,
        action: SyncPlayAction,
    },
    SyncPlayActionFailed {
        request_id: u64,
        action: SyncPlayAction,
    },
    PlaybackPrepareFailed {
        request_id: u64,
        message: String,
    },
    PlaybackReportSent {
        request_id: u64,
    },
    PlaybackReportFailed {
        request_id: u64,
        message: String,
    },
    ResumeFailed {
        request_id: u64,
        retryable: bool,
        message: String,
    },
    ConnectionFailed {
        request_id: Option<u64>,
        message: String,
    },
    ReauthenticationRequired {
        request_id: u64,
        message: String,
    },
    /// Whether "stay signed in" can work here: the operating system's credential store opened.
    /// When it cannot, the sign-in form does not offer the option.
    SavedSignInAvailability {
        available: bool,
    },
    /// A start-up attempt to resume a saved sign-in found nothing usable. `expired` is true
    /// when a saved token existed and the server refused it (it was deleted). The UI goes back
    /// to the sign-in form; the first case is silent, the second says so.
    ResumeUnavailable {
        request_id: u64,
        expired: bool,
    },
    MetadataManagerLoaded {
        request_id: u64,
        epoch: Epoch,
        result: Result<jellyfin_api::ItemsResponse, jellyfin_api::ErrorClass>,
    },
    AccountPreferencesLoaded {
        request_id: u64,
        epoch: Epoch,
        saved: bool,
        result: Result<Option<jellyfin_api::AccountPreferences>, jellyfin_api::ErrorClass>,
    },
    QuickConnectAuthorized {
        request_id: u64,
        epoch: Epoch,
        approval: Result<bool, jellyfin_api::ErrorClass>,
    },
    QuickConnectAvailability {
        request_id: u64,
        enabled: bool,
    },
    /// Quick Connect issued a code for the user to approve on another device.
    QuickConnectCode {
        request_id: u64,
        code: String,
    },
    /// Quick Connect could not start. The message is safe to show.
    QuickConnectFailed {
        request_id: u64,
        message: String,
    },
    /// Result of one Quick Connect poll.
    QuickConnectPolled {
        request_id: u64,
        outcome: PollOutcome,
    },
    /// The download list after a command, or after a refresh. The rows hold no URLs or tokens.
    DownloadStartFinished {
        item_id: String,
        result: Result<Vec<downloads::DownloadRow>, String>,
    },
    DownloadsOpenFailed {
        message: String,
    },
    DownloadsUpdated {
        rows: Vec<downloads::DownloadRow>,
    },
    /// A committed download is cleared for local playback on this profile.
    ///
    /// No server session, credential or reporting metadata is involved: the path is the
    /// managed artifact inside the active profile's downloads folder. The owner is the saved
    /// server and user of the played row, and `request_id` is echoed from the Play press.
    DownloadPlayReady {
        request_id: u64,
        item_id: String,
        server_id: String,
        user_id: String,
        path: PathBuf,
        verification: Verification,
    },
    /// Offline playback was refused before the player was touched.
    DownloadPlayFailed {
        request_id: u64,
        item_id: String,
        message: String,
    },
    /// On-demand offline file verification finished without starting playback.
    DownloadVerified {
        request_id: u64,
        item_id: String,
        error: Option<String>,
    },
    /// A download command could not be carried out. The message is safe to show.
    DownloadFailed {
        message: String,
    },
    /// An offline watched/position edit was written durably before any network attempt.
    #[allow(dead_code)] // The offline playback UI lane consumes these events.
    PlayedOfflineRecorded {
        request_id: u64,
        item_id: String,
        played: bool,
        pending: usize,
        /// A corrupt outbox preserved aside when this command opened it.
        moved_aside: Option<String>,
    },
    /// A reconnect pass reconciled the active profile's outbox.
    #[allow(dead_code)] // The offline playback UI lane consumes these events.
    PlayedOfflineReconciled {
        request_id: u64,
        applied: Vec<kattri_client_core::played_offline::CommittedEdit>,
        reads: usize,
        mutations: usize,
        remaining: usize,
        /// Entries pending in other profiles or servers.
        other_pending: usize,
        blocked: usize,
        /// A corrupt outbox preserved aside when this pass opened it.
        moved_aside: Option<String>,
    },
    /// A record or reconcile command failed. A recorded edit stays on disk for retry.
    #[allow(dead_code)] // The offline playback UI lane consumes these events.
    PlayedOfflineFailed {
        request_id: u64,
        item_id: Option<String>,
        message: String,
    },
    /// One Requests & Manage command finished. It carries rows and already-safe
    /// error text, never a URL, header, or API key.
    MediaRequests {
        event: media_requests::MediaRequestsEvent,
    },
    /// The Requests & Manage clients were rebuilt from a new configuration.
    /// `services` says which ones are usable; the keys stay in the worker.
    MediaRequestsConfigured {
        request_id: u64,
        services: media_requests::ConfiguredServices,
    },
    /// One automatic same-origin companion service probe finished. It carries
    /// only which services are now usable; session credentials stay in the
    /// worker and are dropped when the session changes or signs out.
    ServiceBridgeDetected {
        request_id: u64,
        services: media_requests::ConfiguredServices,
    },
    /// Decoded external poster/backdrop artwork for Requests & Manage.
    ExternalArtworkLoaded {
        generation: u64,
        key: String,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    /// Fetching or decoding external Requests artwork failed.
    ExternalArtworkFailed {
        generation: u64,
        key: String,
    },
    /// The standalone external stream addon client was updated without touching
    /// Seerr, Radarr, or Sonarr.
    StreamAddonConfigured {
        request_id: u64,
        configured: bool,
    },
    /// A loopback capability URL from `jellyfin-playback-relay` is ready for
    /// a direct HTTP/HTTPS external stream. Carries no Jellyfin report metadata.
    ExternalStreamReady {
        generation: u64,
        title: String,
        relay_url: jellyfin_playback_relay::RelayPlaybackUrl,
        relay: jellyfin_playback_relay::RelayHandle,
    },
    /// Starting the relay for an external direct HTTP/HTTPS stream failed.
    ExternalStreamFailed {
        generation: u64,
        message: String,
    },
}
impl WorkerEvent {
    /// The session generation this event belongs to, when it is session-scoped.
    ///
    /// The app drops an event whose epoch is not the live one before matching, so a result from an
    /// abandoned session cannot touch state. Events that are not session-scoped return `None` and
    /// are never dropped by that boundary.
    pub(crate) fn session_epoch(&self) -> Option<Epoch> {
        match self {
            Self::ItemsLoaded { epoch, .. }
            | Self::ItemsFailed { epoch, .. }
            | Self::LinkedPage { epoch, .. }
            | Self::LinkedPageFailed { epoch, .. }
            | Self::LinkedReadFinished { epoch, .. }
            | Self::LinkedSyncTargetFinished { epoch, .. }
            | Self::LinkedSyncFinished { epoch, .. }
            | Self::ItemDetailsLoaded { epoch, .. }
            | Self::ItemDetailsFailed { epoch, .. }
            | Self::PlaybackInfoLoaded { epoch, .. }
            | Self::PlaybackInfoFailed { epoch, .. }
            | Self::QueueItemsRestored { epoch, .. }
            | Self::QueueItemsRestoreFailed { epoch, .. }
            | Self::SyncPlayJoined { epoch, .. }
            | Self::SyncPlayJoinFailed { epoch, .. }
            | Self::SyncPlayLeft { epoch, .. }
            | Self::SyncPlayLeaveFailed { epoch, .. }
            | Self::HomeRowLoaded { epoch, .. }
            | Self::HomeRowFailed { epoch, .. }
            | Self::HomeCatalogLoaded { epoch, .. }
            | Self::HomeCatalogFailed { epoch, .. }
            | Self::SeriesSeasonsLoaded { epoch, .. }
            | Self::SeriesSeasonsFailed { epoch, .. }
            | Self::SeriesEpisodesLoaded { epoch, .. }
            | Self::SeriesEpisodesFailed { epoch, .. }
            | Self::GenresLoaded { epoch, .. }
            | Self::LibrarySuggestionsLoaded { epoch, .. }
            | Self::LibrarySuggestionsFailed { epoch, .. }
            | Self::PersonItemsLoaded { epoch, .. }
            | Self::PersonItemsFailed { epoch, .. }
            | Self::SimilarItemsLoaded { epoch, .. }
            | Self::SimilarItemsFailed { epoch, .. }
            | Self::PlaylistItemsLoaded { epoch, .. }
            | Self::PlaylistItemsFailed { epoch, .. }
            | Self::XRaySupport { epoch, .. }
            | Self::XRayTimelineLoaded { epoch, .. }
            | Self::TranscriptLoaded { epoch, .. }
            | Self::MediaSegmentsLoaded { epoch, .. }
            | Self::MediaSegmentsFailed { epoch, .. }
            | Self::AdjacentEpisodesLoaded { epoch, .. }
            | Self::MusicAlbumTracksLoaded { epoch, .. }
            | Self::MusicAlbumTracksFailed { epoch, .. }
            | Self::ExtrasLoaded { epoch, .. }
            | Self::LyricsLoaded { epoch, .. }
            | Self::SeasonSiblingsLoaded { epoch, .. }
            | Self::ThemeMediaLoaded { epoch, .. }
            | Self::ThemeMediaFailed { epoch, .. }
            | Self::LiveTvChannelsLoaded { epoch, .. }
            | Self::LiveTvChannelsFailed { epoch, .. }
            | Self::LiveTvSearchResultsLoaded { epoch, .. }
            | Self::LiveTvSearchResultsFailed { epoch, .. }
            | Self::MetadataManagerLoaded { epoch, .. }
            | Self::AccountPreferencesLoaded { epoch, .. }
            | Self::QuickConnectAuthorized { epoch, .. }
            | Self::LiveTvProgramsLoaded { epoch, .. }
            | Self::LiveTvProgramsFailed { epoch, .. }
            | Self::LiveTvLogoLoaded { epoch, .. }
            | Self::LiveTvLogoFailed { epoch, .. } => (*epoch != Epoch::NONE).then_some(*epoch),
            _ => None,
        }
    }
}

/// A Quick Connect request in flight. The secret stays inside the worker; the UI only
/// sees the short code.
struct QuickConnectSession {
    request_id: u64,
    client: JellyfinClient,
    request: QuickConnectRequest,
    identity: ServerIdentity,
}

pub(crate) enum AdminUserOperation {
    Create {
        name: String,
        password: Zeroizing<String>,
    },
    Rename {
        user_id: String,
        name: String,
    },
    PolicyPatch {
        user_id: String,
        changes: AdminUserPolicyChanges,
    },
    Delete {
        user_id: String,
    },
}

impl AdminUserOperation {
    fn kind(&self) -> AdminUserMutationKind {
        match self {
            Self::Create { .. } => AdminUserMutationKind::Create,
            Self::Rename { .. } => AdminUserMutationKind::Rename,
            Self::PolicyPatch { .. } => AdminUserMutationKind::PolicyPatch,
            Self::Delete { .. } => AdminUserMutationKind::Delete,
        }
    }

    pub(crate) fn within_bounds(&self) -> bool {
        match self {
            Self::Create { name, password } => {
                valid_admin_user_name(name)
                    && !password.is_empty()
                    && password.len() <= MAX_ADMIN_USER_PASSWORD_BYTES
            }
            Self::Rename { user_id, name } => {
                valid_admin_user_id(user_id) && valid_admin_user_name(name)
            }
            Self::PolicyPatch { user_id, changes } => {
                valid_admin_user_id(user_id) && !admin_user_policy_changes_empty(changes)
            }
            Self::Delete { user_id } => valid_admin_user_id(user_id),
        }
    }
}

fn valid_admin_user_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_ADMIN_USER_NAME_BYTES
        && !name.chars().any(char::is_control)
}

fn valid_admin_user_id(user_id: &str) -> bool {
    if user_id.len() == 32 {
        return user_id
            .chars()
            .all(|character| character.is_ascii_hexdigit());
    }
    user_id.len() == MAX_ADMIN_USER_ID_BYTES
        && user_id
            .chars()
            .enumerate()
            .all(|(index, character)| match index {
                8 | 13 | 18 | 23 => character == '-',
                _ => character.is_ascii_hexdigit(),
            })
}

fn admin_user_policy_changes_empty(changes: &AdminUserPolicyChanges) -> bool {
    changes.is_administrator.is_none()
        && changes.is_hidden.is_none()
        && changes.is_disabled.is_none()
        && changes.enable_media_playback.is_none()
        && changes.enable_remote_access.is_none()
}

fn user_may_manage_admin_users(user: &UserDto) -> bool {
    user.is_administrator()
}

#[cfg(test)]
mod admin_user_command_tests {
    use super::*;
    use jellyfin_api::UserPolicy;

    const USER_ID: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3302";

    #[test]
    fn user_commands_reject_unbounded_or_unaddressable_inputs_before_queueing() {
        assert!(
            AdminUserOperation::Create {
                name: "Riley".to_owned(),
                password: Zeroizing::new("secret".to_owned()),
            }
            .within_bounds()
        );
        assert!(
            AdminUserOperation::Rename {
                user_id: USER_ID.to_owned(),
                name: "Renamed".to_owned(),
            }
            .within_bounds()
        );
        assert!(
            !AdminUserOperation::Delete {
                user_id: "not-a-user-id".to_owned(),
            }
            .within_bounds()
        );
        assert!(
            !AdminUserOperation::Create {
                name: " ".to_owned(),
                password: Zeroizing::new("secret".to_owned()),
            }
            .within_bounds()
        );
        assert!(
            !AdminUserOperation::Create {
                name: "Riley".to_owned(),
                password: Zeroizing::new("x".repeat(MAX_ADMIN_USER_PASSWORD_BYTES + 1)),
            }
            .within_bounds()
        );
        assert!(
            !AdminUserOperation::PolicyPatch {
                user_id: USER_ID.to_owned(),
                changes: AdminUserPolicyChanges::default(),
            }
            .within_bounds()
        );
    }

    #[test]
    fn user_management_authorization_requires_an_explicit_administrator_policy() {
        let admin = UserDto {
            id: "admin".to_owned(),
            name: "Admin".to_owned(),
            server_id: None,
            policy: Some(UserPolicy {
                is_administrator: true,
                ..UserPolicy::default()
            }),
        };
        let missing_policy = UserDto {
            policy: None,
            ..admin.clone()
        };
        let ordinary_user = UserDto {
            policy: Some(UserPolicy::default()),
            ..admin.clone()
        };

        assert!(user_may_manage_admin_users(&admin));
        assert!(!user_may_manage_admin_users(&missing_policy));
        assert!(!user_may_manage_admin_users(&ordinary_user));
    }
}

pub(crate) enum WorkerCommand {
    ReadTranscript {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        stream: jellyfin_api::ItemSubtitleStream,
    },
    CheckServer {
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    },
    Connect {
        request_id: u64,
        server_url: String,
        username: String,
        password: Zeroizing<String>,
        allow_insecure_remote_http: bool,
        saved: SavedSignInRequest,
    },
    /// Ask whether the credential store can keep a sign-in.
    ProbeSavedSignIn,
    /// Sign in again with the token saved by an earlier "stay signed in" sign-in.
    ResumeSignIn {
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
        saved: SavedSignInRequest,
    },
    FetchItems {
        request_id: u64,
        /// The session generation this request belongs to; echoed on the result.
        epoch: Epoch,
        query: ItemQuery,
    },
    /// A read fanned out over linked servers (FM-01). Each target carries its
    /// own scope tag, saved sign-in scope and optional library id. The worker
    /// resumes each saved session for this command only, so no second server
    /// can disturb the active session.
    LinkedRead {
        request_id: u64,
        /// The app's active session generation; echoed on every event. The
        /// per-server scope is inside each target's tag.
        epoch: Epoch,
        term: String,
        start_index: u32,
        limit: u32,
        include_item_types: Vec<String>,
        targets: Vec<linked::LinkedServerTarget>,
    },
    /// Cross-server watched/favorite writes planned from a merged item after
    /// the origin write succeeded. Each target carries its own saved sign-in
    /// scope and verified equivalent item id; production stays gated off.
    LinkedSyncWrite {
        request_id: u64,
        epoch: Epoch,
        profile: ProfileKey,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync dispatch.
        origin: ServerKey,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync dispatch.
        origin_item_id: String,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync dispatch.
        kind: UserDataKind,
        #[allow(dead_code)] // FM-03: carried for gated cross-server sync dispatch.
        desired: bool,
        targets: Vec<linked_sync_executor::SyncTargetRequest>,
    },
    /// The server's suggestions for the user's movies library (`GET /Items/Suggestions`).
    ListLibrarySuggestions {
        request_id: u64,
        epoch: Epoch,
        library_id: String,
    },
    /// Episodes that have not premiered yet (`GET /Shows/Upcoming`).
    ListUpcomingEpisodes {
        request_id: u64,
    },
    RestoreQueueItems {
        request_id: u64,
        epoch: Epoch,
        item_ids: Vec<String>,
    },
    GetItem {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    SetPlayed {
        request_id: u64,
        item_id: String,
        played: bool,
    },
    /// Persist an offline watched/position edit for the active profile.
    PlayedOfflineRecord {
        request_id: u64,
        outbox_path: PathBuf,
        /// The scope captured when the edit was made, not re-derived later.
        scope: OutboxScope,
        item_id: String,
        played: bool,
        position_ticks: Option<i64>,
    },
    /// Reconcile the active profile's durable outbox with the server.
    PlayedOfflineReconcile {
        request_id: u64,
        outbox_path: PathBuf,
        /// The scope captured when the pass was requested.
        scope: OutboxScope,
    },
    SetFavorite {
        request_id: u64,
        item_id: String,
        favorite: bool,
    },
    LoadDashboard {
        request_id: u64,
    },
    RefreshAllLibraries {
        request_id: u64,
    },
    StartScheduledTask {
        request_id: u64,
        task_id: String,
    },
    RestartServer {
        request_id: u64,
    },
    ShutdownServer {
        request_id: u64,
    },
    SendSessionMessage {
        request_id: u64,
        session_id: String,
        header: String,
        text: String,
    },
    RevokeDevice {
        request_id: u64,
        device_id: String,
    },
    ResetAdminUserPassword {
        request_id: u64,
        generation: u64,
        user_id: String,
        new_password: Zeroizing<String>,
    },
    LoadAdminUsers {
        request_id: u64,
        generation: u64,
    },
    AdminUserMutation {
        request_id: u64,
        generation: u64,
        operation: AdminUserOperation,
    },
    DownloadsOpen {
        dir: PathBuf,
    },
    DownloadsList,
    DownloadStart {
        item_id: String,
    },
    DownloadPause {
        item_id: String,
    },
    DownloadResume {
        item_id: String,
    },
    DownloadPlay {
        request_id: u64,
        item_id: String,
        /// The saved owner of the row. Only used while signed out: a live session's owner
        /// is authoritative and the row owner is never substituted for it.
        row_owner: Option<DownloadOwner>,
    },
    DownloadVerify {
        request_id: u64,
        item_id: String,
        row_owner: Option<DownloadOwner>,
    },
    LoadHomeRow {
        request_id: u64,
        epoch: Epoch,
        row: HomeRowKind,
    },
    LoadHomeCatalog {
        request_id: u64,
        epoch: Epoch,
        kind: HomeCatalogKind,
    },
    LoadLiveTvChannels {
        request_id: u64,
        epoch: Epoch,
        start_index: u32,
        limit: u32,
    },
    SearchLiveTvChannels {
        request_id: u64,
        epoch: Epoch,
        term: String,
        start_index: u32,
        limit: u32,
    },
    LoadLiveTvPrograms {
        request_id: u64,
        epoch: Epoch,
        window: GuideWindow,
        channel_ids: Vec<String>,
    },
    ListSeasons {
        request_id: u64,
        epoch: Epoch,
        series_id: String,
    },
    ListMediaSegments {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    /// Ask once per sign-in whether the X-Ray plugin is installed.
    CheckXRaySupport {
        epoch: Epoch,
    },
    /// Fetch the X-Ray timeline of the active media source.
    LoadXRayTimeline {
        epoch: Epoch,
        request_id: u64,
        item_id: String,
    },
    RemoteSessionMessage {
        message: String,
        max_volume_percent: u32,
    },
    /// List the sessions this user may control (FM-13).
    ListRemoteSessions {
        request_id: u64,
    },
    /// Send one command to another session (FM-13).
    RemoteControl {
        request_id: u64,
        target_session_id: String,
        action: RemoteControlAction,
    },
    /// Advertise this client's remote-control capabilities again for the current session. The
    /// server ties capabilities to a session record and a reconnected socket can be a new record,
    /// so the app asks for this after the socket connects, not only at sign-in.
    AdvertiseCapabilities,
    SyncPlayJoin {
        request_id: u64,
        epoch: Epoch,
        group_id: String,
    },
    SyncPlayList {
        request_id: u64,
    },
    SyncPlayCreate {
        request_id: u64,
        group_name: String,
    },
    SyncPlayLeave {
        request_id: u64,
        epoch: Epoch,
    },
    SyncPlaySetNewQueue {
        request_id: u64,
        queue: Box<SyncPlayNewQueue>,
    },
    SyncPlayReady {
        request_id: u64,
        status: Box<jellyfin_api::SyncPlayPlaybackStatus>,
    },
    SyncPlayBuffering {
        request_id: u64,
        status: Box<jellyfin_api::SyncPlayPlaybackStatus>,
    },
    SyncPlayStop {
        request_id: u64,
    },
    SyncPlaySend {
        request_id: u64,
        command: SyncPlayCommand,
    },
    ListEpisodes {
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        season_id: String,
    },
    GetAdjacentEpisodes {
        canon: bool,
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        episode_id: String,
    },
    GetSeriesNextUp {
        canon: bool,
        request_id: u64,
        series_id: String,
    },
    ListUserPlaylists {
        request_id: u64,
    },
    ListGenres {
        request_id: u64,
        epoch: Epoch,
        parent_id: Option<String>,
        item_types: Option<Vec<String>>,
    },
    ItemAdmin {
        request_id: u64,
        item_id: String,
        action: ItemAdminAction,
        /// The box set for [`ItemAdminAction::AddToCollection`].
        collection_id: Option<String>,
    },
    ListMenuCollections {
        request_id: u64,
    },
    Metadata {
        request_id: u64,
        item_id: String,
        op: MetadataOp,
    },
    MetadataThumbnail {
        request_id: u64,
        source: ThumbnailSource,
    },
    ShuffleSeries {
        request_id: u64,
        series_id: String,
    },
    LoadRecordings {
        request_id: u64,
    },
    ListSeasonSiblings {
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        season: i32,
    },
    ListExtras {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    GetLyrics {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    GetTrickplayResolutions {
        request_id: u64,
        item_id: String,
        media_source_id: Option<String>,
    },
    GetTrickplayTile {
        request_id: u64,
        item_id: String,
        media_source_id: Option<String>,
        width: u32,
        sheet: u32,
    },
    SearchRemoteSubtitles {
        request_id: u64,
        item_id: String,
        language: String,
    },
    ListSubtitleCultures {
        request_id: u64,
    },
    DownloadRemoteSubtitle {
        request_id: u64,
        item_id: String,
        subtitle_id: String,
        /// Copy the new subtitle to a local file so the playing video can load it.
        for_player: bool,
    },
    ChangeTimer {
        request_id: u64,
        change: TimerChange,
    },
    ListMusicAlbumTracks {
        request_id: u64,
        epoch: Epoch,
        album_id: String,
    },
    ListPlaylistItems {
        request_id: u64,
        epoch: Epoch,
        playlist_id: String,
    },
    LoadPlaylistCandidates {
        request_id: u64,
    },
    CreatePlaylist {
        request_id: u64,
        name: String,
    },
    AddPlaylistItems {
        request_id: u64,
        playlist_id: String,
        item_ids: Vec<String>,
    },
    RemovePlaylistEntry {
        request_id: u64,
        playlist_id: String,
        entry_id: String,
    },
    MovePlaylistEntry {
        request_id: u64,
        playlist_id: String,
        entry_id: String,
        new_index: u32,
    },
    ListSimilar {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        limit: u32,
    },
    ThemeMedia {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    },
    ListPersonItems {
        request_id: u64,
        epoch: Epoch,
        person_id: String,
        limit: u32,
    },
    GetPersonArtwork {
        request_id: u64,
        name: String,
        tag: Option<String>,
    },
    GetChapterArtwork {
        request_id: u64,
        item_id: String,
        index: usize,
        tag: String,
    },
    GetPrimaryArtwork {
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
    },
    LoadPhotoThumbnail {
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
        photo_index: usize,
        visible: bool,
    },
    LoadPhotoFullSize {
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
        photo_index: usize,
        visible: bool,
    },
    GetBackdropArtwork {
        request_id: u64,
        item_id: String,
        ambient: bool,
    },
    GetLogoArtwork {
        generation: u64,
        item_id: String,
        logo_target_id: String,
        image_tag: Option<String>,
    },
    LoadCustomBackdrop {
        request_id: u64,
        path: PathBuf,
    },
    SaveCachedAmbient {
        path: PathBuf,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    FetchCharacterAvatarPack {
        request_id: u64,
        pack: String,
    },
    GetLiveTvLogo {
        request_id: u64,
        epoch: Epoch,
        channel_id: String,
        image_tag: String,
    },
    PlaybackInfo {
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        is_audio: bool,
        request: Box<PlaybackInfoRequest>,
    },
    PreparePlayback {
        request_id: u64,
        negotiation_id: u64,
        item_id: String,
        source_index: usize,
        play_method: PlayMethod,
        start_time_ticks: Option<i64>,
        /// Burn the selected subtitle into a server transcode (settings `subtitles.burn_in`).
        burn_in_subtitles: bool,
        subtitle_stream_index_override: Option<Option<i32>>,
        live_device_profile: Option<Box<DeviceProfile>>,
        live_tune_started_at: Option<std::time::Instant>,
    },
    ReplaceTranscodedSubtitle {
        request_id: u64,
        playback_generation: u64,
        negotiation_id: u64,
        item_id: String,
        source_index: usize,
        subtitle_stream_index: Option<i32>,
        start_time_ticks: Option<i64>,
    },
    /// Renegotiate the active item under a new bitrate cap.
    ChangeQuality {
        request_id: u64,
        change: QualityChange,
    },
    CloseLiveStream {
        live_stream_id: String,
    },
    ReportPlayback {
        request_id: u64,
        action: PlaybackReportAction,
    },
    QuickConnectStart {
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    },
    LoadMetadataManager {
        request_id: u64,
        epoch: Epoch,
        query: Box<jellyfin_api::ItemQuery>,
    },
    LoadAccountPreferences {
        request_id: u64,
        epoch: Epoch,
        /// Preferences to write before reading back. `None` only reads.
        save: Option<Box<jellyfin_api::AccountPreferences>>,
    },
    AuthorizeQuickConnect {
        request_id: u64,
        epoch: Epoch,
        code: zeroize::Zeroizing<String>,
    },
    CheckQuickConnect {
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    },
    QuickConnectPoll {
        request_id: u64,
    },
    ForgotPassword {
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
        username: String,
    },
    QuickConnectAuthenticate {
        request_id: u64,
        saved: SavedSignInRequest,
    },
    QuickConnectCancel {
        request_id: u64,
    },
    Disconnect {
        forget_saved: bool,
    },
    ApplyUpdate {
        request_id: u64,
        job: Box<ApplyJob>,
    },
    RollbackUpdate {
        request_id: u64,
        store_dir: PathBuf,
    },
    ReconcileUpdate {
        store_dir: PathBuf,
        running_version: String,
    },
    MarkUpdateHealthy {
        store_dir: PathBuf,
        running_version: String,
    },
    CheckLatestRelease {
        request_id: u64,
        channel: kattri_settings::UpdateChannel,
    },
    InstallRelease {
        request_id: u64,
        version: String,
        download_url: String,
        sha256_url: Option<String>,
        profile_name: Option<String>,
    },
    /// One Requests & Manage action or list load.
    MediaRequests {
        command: media_requests::MediaRequestsCommand,
    },
    /// Replace the Seerr/Radarr/Sonarr clients. The keys move into the worker.
    ConfigureMediaRequests {
        request_id: u64,
        config: media_requests::MediaRequestsConfig,
    },
    /// Ask the authenticated server whether a companion plugin can proxy
    /// Radarr and/or Sonarr for locally unconfigured services.
    DetectServiceBridge {
        request_id: u64,
        allow_radarr: bool,
        allow_sonarr: bool,
    },
    /// Fetch and decode a bounded external poster/backdrop image for Requests & Manage.
    LoadExternalArtwork {
        generation: u64,
        key: String,
        url: String,
    },
    /// Replace only the external stream addon client without touching Seerr/Radarr/Sonarr.
    ConfigureStreamAddon {
        request_id: u64,
        config: Option<media_requests::StreamAddonAccess>,
    },
    /// Start an isolated loopback relay for a direct HTTP/HTTPS external stream.
    /// Upstream URLs and proxy headers stay inside Rust and never touch libmpv directly.
    StartExternalStream {
        generation: u64,
        title: String,
        url: zeroize::Zeroizing<String>,
        headers: Vec<(String, zeroize::Zeroizing<String>)>,
    },
    /// Resolve the magnet in the embedded engine and hand its local URL
    /// to the playback relay without Jellyfin watch reporting.
    StartTorrentStream {
        generation: u64,
        title: String,
        magnet_or_hash: zeroize::Zeroizing<String>,
        file_idx: Option<u32>,
    },
    Shutdown,
}

impl ApiWorker {
    #[cfg(test)]
    pub(crate) fn queued_for_test() -> Self {
        let (_sender, receiver) = mpsc::channel(EVENT_CAPACITY);
        Self {
            commands: Arc::new(CommandQueue::default()),
            events: Mutex::new(receiver),
            thread: None,
            #[cfg(feature = "photo-counters")]
            photo_decode_counters: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_event_sender_for_test() -> (Self, mpsc::Sender<WorkerEvent>) {
        let (sender, receiver) = mpsc::channel(EVENT_CAPACITY);
        (
            Self {
                commands: Arc::new(CommandQueue::default()),
                events: Mutex::new(receiver),
                thread: None,
                #[cfg(feature = "photo-counters")]
                photo_decode_counters: Default::default(),
            },
            sender,
        )
    }

    /// Drains commands queued by the app so a headless test can assert the exact request.
    #[cfg(test)]
    pub(crate) fn take_commands_for_test(&self) -> Vec<WorkerCommand> {
        self.commands.take_commands_for_test()
    }

    pub fn new(ctx: egui::Context, tls: ClientTlsFiles) -> std::io::Result<Self> {
        let commands = Arc::new(CommandQueue::default());
        let worker_commands = commands.clone();
        let (event_tx, event_rx) = mpsc::channel(EVENT_CAPACITY);
        #[cfg(feature = "photo-counters")]
        let photo_decode_counters = kattri_client_core::photo_grid::DecodeCounters::default();
        let sink = WorkerSink {
            sender: event_tx,
            ctx,
            decoders: Arc::new(Semaphore::new(2)),
            authentication_expired: Arc::new(AtomicBool::new(false)),
            session_scope: None,
            remote_socket: true,
            server_clock: true,
            saved_sign_in: SavedSignInStore::os(),
            subtitle_tasks: Arc::new(Mutex::new(Vec::new())),
            #[cfg(feature = "photo-counters")]
            photo_decode_counters: photo_decode_counters.clone(),
        };
        let device_id = crate::device_id::load_for_process()?;
        let thread = std::thread::Builder::new()
            .name("jellyfin-api-worker".into())
            .spawn(move || run_worker(worker_commands, sink, device_id, tls))?;
        Ok(Self {
            commands,
            events: Mutex::new(event_rx),
            thread: Some(thread),
            #[cfg(feature = "photo-counters")]
            photo_decode_counters,
        })
    }

    pub fn connect(
        &self,
        request_id: u64,
        server_url: String,
        username: String,
        password: Zeroizing<String>,
        allow_insecure_remote_http: bool,
        saved: SavedSignInRequest,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::Connect {
            request_id,
            server_url,
            username,
            password,
            allow_insecure_remote_http,
            saved,
        })
    }

    /// Ask whether "stay signed in" can work on this machine. Answers with
    /// `SavedSignInAvailability`.
    pub(crate) fn probe_saved_sign_in(&self) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ProbeSavedSignIn)
    }

    pub(crate) fn check_xray_support(&self, epoch: Epoch) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::CheckXRaySupport { epoch })
    }

    pub(crate) fn load_xray_timeline(
        &self,
        epoch: Epoch,
        request_id: u64,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadXRayTimeline {
            epoch,
            request_id,
            item_id,
        })
    }

    /// Sign in with the token saved earlier for this profile and server, if there is one.
    /// Answers with the same events as `connect`, or `ResumeUnavailable`.
    pub(crate) fn resume_sign_in(
        &self,
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
        saved: SavedSignInRequest,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ResumeSignIn {
            request_id,
            server_url,
            allow_insecure_remote_http,
            saved,
        })
    }

    pub(crate) fn check_server(
        &self,
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::CheckServer {
            request_id,
            server_url,
            allow_insecure_remote_http,
        })
    }

    pub fn fetch_items(
        &self,
        request_id: u64,
        epoch: Epoch,
        query: ItemQuery,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::FetchItems {
            request_id,
            epoch,
            query,
        })
    }

    /// Fan one catalog read out over linked servers (FM-01).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn linked_read(
        &self,
        request_id: u64,
        epoch: Epoch,
        term: String,
        start_index: u32,
        limit: u32,
        include_item_types: Vec<String>,
        targets: Vec<linked::LinkedServerTarget>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LinkedRead {
            request_id,
            epoch,
            term,
            start_index,
            limit,
            include_item_types,
            targets,
        })
    }

    /// Send one planned cross-server write batch. The caller has already
    /// verified the origin write and built each target from the merged group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn linked_sync_write(
        &self,
        request_id: u64,
        epoch: Epoch,
        profile: ProfileKey,
        origin: ServerKey,
        origin_item_id: String,
        kind: UserDataKind,
        desired: bool,
        targets: Vec<linked_sync_executor::SyncTargetRequest>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LinkedSyncWrite {
            request_id,
            epoch,
            profile,
            origin,
            origin_item_id,
            kind,
            desired,
            targets,
        })
    }

    pub(crate) fn restore_queue_items(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_ids: Vec<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RestoreQueueItems {
            request_id,
            epoch,
            item_ids,
        })
    }

    pub fn get_item(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetItem {
            request_id,
            epoch,
            item_id,
        })
    }

    pub(crate) fn set_played(
        &self,
        request_id: u64,
        item_id: String,
        played: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SetPlayed {
            request_id,
            item_id,
            played,
        })
    }

    /// Persist one offline watched/position edit. It is written before any network use.
    // The offline playback UI lane is the caller; this lane delivers the worker surface.
    #[allow(dead_code)]
    pub(crate) fn played_offline_record(
        &self,
        request_id: u64,
        outbox_path: PathBuf,
        scope: OutboxScope,
        item_id: String,
        played: bool,
        position_ticks: Option<i64>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::PlayedOfflineRecord {
            request_id,
            outbox_path,
            scope,
            item_id,
            played,
            position_ticks,
        })
    }

    /// Reconcile the active profile's durable outbox after a reconnect.
    // The offline playback UI lane triggers this after a successful sign-in or reconnect.
    #[allow(dead_code)]
    pub(crate) fn played_offline_reconcile(
        &self,
        request_id: u64,
        outbox_path: PathBuf,
        scope: OutboxScope,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::PlayedOfflineReconcile {
            request_id,
            outbox_path,
            scope,
        })
    }

    pub(crate) fn set_favorite(
        &self,
        request_id: u64,
        item_id: String,
        favorite: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SetFavorite {
            request_id,
            item_id,
            favorite,
        })
    }

    /// Opens the profile's download folder. Later download commands use the manager it opens.
    pub(crate) fn download_open(&self, dir: PathBuf) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::DownloadsOpen { dir })
    }

    pub(crate) fn download_list(&self) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::DownloadsList)
    }

    pub(crate) fn download_start(&self, item_id: String) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::DownloadStart { item_id })
    }

    /// Sends a play, pause or resume the user chose on the Downloads page. `request_id` is the
    /// app's id for this press; only Play echoes it back.
    pub(crate) fn download_intent(
        &self,
        intent: &DownloadIntent,
        request_id: u64,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(downloads::command_for_intent(intent, request_id))
    }

    /// Read-only admin dashboard reads (M4-22). The result arrives as `DashboardLoaded`.
    pub fn load_dashboard(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::LoadDashboard { request_id })
    }

    /// Trigger a scan of all libraries. The result arrives as `AdminActionFinished`.
    pub fn refresh_all_libraries(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::RefreshAllLibraries { request_id })
    }

    /// Start one scheduled task by ID. The result arrives as `AdminActionFinished`.
    pub fn start_scheduled_task(
        &self,
        request_id: u64,
        task_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::StartScheduledTask {
            request_id,
            task_id,
        })
    }

    /// Request a server restart. The result arrives as `AdminActionFinished`.
    pub fn restart_server(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::RestartServer { request_id })
    }

    /// Request a server shutdown. The result arrives as `AdminActionFinished`.
    pub fn shutdown_server(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ShutdownServer { request_id })
    }

    /// Send a toast message to an active session. The result arrives as `AdminActionFinished`.
    pub fn send_session_message(
        &self,
        request_id: u64,
        session_id: String,
        header: String,
        text: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SendSessionMessage {
            request_id,
            session_id,
            header,
            text,
        })
    }

    /// Revoke and delete a registered device. The result arrives as `AdminActionFinished`.
    pub fn revoke_device(
        &self,
        request_id: u64,
        device_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RevokeDevice {
            request_id,
            device_id,
        })
    }

    /// Reset or update a user's password. The result arrives as `AdminActionFinished`.
    pub fn reset_admin_user_password(
        &self,
        request_id: u64,
        generation: u64,
        user_id: String,
        new_password: Zeroizing<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ResetAdminUserPassword {
            request_id,
            generation,
            user_id,
            new_password,
        })
    }

    /// Explicit read for the administration user-management subview.
    pub(crate) fn load_admin_users(
        &self,
        request_id: u64,
        generation: u64,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadAdminUsers {
            request_id,
            generation,
        })
    }

    /// Submit one bounded user-management mutation on the ordered control lane.
    pub(crate) fn mutate_admin_user(
        &self,
        request_id: u64,
        generation: u64,
        operation: AdminUserOperation,
    ) -> Result<(), WorkerSubmitError> {
        if !operation.within_bounds() {
            return Err(WorkerSubmitError::Busy);
        }
        self.commands.send(WorkerCommand::AdminUserMutation {
            request_id,
            generation,
            operation,
        })
    }

    pub fn load_home_row(
        &self,
        request_id: u64,
        epoch: Epoch,
        row: HomeRowKind,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadHomeRow {
            request_id,
            epoch,
            row,
        })
    }

    pub fn load_home_catalog(
        &self,
        request_id: u64,
        epoch: Epoch,
        kind: HomeCatalogKind,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadHomeCatalog {
            request_id,
            epoch,
            kind,
        })
    }

    pub fn load_live_tv_channels(
        &self,
        request_id: u64,
        epoch: Epoch,
        start_index: u32,
        limit: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadLiveTvChannels {
            request_id,
            epoch,
            start_index,
            limit,
        })
    }

    pub(crate) fn search_live_tv_channels(
        &self,
        request_id: u64,
        epoch: Epoch,
        term: String,
        start_index: u32,
        limit: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SearchLiveTvChannels {
            request_id,
            epoch,
            term,
            start_index,
            limit,
        })
    }

    pub fn load_live_tv_programs(
        &self,
        request_id: u64,
        epoch: Epoch,
        window: GuideWindow,
        channel_ids: Vec<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadLiveTvPrograms {
            request_id,
            epoch,
            window,
            channel_ids,
        })
    }

    pub(crate) fn list_seasons(
        &self,
        request_id: u64,
        epoch: Epoch,
        series_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListSeasons {
            request_id,
            epoch,
            series_id,
        })
    }

    pub(crate) fn read_transcript(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        stream: jellyfin_api::ItemSubtitleStream,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ReadTranscript {
            request_id,
            epoch,
            item_id,
            stream,
        })
    }

    pub(crate) fn list_media_segments(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListMediaSegments {
            request_id,
            epoch,
            item_id,
        })
    }

    /// Ask the worker to advertise remote-control capabilities again for the current session.
    /// The session socket calls this after it connects, because a reconnect can carry a new
    /// session record on the server that starts without capabilities.
    pub fn advertise_capabilities(&self) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::AdvertiseCapabilities)
    }

    /// Queue one inbound remote session message for parsing on the worker (M4-13).
    pub fn remote_session_message(
        &self,
        message: String,
        max_volume_percent: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RemoteSessionMessage {
            message,
            max_volume_percent,
        })
    }

    /// Ask for the sessions this user may control (FM-13). The answer is `RemoteSessionsLoaded`.
    pub(crate) fn list_remote_sessions(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ListRemoteSessions { request_id })
    }

    /// Send one command to another session (FM-13). The answer is `RemoteControlFinished`;
    /// the command never queues local playback.
    pub(crate) fn remote_control(
        &self,
        request_id: u64,
        target_session_id: String,
        action: RemoteControlAction,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RemoteControl {
            request_id,
            target_session_id,
            action,
        })
    }

    pub(crate) fn sync_play_join(
        &self,
        request_id: u64,
        epoch: Epoch,
        group_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SyncPlayJoin {
            request_id,
            epoch,
            group_id,
        })
    }

    pub(crate) fn sync_play_list(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::SyncPlayList { request_id })
    }

    pub(crate) fn sync_play_create(
        &self,
        request_id: u64,
        group_name: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SyncPlayCreate {
            request_id,
            group_name,
        })
    }

    pub(crate) fn sync_play_leave(
        &self,
        request_id: u64,
        epoch: Epoch,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::SyncPlayLeave { request_id, epoch })
    }

    /// Replace the group queue. The queue is bounded before it enters the worker's control lane.
    pub(crate) fn sync_play_set_new_queue(
        &self,
        request_id: u64,
        item_ids: Vec<String>,
        playing_item_position: i32,
        start_position_ticks: i64,
    ) -> Result<(), WorkerSubmitError> {
        if item_ids.len() > MAX_SYNCPLAY_QUEUE_ITEMS
            || item_ids.iter().any(|item_id| item_id.len() > 36)
        {
            return Err(WorkerSubmitError::Busy);
        }
        self.commands.send(WorkerCommand::SyncPlaySetNewQueue {
            request_id,
            queue: Box::new(SyncPlayNewQueue {
                item_ids,
                playing_item_position,
                start_position_ticks,
            }),
        })
    }

    pub(crate) fn sync_play_ready(
        &self,
        request_id: u64,
        status: jellyfin_api::SyncPlayPlaybackStatus,
    ) -> Result<(), WorkerSubmitError> {
        if status.when.len() > 64 || status.playlist_item_id.len() > 36 {
            return Err(WorkerSubmitError::Busy);
        }
        self.commands.send(WorkerCommand::SyncPlayReady {
            request_id,
            status: Box::new(status),
        })
    }

    pub(crate) fn sync_play_buffering(
        &self,
        request_id: u64,
        status: jellyfin_api::SyncPlayPlaybackStatus,
    ) -> Result<(), WorkerSubmitError> {
        if status.when.len() > 64 || status.playlist_item_id.len() > 36 {
            return Err(WorkerSubmitError::Busy);
        }
        self.commands.send(WorkerCommand::SyncPlayBuffering {
            request_id,
            status: Box::new(status),
        })
    }

    pub(crate) fn sync_play_stop(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::SyncPlayStop { request_id })
    }

    /// Send a local pause, unpause or seek to the joined group (M4-11). A refusal is logged by
    /// the worker, since no group is joined to report it against.
    pub(crate) fn sync_play_command(
        &self,
        request_id: u64,
        command: SyncPlayCommand,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SyncPlaySend {
            request_id,
            command,
        })
    }

    pub(crate) fn list_episodes(
        &self,
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        season_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListEpisodes {
            request_id,
            epoch,
            series_id,
            season_id,
        })
    }

    pub(crate) fn get_adjacent_episodes(
        &self,
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        episode_id: String,
        canon: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetAdjacentEpisodes {
            canon,
            request_id,
            epoch,
            series_id,
            episode_id,
        })
    }

    pub(crate) fn item_admin(
        &self,
        request_id: u64,
        item_id: String,
        action: ItemAdminAction,
        collection_id: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ItemAdmin {
            request_id,
            item_id,
            action,
            collection_id,
        })
    }

    pub(crate) fn metadata(
        &self,
        request_id: u64,
        item_id: String,
        op: MetadataOp,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::Metadata {
            request_id,
            item_id,
            op,
        })
    }

    pub(crate) fn metadata_thumbnail(
        &self,
        request_id: u64,
        source: ThumbnailSource,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::MetadataThumbnail { request_id, source })
    }

    pub(crate) fn get_trickplay_resolutions(
        &self,
        request_id: u64,
        item_id: String,
        media_source_id: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetTrickplayResolutions {
            request_id,
            item_id,
            media_source_id,
        })
    }

    pub(crate) fn get_trickplay_tile(
        &self,
        request_id: u64,
        item_id: String,
        media_source_id: Option<String>,
        width: u32,
        sheet: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetTrickplayTile {
            request_id,
            item_id,
            media_source_id,
            width,
            sheet,
        })
    }

    pub(crate) fn search_remote_subtitles(
        &self,
        request_id: u64,
        item_id: String,
        language: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SearchRemoteSubtitles {
            request_id,
            item_id,
            language,
        })
    }

    pub(crate) fn list_subtitle_cultures(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ListSubtitleCultures { request_id })
    }

    pub(crate) fn download_remote_subtitle(
        &self,
        request_id: u64,
        item_id: String,
        subtitle_id: String,
        for_player: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::DownloadRemoteSubtitle {
            request_id,
            item_id,
            subtitle_id,
            for_player,
        })
    }

    pub(crate) fn get_lyrics(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetLyrics {
            request_id,
            epoch,
            item_id,
        })
    }

    pub(crate) fn list_extras(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListExtras {
            request_id,
            epoch,
            item_id,
        })
    }

    pub(crate) fn list_season_siblings(
        &self,
        request_id: u64,
        epoch: Epoch,
        series_id: String,
        season: i32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListSeasonSiblings {
            request_id,
            epoch,
            series_id,
            season,
        })
    }

    pub(crate) fn load_recordings(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::LoadRecordings { request_id })
    }

    pub(crate) fn change_timer(
        &self,
        request_id: u64,
        change: TimerChange,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ChangeTimer { request_id, change })
    }

    pub(crate) fn shuffle_series(
        &self,
        request_id: u64,
        series_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ShuffleSeries {
            request_id,
            series_id,
        })
    }

    pub(crate) fn list_menu_collections(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ListMenuCollections { request_id })
    }

    pub(crate) fn list_genres(
        &self,
        request_id: u64,
        epoch: Epoch,
        parent_id: Option<String>,
        item_types: Option<Vec<String>>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListGenres {
            request_id,
            epoch,
            parent_id,
            item_types,
        })
    }

    pub(crate) fn list_library_suggestions(
        &self,
        request_id: u64,
        epoch: Epoch,
        library_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListLibrarySuggestions {
            request_id,
            epoch,
            library_id,
        })
    }

    pub(crate) fn list_upcoming_episodes(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ListUpcomingEpisodes { request_id })
    }

    pub(crate) fn list_user_playlists(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ListUserPlaylists { request_id })
    }

    pub(crate) fn get_series_next_up(
        &self,
        request_id: u64,
        series_id: String,
        canon: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetSeriesNextUp {
            canon,
            request_id,
            series_id,
        })
    }

    pub(crate) fn list_music_album_tracks(
        &self,
        request_id: u64,
        epoch: Epoch,
        album_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListMusicAlbumTracks {
            request_id,
            epoch,
            album_id,
        })
    }

    pub(crate) fn list_playlist_items(
        &self,
        request_id: u64,
        epoch: Epoch,
        playlist_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListPlaylistItems {
            request_id,
            epoch,
            playlist_id,
        })
    }

    pub(crate) fn load_playlist_candidates(
        &self,
        request_id: u64,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::LoadPlaylistCandidates { request_id })
    }

    pub(crate) fn create_playlist(
        &self,
        request_id: u64,
        name: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::CreatePlaylist { request_id, name })
    }

    pub(crate) fn add_playlist_items(
        &self,
        request_id: u64,
        playlist_id: String,
        item_ids: Vec<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::AddPlaylistItems {
            request_id,
            playlist_id,
            item_ids,
        })
    }

    pub(crate) fn remove_playlist_entry(
        &self,
        request_id: u64,
        playlist_id: String,
        entry_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RemovePlaylistEntry {
            request_id,
            playlist_id,
            entry_id,
        })
    }

    pub(crate) fn move_playlist_entry(
        &self,
        request_id: u64,
        playlist_id: String,
        entry_id: String,
        new_index: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::MovePlaylistEntry {
            request_id,
            playlist_id,
            entry_id,
            new_index,
        })
    }

    pub(crate) fn list_similar(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        limit: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListSimilar {
            request_id,
            epoch,
            item_id,
            limit,
        })
    }

    /// Ask for an item's theme videos and songs. The reply is silent when it fails.
    pub(crate) fn theme_media(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ThemeMedia {
            request_id,
            epoch,
            item_id,
        })
    }

    pub(crate) fn list_person_items(
        &self,
        request_id: u64,
        epoch: Epoch,
        person_id: String,
        limit: u32,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ListPersonItems {
            request_id,
            epoch,
            person_id,
            limit,
        })
    }

    pub(crate) fn get_person_artwork(
        &self,
        request_id: u64,
        name: String,
        tag: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetPersonArtwork {
            request_id,
            name,
            tag,
        })
    }

    pub(crate) fn get_chapter_artwork(
        &self,
        request_id: u64,
        item_id: String,
        index: usize,
        tag: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetChapterArtwork {
            request_id,
            item_id,
            index,
            tag,
        })
    }

    pub fn get_primary_artwork(
        &self,
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetPrimaryArtwork {
            request_id,
            item_id,
            image_tag,
        })
    }

    pub(crate) fn load_photo_thumbnail(
        &self,
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
        photo_index: usize,
        visible: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadPhotoThumbnail {
            request_id,
            item_id,
            image_tag,
            photo_index,
            visible,
        })
    }

    pub(crate) fn load_photo_full_size(
        &self,
        request_id: u64,
        item_id: String,
        image_tag: Option<String>,
        photo_index: usize,
        visible: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadPhotoFullSize {
            request_id,
            item_id,
            image_tag,
            photo_index,
            visible,
        })
    }

    /// Cancel only queued or active photo image work matching these request IDs.
    /// Queued jobs are removed immediately; active jobs are aborted by the scheduler,
    /// dropping their HTTP/decode future. Completion events already delivered remain
    /// subject to the UI's request-ID stale-result check.
    pub fn cancel_photo_image_requests(
        &self,
        request_ids: Vec<u64>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.cancel_photo_image_requests(request_ids)
    }

    #[cfg(feature = "photo-counters")]
    pub(crate) fn photo_decode_counters(&self) -> kattri_client_core::photo_grid::DecodeSnapshot {
        self.photo_decode_counters.snapshot()
    }

    #[cfg(feature = "photo-counters")]
    pub(crate) fn record_photo_decode_request(&self) {
        self.photo_decode_counters.record_request();
    }

    #[cfg(feature = "photo-counters")]
    pub(crate) fn record_photo_decode_cancellations(&self, count: usize) {
        self.photo_decode_counters.record_cancelled(count);
    }

    pub fn get_backdrop_artwork(
        &self,
        request_id: u64,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetBackdropArtwork {
            request_id,
            item_id,
            ambient: false,
        })
    }

    pub fn get_ambient_backdrop_artwork(
        &self,
        request_id: u64,
        item_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetBackdropArtwork {
            request_id,
            item_id,
            ambient: true,
        })
    }

    pub fn get_logo_artwork(
        &self,
        generation: u64,
        item_id: String,
        logo_target_id: String,
        image_tag: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetLogoArtwork {
            generation,
            item_id,
            logo_target_id,
            image_tag,
        })
    }

    pub fn load_custom_backdrop(
        &self,
        request_id: u64,
        path: PathBuf,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::LoadCustomBackdrop { request_id, path })
    }

    pub fn save_cached_ambient(
        &self,
        path: PathBuf,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::SaveCachedAmbient {
            path,
            width,
            height,
            rgba,
        })
    }

    pub fn fetch_character_avatar_pack(
        &self,
        request_id: u64,
        pack: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::FetchCharacterAvatarPack { request_id, pack })
    }

    pub(crate) fn get_live_tv_logo(
        &self,
        request_id: u64,
        epoch: Epoch,
        channel_id: String,
        image_tag: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::GetLiveTvLogo {
            request_id,
            epoch,
            channel_id,
            image_tag,
        })
    }

    pub fn playback_info(
        &self,
        request_id: u64,
        epoch: Epoch,
        item_id: String,
        is_audio: bool,
        request: PlaybackInfoRequest,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::PlaybackInfo {
            request_id,
            epoch,
            item_id,
            is_audio,
            request: Box::new(request),
        })
    }

    pub fn prepare_playback(
        &self,
        request_id: u64,
        negotiation_id: u64,
        item_id: String,
        source_index: usize,
        play_method: PlayMethod,
        start: PlaybackStartOptions,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::PreparePlayback {
            request_id,
            negotiation_id,
            item_id,
            source_index,
            play_method,
            start_time_ticks: start.start_time_ticks,
            burn_in_subtitles: start.burn_in_subtitles,
            subtitle_stream_index_override: start.subtitle_stream_index_override,
            live_device_profile: None,
            live_tune_started_at: None,
        })
    }

    pub fn replace_transcoded_subtitle(
        &self,
        request_id: u64,
        replacement: BurnInSubtitleReplacement,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ReplaceTranscodedSubtitle {
                request_id,
                playback_generation: replacement.playback_generation,
                negotiation_id: replacement.negotiation_id,
                item_id: replacement.item_id,
                source_index: replacement.source_index,
                subtitle_stream_index: replacement.subtitle_stream_index,
                start_time_ticks: replacement.start_time_ticks,
            })
    }

    pub fn change_quality(
        &self,
        request_id: u64,
        change: QualityChange,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ChangeQuality { request_id, change })
    }

    pub fn tune_live_tv_channel(
        &self,
        request_id: u64,
        channel_id: String,
        device_profile: &DeviceProfile,
        tune_started_at: std::time::Instant,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::PreparePlayback {
            request_id,
            negotiation_id: 0,
            item_id: channel_id,
            source_index: 0,
            play_method: PlayMethod::DirectPlay,
            start_time_ticks: None,
            burn_in_subtitles: false,
            subtitle_stream_index_override: None,
            live_device_profile: Some(Box::new(device_profile.clone())),
            live_tune_started_at: Some(tune_started_at),
        })
    }

    pub(crate) fn close_live_stream(
        &self,
        live_stream_id: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::CloseLiveStream { live_stream_id })
    }

    pub fn report_playback_action(
        &self,
        request_id: u64,
        action: PlaybackReportAction,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ReportPlayback { request_id, action })
    }

    pub fn disconnect(&self) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::Disconnect { forget_saved: true })
    }

    pub(crate) fn disconnect_keep_saved(&self) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::Disconnect {
            forget_saved: false,
        })
    }

    /// Queue a verified update for the file work. Runs on the worker, never the UI thread.
    pub(crate) fn apply_update(
        &self,
        request_id: u64,
        job: ApplyJob,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ApplyUpdate {
            request_id,
            job: Box::new(job),
        })
    }

    /// Reconcile the update journal once on startup without blocking the UI thread.
    pub(crate) fn reconcile_update_startup(
        &self,
        store_dir: PathBuf,
        running_version: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ReconcileUpdate {
            store_dir,
            running_version,
        })
    }

    /// Record that the running build stayed healthy for the startup window.
    pub(crate) fn mark_update_healthy(
        &self,
        store_dir: PathBuf,
        running_version: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::MarkUpdateHealthy {
            store_dir,
            running_version,
        })
    }

    /// Queue a manual informational release metadata check.
    pub(crate) fn check_latest_release(
        &self,
        request_id: u64,
        channel: kattri_settings::UpdateChannel,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::CheckLatestRelease {
            request_id,
            channel,
        })
    }

    /// Download, verify, and launch a GitHub Release installer.
    pub(crate) fn install_release(
        &self,
        request_id: u64,
        version: String,
        download_url: String,
        sha256_url: Option<String>,
        profile_name: Option<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::InstallRelease {
            request_id,
            version,
            download_url,
            sha256_url,
            profile_name,
        })
    }

    /// Queue a rollback. Only the user asking for it reaches this.
    pub(crate) fn rollback_update(
        &self,
        request_id: u64,
        store_dir: PathBuf,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::RollbackUpdate {
            request_id,
            store_dir,
        })
    }

    pub(crate) fn quick_connect_start(
        &self,
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::QuickConnectStart {
            request_id,
            server_url,
            allow_insecure_remote_http,
        })
    }

    pub(crate) fn load_metadata_manager(
        &self,
        request_id: u64,
        epoch: Epoch,
        query: jellyfin_api::ItemQuery,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadMetadataManager {
            request_id,
            epoch,
            query: Box::new(query),
        })
    }
    /// Read the account preferences, optionally writing `save` first and reading back the result.
    pub(crate) fn load_account_preferences(
        &self,
        request_id: u64,
        epoch: Epoch,
        save: Option<Box<jellyfin_api::AccountPreferences>>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadAccountPreferences {
            request_id,
            epoch,
            save,
        })
    }

    pub(crate) fn authorize_quick_connect(
        &self,
        request_id: u64,
        epoch: Epoch,
        code: zeroize::Zeroizing<String>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::AuthorizeQuickConnect {
            request_id,
            epoch,
            code,
        })
    }

    pub(crate) fn check_quick_connect(
        &self,
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::CheckQuickConnect {
            request_id,
            server_url,
            allow_insecure_remote_http,
        })
    }

    pub(crate) fn forgot_password(
        &self,
        request_id: u64,
        server_url: String,
        allow_insecure_remote_http: bool,
        username: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::ForgotPassword {
            request_id,
            server_url,
            allow_insecure_remote_http,
            username,
        })
    }

    pub(crate) fn quick_connect_poll(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::QuickConnectPoll { request_id })
    }

    pub(crate) fn quick_connect_authenticate(
        &self,
        request_id: u64,
        saved: SavedSignInRequest,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::QuickConnectAuthenticate { request_id, saved })
    }

    pub(crate) fn quick_connect_cancel(&self, request_id: u64) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::QuickConnectCancel { request_id })
    }

    /// Queue one Requests & Manage action or list load.
    pub(crate) fn send_media_requests(
        &self,
        command: media_requests::MediaRequestsCommand,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::MediaRequests { command })
    }

    /// Replace the Seerr/Radarr/Sonarr clients. The app keeps only indicators.
    // Settings integration is the first non-test caller; until then the bridge
    // is exercised by its unit tests.
    #[allow(dead_code)]
    pub(crate) fn configure_media_requests(
        &self,
        request_id: u64,
        config: media_requests::MediaRequestsConfig,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ConfigureMediaRequests { request_id, config })
    }

    /// Probe the same-origin companion service bridge off the UI thread.
    pub(crate) fn detect_service_bridge(
        &self,
        request_id: u64,
        allow_radarr: bool,
        allow_sonarr: bool,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::DetectServiceBridge {
            request_id,
            allow_radarr,
            allow_sonarr,
        })
    }

    /// Queue a bounded external artwork fetch (TMDB poster/backdrop or local MediaCover).
    pub(crate) fn load_external_artwork(
        &self,
        generation: u64,
        key: String,
        url: String,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::LoadExternalArtwork {
            generation,
            key,
            url,
        })
    }

    /// Start an embedded loopback torrent stream.
    pub(crate) fn start_torrent_stream(
        &self,
        generation: u64,
        title: String,
        magnet_or_hash: zeroize::Zeroizing<String>,
        file_idx: Option<u32>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::StartTorrentStream {
            generation,
            title,
            magnet_or_hash,
            file_idx,
        })
    }

    /// Replace only the external stream addon client without wiping Seerr/Radarr/Sonarr.
    pub(crate) fn configure_stream_addon(
        &self,
        request_id: u64,
        config: Option<media_requests::StreamAddonAccess>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands
            .send(WorkerCommand::ConfigureStreamAddon { request_id, config })
    }

    /// Start an isolated loopback relay for a direct HTTP/HTTPS external stream.
    pub(crate) fn start_external_stream(
        &self,
        generation: u64,
        title: String,
        url: zeroize::Zeroizing<String>,
        headers: Vec<(String, zeroize::Zeroizing<String>)>,
    ) -> Result<(), WorkerSubmitError> {
        self.commands.send(WorkerCommand::StartExternalStream {
            generation,
            title,
            url,
            headers,
        })
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        let mut events = self.events.lock().ok()?;
        for _ in 0..EVENT_CAPACITY {
            match events.try_recv().ok()? {
                WorkerEvent::SessionScoped { epoch, event } => {
                    if self.commands.current_session(epoch) {
                        return Some(*event);
                    }
                }
                event => return Some(event),
            }
        }
        None
    }
    /// Cancel obsolete read-only work after its UI loading/request IDs are reset.
    pub(crate) fn cancel_reads(&self) {
        self.commands.cancel_reads();
    }

    pub(crate) fn cancel_navigation_reads(&self) {
        self.commands.cancel_navigation_reads();
    }

    pub(crate) fn cancel_home_rows(&self, rows: &[HomeRowKind]) {
        self.commands.cancel_home_rows(rows);
    }

    /// Flush accepted ordered work for at most two seconds, then report any
    /// abandoned commands. An interrupted mutation's server outcome is unknown.
    pub fn shutdown(&mut self) -> WorkerShutdownReport {
        let _ = self.commands.send(WorkerCommand::Shutdown);
        if let Ok(events) = self.events.get_mut() {
            events.close();
            while events.try_recv().is_ok() {}
        }
        let report = match self.thread.take() {
            Some(thread) => thread.join().unwrap_or(WorkerShutdownReport {
                abandoned_commands: 0,
                worker_panicked: true,
            }),
            None => WorkerShutdownReport::default(),
        };
        if report.abandoned_commands != 0 || report.worker_panicked {
            tracing::warn!(
                abandoned_commands = report.abandoned_commands,
                worker_panicked = report.worker_panicked,
                "network worker closed with unfinished ordered work; server outcomes may be unknown"
            );
        }
        report
    }
}

/// Upper bound for a configured CA, certificate or key file. PEM bundles are small.
const MAX_TLS_FILE_BYTES: u64 = 1024 * 1024;

fn read_tls_file(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|_| "Could not read the configured TLS file.".to_owned())?;
    if metadata.len() > MAX_TLS_FILE_BYTES {
        return Err("The configured TLS file is larger than 1 MiB.".to_owned());
    }
    std::fs::read(path).map_err(|_| "Could not read the configured TLS file.".to_owned())
}

/// The optional CA bundle and combined client identity PEM.
type ClientTlsPem = (Option<Vec<u8>>, Option<Vec<u8>>);

/// Load the CA bundle and the client identity for this worker thread. A certificate without a
/// key (or the reverse) is refused rather than silently ignored.
fn client_tls_pem() -> Result<ClientTlsPem, String> {
    CLIENT_TLS.with(|slot| {
        let tls = slot.borrow();
        let custom_ca = tls.custom_ca.as_deref().map(read_tls_file).transpose()?;
        let identity = match (tls.client_cert.as_deref(), tls.client_key.as_deref()) {
            (Some(cert), Some(key)) => {
                let mut pem = read_tls_file(cert)?;
                pem.extend_from_slice(&read_tls_file(key)?);
                Some(pem)
            }
            (None, None) => None,
            _ => {
                return Err("Set both the client certificate and its key, or neither.".to_owned());
            }
        };
        Ok((custom_ca, identity))
    })
}

/// Builds a client for `server_url`. The error text is safe to show.
fn build_client(
    server_url: &str,
    allow_insecure_remote_http: bool,
    device_id: &str,
) -> Result<JellyfinClient, String> {
    let mut config = ClientConfig::new(
        server_url,
        "Jetfin",
        std::env::consts::OS,
        device_id,
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|error| error.to_string())?;
    // The sign-in form enables HTTP. Linked background targets retain their own policy.
    if allow_insecure_remote_http {
        config = config.with_insecure_remote_http();
    }
    let (custom_ca, identity) = client_tls_pem()?;
    if let Some(pem) = custom_ca {
        config = config.with_custom_ca_pem(pem);
    }
    if let Some(pem) = identity {
        config = config.with_client_identity_pem(pem);
    }
    JellyfinClient::new(config).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tls_file_tests {
    use super::{CLIENT_TLS, ClientTlsFiles, MAX_TLS_FILE_BYTES, client_tls_pem};
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kattri-tls-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_certificate_without_its_key_is_refused() {
        let dir = scratch("pair");
        let cert = dir.join("cert.pem");
        std::fs::write(&cert, b"cert-pem").expect("cert");
        CLIENT_TLS.with(|slot| {
            *slot.borrow_mut() = ClientTlsFiles {
                custom_ca: None,
                client_cert: Some(cert),
                client_key: None,
            };
        });
        assert!(client_tls_pem().is_err());
        CLIENT_TLS.with(|slot| *slot.borrow_mut() = crate::worker::ClientTlsFiles::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_in_http_does_not_override_linked_target_policy() {
        assert!(super::build_client("http://media.lan:8096/jf", false, "device").is_err());
        assert!(super::build_client("http://media.lan:8096/jf", true, "device").is_ok());
    }

    #[test]
    fn build_client_refuses_url_credentials_without_echoing_them() {
        let error = super::build_client("http://user:hunter2@media.lan:8096", true, "device")
            .expect_err("credentials in URL are refused");
        assert!(!error.contains("hunter2"));
        assert!(!error.contains("user:"));
    }

    #[test]
    fn ca_and_identity_pem_are_combined_and_bounded() {
        let dir = scratch("combine");
        let ca = dir.join("ca.pem");
        let cert = dir.join("cert.pem");
        let key = dir.join("key.pem");
        std::fs::write(&ca, b"ca-pem").expect("ca");
        std::fs::write(&cert, b"cert-pem").expect("cert");
        std::fs::write(&key, b"key-pem").expect("key");
        CLIENT_TLS.with(|slot| {
            *slot.borrow_mut() = ClientTlsFiles {
                custom_ca: Some(ca.clone()),
                client_cert: Some(cert.clone()),
                client_key: Some(key.clone()),
            };
        });
        let (loaded_ca, identity) = client_tls_pem().expect("tls");
        assert_eq!(loaded_ca.as_deref(), Some(&b"ca-pem"[..]));
        assert_eq!(identity.as_deref(), Some(&b"cert-pemkey-pem"[..]));

        let big = dir.join("big.pem");
        std::fs::write(&big, vec![0_u8; MAX_TLS_FILE_BYTES as usize + 1]).expect("big");
        CLIENT_TLS.with(|slot| {
            *slot.borrow_mut() = ClientTlsFiles {
                custom_ca: Some(big),
                client_cert: None,
                client_key: None,
            };
        });
        assert!(client_tls_pem().is_err());

        CLIENT_TLS.with(|slot| *slot.borrow_mut() = crate::worker::ClientTlsFiles::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn sign_in_error_message(error: &ApiError, authenticating: bool) -> String {
    match error {
        ApiError::Tls => {
            "Secure connection failed. Check the server certificate and TLS settings.".into()
        }
        ApiError::Unreachable => {
            "Could not reach the Jellyfin server. Check its address and your network.".into()
        }
        ApiError::Timeout => "The Jellyfin server did not respond in time.".into(),
        ApiError::InsecureRemoteTransport => error.to_string(),
        ApiError::HttpStatus(status) if status.as_u16() == 404 && !authenticating => {
            "Server not found at this address.".into()
        }
        ApiError::ReauthenticationRequired if authenticating => {
            "Sign-in failed. Check your username and password.".into()
        }
        ApiError::HttpStatus(status) if status.as_u16() == 401 && authenticating => {
            "Sign-in failed. Check your username and password.".into()
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod public_identity_tests {
    use super::PublicSystemInfo;

    fn identity(
        product_name: Option<&str>,
        id: Option<&str>,
        server_name: Option<&str>,
    ) -> PublicSystemInfo {
        PublicSystemInfo {
            server_name: server_name.map(str::to_owned),
            version: None,
            product_name: product_name.map(str::to_owned),
            id: id.map(str::to_owned),
        }
    }

    #[test]
    fn generic_json_with_only_id_and_name_is_rejected() {
        assert!(!identity(None, Some("fixture"), Some("Test")).has_jellyfin_identity());
        assert!(
            !identity(Some("Other Server"), Some("fixture"), Some("Test")).has_jellyfin_identity()
        );
        assert!(!identity(Some("Jellyfin Server"), Some(""), Some("Test")).has_jellyfin_identity());
        assert!(
            !identity(Some("Jellyfin Server"), Some("fixture"), Some(" ")).has_jellyfin_identity()
        );
    }

    #[test]
    fn jellyfin_public_identity_is_accepted() {
        for product in ["Jellyfin", "Jellyfin Server"] {
            assert!(identity(Some(product), Some("fixture"), Some("Test")).has_jellyfin_identity());
        }
    }
}

#[cfg(test)]
mod sign_in_error_tests {
    use super::sign_in_error_message;
    use jellyfin_api::ApiError;

    #[test]
    fn connection_and_authentication_failures_have_plain_language_messages() {
        assert!(sign_in_error_message(&ApiError::Tls, false).contains("certificate"));
        assert!(sign_in_error_message(&ApiError::Unreachable, false).contains("Could not reach"));
        assert!(sign_in_error_message(&ApiError::Timeout, false).contains("did not respond"));
        assert!(
            sign_in_error_message(&ApiError::InsecureRemoteTransport, false).contains("Plain HTTP")
        );
        assert_eq!(
            sign_in_error_message(&ApiError::ReauthenticationRequired, true),
            "Sign-in failed. Check your username and password."
        );
    }
}

/// Maps one Quick Connect status request to the poll outcome the state machine expects.
/// A 404 means the code expired or was never issued.
fn quick_connect_outcome(result: Result<QuickConnectStatus, ApiError>) -> PollOutcome {
    match result {
        Ok(QuickConnectStatus::Pending) => PollOutcome::Pending,
        Ok(QuickConnectStatus::Authorized) => PollOutcome::Authorized,
        Err(ApiError::HttpStatus(status)) if status.as_u16() == 404 => PollOutcome::NotFound,
        Err(_) => PollOutcome::Error,
    }
}

impl Drop for ApiWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[derive(Clone)]
struct WorkerSink {
    sender: mpsc::Sender<WorkerEvent>,
    ctx: egui::Context,
    decoders: Arc<Semaphore>,
    authentication_expired: Arc<AtomicBool>,
    session_scope: Option<Epoch>,
    /// Whether a sign-in opens the remote-control socket (M4-13). Test sinks leave it off:
    /// the loopback fixtures in worker tests count every request they receive.
    remote_socket: bool,
    /// Whether sign-in starts the server clock sampler (M4-11). Test sinks leave it off for
    /// the same reason as `remote_socket`.
    server_clock: bool,
    /// Where "stay signed in" tokens go. Test sinks use no store unless a test injects one.
    saved_sign_in: SavedSignInStore,
    /// Abort handles for detached playback-subtitle downloads, tagged by playback generation.
    subtitle_tasks: Arc<Mutex<Vec<(u64, tokio::task::AbortHandle)>>>,
    #[cfg(feature = "photo-counters")]
    photo_decode_counters: kattri_client_core::photo_grid::DecodeCounters,
}

impl WorkerSink {
    fn for_request(&self, epoch: Epoch) -> Self {
        Self {
            authentication_expired: Arc::new(AtomicBool::new(false)),
            session_scope: Some(epoch),
            ..self.clone()
        }
    }

    fn authentication_expired(&self) -> bool {
        self.authentication_expired.load(Ordering::Acquire)
    }

    #[cfg(test)]
    fn for_test(sender: mpsc::Sender<WorkerEvent>) -> Self {
        Self {
            sender,
            ctx: egui::Context::default(),
            decoders: Arc::new(Semaphore::new(2)),
            authentication_expired: Arc::new(AtomicBool::new(false)),
            session_scope: None,
            remote_socket: false,
            server_clock: false,
            saved_sign_in: SavedSignInStore::off(),
            subtitle_tasks: Arc::new(Mutex::new(Vec::new())),
            #[cfg(feature = "photo-counters")]
            photo_decode_counters: Default::default(),
        }
    }

    fn cancel_subtitle_tasks(&self) {
        if let Ok(mut tasks) = self.subtitle_tasks.lock() {
            for (_, handle) in tasks.drain(..) {
                handle.abort();
            }
        }
    }

    // Finished downloads need no abort handle; dropping them here keeps the
    // vec bounded by live downloads instead of growing with every playback.
    fn prune_finished_subtitle_tasks(&self) {
        if let Ok(mut tasks) = self.subtitle_tasks.lock() {
            tasks.retain(|(_, handle)| !handle.is_finished());
        }
    }

    fn cancel_subtitle_tasks_for(&self, generation: u64) {
        if let Ok(mut tasks) = self.subtitle_tasks.lock() {
            let mut keep = Vec::with_capacity(tasks.len());
            for (task_generation, handle) in tasks.drain(..) {
                if task_generation == generation {
                    handle.abort();
                } else if !handle.is_finished() {
                    keep.push((task_generation, handle));
                }
            }
            *tasks = keep;
        }
    }
}

#[derive(Default)]
struct WorkerState {
    client: Option<JellyfinClient>,
    session: Option<Session>,
    server: Option<ServerIdentity>,
    playback_info_cache: Option<CachedPlaybackInfo>,
    quality_info_cache: Option<CachedPlaybackInfo>,
    quick_connect: Option<QuickConnectSession>,
    /// Owned by the worker so that its disk and network calls stay off the UI thread.
    downloads: Option<Arc<DownloadManager>>,
    /// Inbound remote-control socket for the signed-in session (M4-13). Dropping it stops
    /// the socket thread. Snapshots for read commands never hold one.
    session_socket: Option<session_socket::SessionSocketHandle>,
    /// Server clock sampler for SyncPlay (M4-11). It follows the session the way the socket
    /// does, and it reads the clock only while a group is joined.
    clock_sampler: Option<clock_sampler::ClockSamplerHandle>,
    /// The saved credential entry used by the current session. Expiry and explicit forget remove it.
    saved_sign_in: Option<SavedEntry>,
    /// Shared HTTP client reused across playback relays so TLS/TCP pools stay warm.
    relay_http: Option<jellyfin_playback_relay::HttpClient>,
    /// Seerr, Radarr, and Sonarr clients. API keys live in here, not in the app.
    ///
    /// It is shared with read snapshots as one immutable set, so a background
    /// read never observes a half-replaced configuration or an empty default.
    media_requests: Arc<media_requests::MediaRequestsServices>,
    /// Standalone stream addon client updated independently of Seerr/Radarr/Sonarr.
    stream_addon: Option<Arc<jellyfin_api::stream_addon::StreamAddonClient>>,
}

impl WorkerState {
    fn read_snapshot(&self) -> Self {
        Self {
            client: self.client.clone(),
            session: self.session.clone(),
            server: self.server.clone(),
            // The clients are immutable once built; reads share the set instead
            // of dropping it. A later configuration replaces the worker's Arc
            // and leaves this snapshot on the configuration it was issued for.
            media_requests: Arc::clone(&self.media_requests),
            stream_addon: self.stream_addon.clone(),
            ..Self::default()
        }
    }

    fn clear_authentication(&mut self, forget_saved: bool) {
        // Forget on expiry or explicit request. Profile switching can retain the saved token.
        if let Some(saved) = self.saved_sign_in.take()
            && forget_saved
        {
            saved.forget();
        }
        // A running transfer keeps the bearer header it started with. It stops with the
        // session; the manager and its saved jobs are kept for the next sign-in.
        let downloads = self.downloads.take();
        if let Some(manager) = downloads.as_deref() {
            downloads::pause_running(manager);
        }
        *self = Self::default();
        self.downloads = downloads;
    }
}

fn run_worker(
    commands: Arc<CommandQueue>,
    events: WorkerSink,
    device_id: String,
    tls: ClientTlsFiles,
) -> WorkerShutdownReport {
    CLIENT_TLS.with(|slot| *slot.borrow_mut() = tls);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            events.ctx.request_repaint();
            let _ = events.sender.blocking_send(WorkerEvent::ConnectionFailed {
                request_id: None,
                message: "Could not start the network worker.".into(),
            });
            return WorkerShutdownReport {
                worker_panicked: true,
                ..WorkerShutdownReport::default()
            };
        }
    };
    let report = runtime.block_on(scheduler::run(commands, events, device_id));
    // Image decoders own no session/token. Their allocation and concurrency are bounded.
    runtime.shutdown_timeout(std::time::Duration::from_millis(100));
    report
}

struct SyncPlayAuth<'a> {
    client: &'a mut Option<JellyfinClient>,
    session: &'a mut Option<Session>,
    server: &'a mut Option<ServerIdentity>,
    playback_info_cache: &'a mut Option<CachedPlaybackInfo>,
}

fn reset_after_reauthentication_required(
    session: &mut Option<Session>,
    client: &mut Option<JellyfinClient>,
    server: &mut Option<ServerIdentity>,
    playback_info_cache: &mut Option<CachedPlaybackInfo>,
) {
    *session = None;
    *client = None;
    *server = None;
    *playback_info_cache = None;
}

fn reauthentication_required_event(request_id: u64) -> WorkerEvent {
    WorkerEvent::ReauthenticationRequired {
        request_id,
        message: "The server requires you to sign in again.".into(),
    }
}

async fn finish_sync_play_action(
    result: Result<(), ApiError>,
    request_id: u64,
    action: SyncPlayAction,
    auth: SyncPlayAuth<'_>,
    events: &WorkerSink,
    ctx: &egui::Context,
) {
    let event = match result {
        Ok(()) => WorkerEvent::SyncPlayActionAccepted { request_id, action },
        Err(ApiError::ReauthenticationRequired) => {
            *auth.session = None;
            *auth.client = None;
            *auth.server = None;
            *auth.playback_info_cache = None;
            WorkerEvent::ReauthenticationRequired {
                request_id,
                message: "The server requires you to sign in again.".into(),
            }
        }
        Err(_) => {
            tracing::warn!(?action, "SyncPlay request was not accepted by the server");
            WorkerEvent::SyncPlayActionFailed { request_id, action }
        }
    };
    send_event(events, ctx, event).await;
}

/// The sign-in expired while a remote-control request ran. The caller drops the session and
/// reports it through the existing reauthentication event instead of a page error.
struct RemoteAuthExpired;

fn remote_sessions_outcome(
    request_id: u64,
    result: Result<Vec<jellyfin_api::RemoteSession>, ApiError>,
) -> Result<WorkerEvent, RemoteAuthExpired> {
    match result {
        Ok(sessions) => Ok(WorkerEvent::RemoteSessionsLoaded {
            request_id,
            result: Ok(sessions),
        }),
        Err(ApiError::ReauthenticationRequired) => Err(RemoteAuthExpired),
        Err(error) => Ok(WorkerEvent::RemoteSessionsLoaded {
            request_id,
            result: Err(error.classify()),
        }),
    }
}

fn remote_control_outcome(
    request_id: u64,
    target_session_id: String,
    result: Result<(), ApiError>,
) -> Result<WorkerEvent, RemoteAuthExpired> {
    match result {
        Ok(()) => Ok(WorkerEvent::RemoteControlFinished {
            request_id,
            target_session_id,
            result: Ok(()),
        }),
        Err(ApiError::ReauthenticationRequired) => Err(RemoteAuthExpired),
        Err(error) => Ok(WorkerEvent::RemoteControlFinished {
            request_id,
            target_session_id,
            result: Err(error.classify()),
        }),
    }
}

async fn execute_command(
    command: WorkerCommand,
    state: &mut WorkerState,
    events: &WorkerSink,
    device_id: &str,
) {
    let session_boundary = command.is_boundary();
    let had_session = state.session.is_some();
    let WorkerState {
        mut client,
        mut session,
        mut server,
        mut playback_info_cache,
        mut quality_info_cache,
        mut quick_connect,
        mut downloads,
        mut session_socket,
        mut clock_sampler,
        mut saved_sign_in,
        mut relay_http,
        mut media_requests,
        mut stream_addon,
    } = std::mem::take(state);
    if session_boundary {
        quality_info_cache = None;
        stream_addon = None;
        media_requests = Arc::default();
    }
    let ctx = &events.ctx;
    async {
        match command {
            WorkerCommand::CheckServer {
                request_id,
                server_url,
                allow_insecure_remote_http,
            } => {
                let result = match build_client(&server_url, allow_insecure_remote_http, device_id)
                {
                    Ok(client) => tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        client.public_system_info(),
                    )
                    .await
                    .unwrap_or(Err(ApiError::Timeout))
                    .and_then(|info| {
                        if !info.has_jellyfin_identity() {
                            return Err(ApiError::InvalidConfiguration);
                        }
                        Ok(server_identity(&info))
                    })
                    .map_err(|error| sign_in_error_message(&error, false)),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(server) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ServerChecked { request_id, server },
                        )
                        .await
                    }
                    Err(message) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ServerCheckFailed {
                                request_id,
                                message,
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::Connect {
                request_id,
                server_url,
                username,
                mut password,
                allow_insecure_remote_http,
                saved,
            } => {
                session = None;
                client = None;
                server = None;
                playback_info_cache = None;
                quick_connect = None;
                // The old session's saved token stays in the OS store; only this worker's
                // claim on it ends. It is replaced below if the same server is remembered.
                saved_sign_in = None;
                send_event(events, ctx, WorkerEvent::CheckingServer { request_id }).await;

                let new_client =
                    match build_client(&server_url, allow_insecure_remote_http, device_id) {
                        Ok(client) => client,
                        Err(message) => {
                            password.zeroize();
                            send_event(
                                events,
                                ctx,
                                WorkerEvent::ConnectionFailed {
                                    request_id: Some(request_id),
                                    message,
                                },
                            )
                            .await;
                            return;
                        }
                    };

                let public_info = match (new_client.public_system_info()).await {
                    Ok(info) => info,
                    Err(error) => {
                        password.zeroize();
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: sign_in_error_message(&error, false),
                            },
                        )
                        .await;
                        return;
                    }
                };
                let identity = server_identity(&public_info);
                send_event(
                    events,
                    ctx,
                    WorkerEvent::Authenticating {
                        request_id,
                        server: identity.clone(),
                    },
                )
                .await;

                let auth_result = (new_client.authenticate(&username, password.as_str())).await;
                password.zeroize();

                let new_session = match auth_result {
                    Ok(session) => session,
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: sign_in_error_message(&error, true),
                            },
                        )
                        .await;
                        return;
                    }
                };

                let identity = server_identity(&public_info);
                let user = new_session.user.clone();
                let mut saved_for_user = saved.clone();
                let normalized_user = user.name.trim().to_ascii_lowercase();
                if !normalized_user.is_empty() {
                    let base = saved_for_user
                        .scope
                        .split_once("::")
                        .map_or(saved_for_user.scope.as_str(), |(profile, _)| profile);
                    saved_for_user.scope = format!("{base}::{normalized_user}");
                }
                saved_sign_in = saved_sign_in::apply_after_sign_in(
                    &events.saved_sign_in,
                    &saved_for_user,
                    &new_client,
                    identity.id.as_deref(),
                    new_session.token_for_credential_store().as_str(),
                );
                client = Some(new_client);
                session = Some(new_session);
                session_socket =
                    start_session_socket(client.as_ref(), session.as_ref(), events).await;
                clock_sampler = clock_sampler::start(client.as_ref(), session.as_ref(), events);
                server = Some(identity.clone());
                send_event(
                    events,
                    ctx,
                    WorkerEvent::CatalogLoading {
                        request_id,
                        server: identity.clone(),
                        user: user.clone(),
                    },
                )
                .await;

                let page_result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_items(
                            session,
                            &item_query(
                                0,
                                None,
                                None,
                                None,
                                ItemSortBy::SortName,
                                ItemSortOrder::Ascending,
                                None,
                            ),
                        ))
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                handle_items_result(
                    page_result,
                    request_id,
                    Epoch::NONE,
                    identity,
                    user,
                    events,
                    ctx,
                    &mut client,
                    &mut session,
                    &mut server,
                    &mut playback_info_cache,
                )
                .await;
            }
            WorkerCommand::ProbeSavedSignIn => {
                let available = events.saved_sign_in.is_available();
                send_event(
                    events,
                    ctx,
                    WorkerEvent::SavedSignInAvailability { available },
                )
                .await;
            }
            WorkerCommand::ResumeSignIn {
                request_id,
                server_url,
                allow_insecure_remote_http,
                saved,
            } => {
                session = None;
                client = None;
                server = None;
                playback_info_cache = None;
                quick_connect = None;
                saved_sign_in = None;
                send_event(events, ctx, WorkerEvent::CheckingServer { request_id }).await;

                let new_client =
                    match build_client(&server_url, allow_insecure_remote_http, device_id) {
                        Ok(client) => client,
                        Err(message) => {
                            send_event(
                                events,
                                ctx,
                                WorkerEvent::ConnectionFailed {
                                    request_id: Some(request_id),
                                    message,
                                },
                            )
                            .await;
                            return;
                        }
                    };
                let public_info = match (new_client.public_system_info()).await {
                    Ok(info) => info,
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ResumeFailed {
                                request_id,
                                retryable: error.classify().is_retryable(),
                                message: sign_in_error_message(&error, false),
                            },
                        )
                        .await;
                        return;
                    }
                };
                let identity = server_identity(&public_info);
                let key = identity
                    .id
                    .as_deref()
                    .and_then(|id| saved_sign_in::credential_key(&saved.scope, id, &new_client));
                let Some(token) = key.as_ref().and_then(|key| events.saved_sign_in.load(key))
                else {
                    send_event(
                        events,
                        ctx,
                        WorkerEvent::ResumeUnavailable {
                            request_id,
                            expired: false,
                        },
                    )
                    .await;
                    return;
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::Authenticating {
                        request_id,
                        server: identity.clone(),
                    },
                )
                .await;
                let resumed = (new_client.resume_session(token.as_str())).await;
                drop(token);
                let new_session = match resumed {
                    Ok(session) => session,
                    Err(ApiError::ReauthenticationRequired) => {
                        // The server no longer accepts the token: delete it and ask again.
                        if let Some(key) = key.as_ref() {
                            events.saved_sign_in.forget(key);
                        }
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ResumeUnavailable {
                                request_id,
                                expired: true,
                            },
                        )
                        .await;
                        return;
                    }
                    Err(error) => {
                        // Offline or a server error: keep the saved token for the next start.
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ResumeFailed {
                                request_id,
                                retryable: error.classify().is_retryable(),
                                message: sign_in_error_message(&error, false),
                            },
                        )
                        .await;
                        return;
                    }
                };

                let user = new_session.user.clone();
                saved_sign_in = key.map(|key| SavedEntry::new(events.saved_sign_in.clone(), key));
                client = Some(new_client);
                session = Some(new_session);
                session_socket =
                    start_session_socket(client.as_ref(), session.as_ref(), events).await;
                clock_sampler = clock_sampler::start(client.as_ref(), session.as_ref(), events);
                server = Some(identity.clone());
                send_event(
                    events,
                    ctx,
                    WorkerEvent::CatalogLoading {
                        request_id,
                        server: identity.clone(),
                        user: user.clone(),
                    },
                )
                .await;

                let page_result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_items(
                            session,
                            &item_query(
                                0,
                                None,
                                None,
                                None,
                                ItemSortBy::SortName,
                                ItemSortOrder::Ascending,
                                None,
                            ),
                        ))
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                handle_items_result(
                    page_result,
                    request_id,
                    Epoch::NONE,
                    identity,
                    user,
                    events,
                    ctx,
                    &mut client,
                    &mut session,
                    &mut server,
                    &mut playback_info_cache,
                )
                .await;
            }
            WorkerCommand::FetchItems {
                request_id,
                epoch,
                query,
            } => {
                let Some(current_server) = server.clone() else {
                    send_event(
                        events,
                        ctx,
                        WorkerEvent::ConnectionFailed {
                            request_id: Some(request_id),
                            message: "Connect to a server before loading its library.".into(),
                        },
                    )
                    .await;
                    return;
                };
                let Some(current_user) = session.as_ref().map(|session| session.user.clone())
                else {
                    send_event(
                        events,
                        ctx,
                        WorkerEvent::ConnectionFailed {
                            request_id: Some(request_id),
                            message: "Connect to a server before loading its library.".into(),
                        },
                    )
                    .await;
                    return;
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::CatalogLoading {
                        request_id,
                        server: current_server.clone(),
                        user: current_user.clone(),
                    },
                )
                .await;

                let page_result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => (client.list_items(session, &query)).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                handle_items_result(
                    page_result,
                    request_id,
                    epoch,
                    current_server,
                    current_user,
                    events,
                    ctx,
                    &mut client,
                    &mut session,
                    &mut server,
                    &mut playback_info_cache,
                )
                .await;
            }
            WorkerCommand::LinkedRead {
                request_id,
                epoch,
                term,
                start_index,
                limit,
                include_item_types,
                targets,
            } => {
                // One task per server: a slow or offline server never delays
                // another server's page, and each reply keeps its own tag.
                let mut tasks = tokio::task::JoinSet::new();
                for target in targets {
                    let sink = events.clone();
                    let device = device_id.to_owned();
                    let term = term.clone();
                    let types = include_item_types.clone();
                    tasks.spawn(async move {
                        let tag = target.tag().clone();
                        let event = match linked_read_one(
                            &target,
                            &term,
                            start_index,
                            limit,
                            &types,
                            &sink.saved_sign_in,
                            &device,
                        )
                        .await
                        {
                            Ok((origin, server, page)) => WorkerEvent::LinkedPage {
                                request_id,
                                epoch,
                                tag,
                                origin,
                                server,
                                page,
                            },
                            Err(error) => WorkerEvent::LinkedPageFailed {
                                request_id,
                                epoch,
                                tag,
                                error,
                            },
                        };
                        send_event(&sink, &sink.ctx, event).await;
                    });
                }
                while tasks.join_next().await.is_some() {}
                send_event(
                    events,
                    ctx,
                    WorkerEvent::LinkedReadFinished { request_id, epoch },
                )
                .await;
            }
            WorkerCommand::LinkedSyncWrite {
                request_id,
                epoch,
                profile,
                targets,
                ..
            } => {
                run_linked_sync(
                    request_id,
                    epoch,
                    profile,
                    targets,
                    linked_sync_executor::CROSS_SERVER_WRITES_ENABLED,
                    events,
                    device_id,
                )
                .await;
            }
            WorkerCommand::RestoreQueueItems {
                request_id,
                epoch,
                item_ids,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.list_items_by_ids(session, &item_ids).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(items) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::QueueItemsRestored {
                                request_id,
                                epoch,
                                items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::QueueItemsRestoreFailed {
                                request_id,
                                epoch,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::GetItem {
                request_id,
                epoch,
                item_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => (client.get_item(session, &item_id)).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(item) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ItemDetailsLoaded {
                                request_id,
                                epoch,
                                item: Box::new(item),
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ItemDetailsFailed {
                                request_id,
                                epoch,
                                item_id,
                                message: error.to_string(),
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SetPlayed {
                request_id,
                item_id,
                played,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.set_played(session, &item_id, played)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(user_data) => {
                        let played = user_data.played.unwrap_or(played);
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::WatchedStateUpdated {
                                request_id,
                                item_id,
                                played,
                                user_data: Box::new(user_data),
                            },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::WatchedStateFailed {
                                request_id,
                                item_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::PlayedOfflineRecord {
                request_id,
                outbox_path,
                scope,
                item_id,
                played,
                position_ticks,
            } => {
                let mut moved_aside = None;
                // A captured end is recorded only while the account it was
                // captured under can be checked. Signed out, there is no live
                // session to check against, so it is refused exactly like an
                // account switch; the handoff keeps it and retries after the
                // next sign-in.
                let result = match played_offline::authorize_scope(
                    client.as_ref(),
                    session.as_ref(),
                    server.as_ref().and_then(|identity| identity.id.as_deref()),
                    &scope,
                ) {
                    Ok(_) => match played_offline::OutboxSession::open(outbox_path, scope) {
                        Ok(mut outbox) => {
                            let outcome = PlayedEdit::new(played, position_ticks)
                                .map_err(played_offline::WorkerOutboxError::Outbox)
                                .and_then(|edit| outbox.record(&item_id, edit));
                            moved_aside = outbox.take_moved_aside();
                            outcome
                        }
                        Err(error) => Err(error),
                    },
                    Err(error) => Err(error),
                };
                match result {
                    Ok(outcome) => {
                        let pending = match outcome {
                            kattri_client_core::played_offline::RecordOutcome::Recorded {
                                pending,
                            }
                            | kattri_client_core::played_offline::RecordOutcome::Unchanged {
                                pending,
                            } => pending,
                        };
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlayedOfflineRecorded {
                                request_id,
                                item_id,
                                played,
                                pending,
                                moved_aside,
                            },
                        )
                        .await
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlayedOfflineFailed {
                                request_id,
                                item_id: Some(item_id),
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::PlayedOfflineReconcile {
                request_id,
                outbox_path,
                scope,
            } => {
                let result = match played_offline::authorize_scope(
                    client.as_ref(),
                    session.as_ref(),
                    server.as_ref().and_then(|identity| identity.id.as_deref()),
                    &scope,
                ) {
                    Ok((client, session)) => {
                        match played_offline::OutboxSession::open(outbox_path, scope) {
                            Ok(mut outbox) => {
                                outbox
                                    .reconcile(
                                        client,
                                        session,
                                        played_offline::MAX_ACTIONS_PER_RECONNECT,
                                    )
                                    .await
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                };
                match result {
                    Ok(summary) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlayedOfflineReconciled {
                                request_id,
                                applied: summary.applied,
                                reads: summary.reads,
                                mutations: summary.mutations,
                                remaining: summary.remaining,
                                other_pending: summary.other_pending,
                                blocked: summary.blocked,
                                moved_aside: summary.moved_aside,
                            },
                        )
                        .await
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlayedOfflineFailed {
                                request_id,
                                item_id: None,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SetFavorite {
                request_id,
                item_id,
                favorite,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.set_favorite(session, &item_id, favorite).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(user_data) => {
                        let favorite = user_data.is_favorite.unwrap_or(favorite);
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::FavoriteStateUpdated {
                                request_id,
                                item_id,
                                favorite,
                                user_data: Box::new(user_data),
                            },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::FavoriteStateFailed {
                                request_id,
                                item_id,
                                message: error.to_string(),
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::LoadHomeRow {
                request_id,
                epoch,
                row,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => (load_home_row(client, session, row)).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(items) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::HomeRowLoaded {
                                request_id,
                                epoch,
                                row,
                                items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::HomeRowFailed {
                                request_id,
                                epoch,
                                row,
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::LoadHomeCatalog {
                request_id,
                epoch,
                kind,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (load_home_catalog(client, session, kind)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(data) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::HomeCatalogLoaded {
                                request_id,
                                epoch,
                                data,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::HomeCatalogFailed {
                                request_id,
                                epoch,
                                kind,
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::LoadLiveTvChannels {
                request_id,
                epoch,
                start_index,
                limit,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .list_live_tv_channels(session, start_index, limit)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(page) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LiveTvChannelsLoaded {
                                request_id,
                                epoch,
                                page,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LiveTvChannelsFailed {
                                request_id,
                                epoch,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SearchLiveTvChannels {
                request_id,
                epoch,
                term,
                start_index,
                limit,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .search_live_tv_channels(session, &term, start_index, limit)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration.into()),
                };
                let event = match result {
                    Ok(page) => WorkerEvent::LiveTvSearchResultsLoaded {
                        request_id,
                        epoch,
                        items: page.items.into_iter().map(|channel| channel.item).collect(),
                        start_index: page.start_index,
                        total_record_count: page.total_record_count,
                    },
                    Err(_) => WorkerEvent::LiveTvSearchResultsFailed { request_id, epoch },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::LoadLiveTvPrograms {
                request_id,
                epoch,
                window,
                channel_ids,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .list_live_tv_programs_for_window(session, window, &channel_ids)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(page) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LiveTvProgramsLoaded {
                                request_id,
                                epoch,
                                page,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LiveTvProgramsFailed {
                                request_id,
                                epoch,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ListSeasons {
                request_id,
                epoch,
                series_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_seasons(session, &series_id)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SeriesSeasonsLoaded {
                                request_id,
                                epoch,
                                series_id,
                                seasons: response.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SeriesSeasonsFailed {
                                request_id,
                                epoch,
                                series_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::RemoteSessionMessage {
                message,
                max_volume_percent,
            } => {
                if let Some(event) = remote_action_event(&message, max_volume_percent) {
                    send_event(events, ctx, event).await;
                }
            }
            WorkerCommand::AdvertiseCapabilities => {
                if let (Some(client), Some(session)) = (client.as_ref(), session.as_ref()) {
                    let capabilities = jellyfin_api::remote::remote_control_capabilities();
                    match client.advertise_capabilities(session, &capabilities).await {
                        Ok(()) => tracing::debug!("remote control capabilities re-advertised"),
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                "remote control capabilities were not advertised"
                            )
                        }
                    }
                }
            }
            WorkerCommand::ListRemoteSessions { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.controllable_sessions(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match remote_sessions_outcome(request_id, result) {
                    Ok(event) => {
                        let event = session_scoped_event(events.session_scope, event);
                        send_event(events, ctx, event).await
                    }
                    Err(RemoteAuthExpired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                }
            }
            WorkerCommand::RemoteControl {
                request_id,
                target_session_id,
                action,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => match &action {
                        RemoteControlAction::PlayItem {
                            item_id,
                            start_position_ticks,
                        } => {
                            client
                                .remote_play_item(
                                    session,
                                    &target_session_id,
                                    item_id,
                                    *start_position_ticks,
                                )
                                .await
                        }
                        RemoteControlAction::Pause => {
                            client.remote_pause(session, &target_session_id).await
                        }
                        RemoteControlAction::Resume => {
                            client.remote_resume(session, &target_session_id).await
                        }
                        RemoteControlAction::Stop => {
                            client.remote_stop(session, &target_session_id).await
                        }
                        RemoteControlAction::NextTrack => {
                            client.remote_next_track(session, &target_session_id).await
                        }
                        RemoteControlAction::PreviousTrack => {
                            client
                                .remote_previous_track(session, &target_session_id)
                                .await
                        }
                        RemoteControlAction::Seek { position } => {
                            client
                                .remote_seek(session, &target_session_id, *position)
                                .await
                        }
                        RemoteControlAction::SetVolume { volume } => {
                            client
                                .remote_set_volume(session, &target_session_id, *volume)
                                .await
                        }
                        RemoteControlAction::ToggleMute => {
                            client.remote_toggle_mute(session, &target_session_id).await
                        }
                        RemoteControlAction::SendMessage { header, text } => {
                            client
                                .remote_send_message(session, &target_session_id, header, text)
                                .await
                        }
                    },
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match remote_control_outcome(request_id, target_session_id, result) {
                    Ok(event) => {
                        let event = session_scoped_event(events.session_scope, event);
                        send_event(events, ctx, event).await
                    }
                    Err(RemoteAuthExpired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                }
            }
            WorkerCommand::SyncPlayJoin {
                request_id,
                epoch,
                group_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.join_sync_play_group(session, &group_id).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        if let Some(sampler) = clock_sampler.as_ref() {
                            sampler.set_joined(true);
                        }
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayJoined {
                                request_id,
                                epoch,
                                group_id,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayJoinFailed { request_id, epoch },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SyncPlayList { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.list_sync_play_groups(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(groups) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayGroupsLoaded { request_id, groups },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayGroupsFailed { request_id },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::SyncPlayCreate {
                request_id,
                group_name,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.create_sync_play_group(session, &group_name).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(group) => {
                        // NewGroup attaches its creator to the group, like the Web client flow.
                        if let Some(sampler) = clock_sampler.as_ref() {
                            sampler.set_joined(true);
                        }
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayGroupCreated { request_id, group },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayGroupCreateFailed { request_id },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::SyncPlayLeave { request_id, epoch } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.leave_sync_play_group(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        if let Some(sampler) = clock_sampler.as_ref() {
                            sampler.set_joined(false);
                        }
                        send_event(events, ctx, WorkerEvent::SyncPlayLeft { request_id, epoch })
                            .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SyncPlayLeaveFailed { request_id, epoch },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SyncPlaySetNewQueue { request_id, queue } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .set_sync_play_new_queue(
                                session,
                                &queue.item_ids,
                                queue.playing_item_position,
                                queue.start_position_ticks,
                            )
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                finish_sync_play_action(
                    result,
                    request_id,
                    SyncPlayAction::SetNewQueue,
                    SyncPlayAuth {
                        client: &mut client,
                        session: &mut session,
                        server: &mut server,
                        playback_info_cache: &mut playback_info_cache,
                    },
                    events,
                    ctx,
                )
                .await;
            }
            WorkerCommand::SyncPlayReady { request_id, status } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.sync_play_ready(session, &status).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                finish_sync_play_action(
                    result,
                    request_id,
                    SyncPlayAction::Ready,
                    SyncPlayAuth {
                        client: &mut client,
                        session: &mut session,
                        server: &mut server,
                        playback_info_cache: &mut playback_info_cache,
                    },
                    events,
                    ctx,
                )
                .await;
            }
            WorkerCommand::SyncPlayBuffering { request_id, status } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.sync_play_buffering(session, &status).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                finish_sync_play_action(
                    result,
                    request_id,
                    SyncPlayAction::Buffering,
                    SyncPlayAuth {
                        client: &mut client,
                        session: &mut session,
                        server: &mut server,
                        playback_info_cache: &mut playback_info_cache,
                    },
                    events,
                    ctx,
                )
                .await;
            }
            WorkerCommand::SyncPlayStop { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.sync_play_stop(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                finish_sync_play_action(
                    result,
                    request_id,
                    SyncPlayAction::Stop,
                    SyncPlayAuth {
                        client: &mut client,
                        session: &mut session,
                        server: &mut server,
                        playback_info_cache: &mut playback_info_cache,
                    },
                    events,
                    ctx,
                )
                .await;
            }
            WorkerCommand::SyncPlaySend {
                request_id,
                command,
            } => {
                let action = match command {
                    SyncPlayCommand::Pause => SyncPlayAction::Pause,
                    SyncPlayCommand::Unpause => SyncPlayAction::Unpause,
                    SyncPlayCommand::Seek { .. } => SyncPlayAction::Seek,
                };
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => match command {
                        SyncPlayCommand::Pause => client.sync_play_pause(session).await,
                        SyncPlayCommand::Unpause => client.sync_play_unpause(session).await,
                        SyncPlayCommand::Seek { position_ticks } => {
                            client.sync_play_seek(session, position_ticks).await
                        }
                    },
                    _ => Err(ApiError::InvalidConfiguration),
                };
                finish_sync_play_action(
                    result,
                    request_id,
                    action,
                    SyncPlayAuth {
                        client: &mut client,
                        session: &mut session,
                        server: &mut server,
                        playback_info_cache: &mut playback_info_cache,
                    },
                    events,
                    ctx,
                )
                .await;
            }
            WorkerCommand::ReadTranscript{request_id,epoch,item_id,stream}=>{
                let transcript=match (client.as_ref(),session.as_ref()){
                    (Some(client),Some(session))=>{
                        match tokio::time::timeout(PLAYBACK_EXTERNAL_SUBTITLE_TIMEOUT,
                            client.subtitle_stream_file(session,&item_id,&stream)).await {
                            Ok(Ok(bytes))=>kattri_client_core::timed_text::Transcript::parse(&bytes),
                            _=>Default::default()
                        }
                    }
                    _=>Default::default()
                };
                send_event(events,ctx,WorkerEvent::TranscriptLoaded{request_id,epoch,transcript}).await
            }
            WorkerCommand::ListMediaSegments {
                request_id,
                epoch,
                item_id,
            } => {
                // Include provider extensions such as Credits. Unknown segment types are ignored.
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.get_media_segments(session, &item_id, &[])
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        let segments = response
                            .items
                            .into_iter()
                            .filter_map(|segment| {
                                kattri_client_core::segments::MediaSegment::from_server(
                                    &segment.id,
                                    segment.segment_type.as_api_value(),
                                    segment.start_ticks,
                                    segment.end_ticks,
                                )
                            })
                            .collect();
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::MediaSegmentsLoaded {
                                request_id,
                                epoch,
                                item_id,
                                segments,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::MediaSegmentsFailed { request_id, epoch },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::CheckXRaySupport { epoch } => {
                let available = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        matches!(client.xray_info(session).await, Ok(Some(_)))
                    }
                    _ => false,
                };
                send_event(events, ctx, WorkerEvent::XRaySupport { epoch, available }).await;
            }
            WorkerCommand::LoadXRayTimeline { epoch, request_id, item_id } => {
                let timeline = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.xray_item(session, &item_id).await.ok().flatten()
                    }
                    _ => None,
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::XRayTimelineLoaded { epoch, request_id, item_id, timeline },
                )
                .await;
            }
            WorkerCommand::ListEpisodes {
                request_id,
                epoch,
                series_id,
                season_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_episodes(session, &series_id, &season_id)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SeriesEpisodesLoaded {
                                request_id,
                                epoch,
                                season_id,
                                episodes: response.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SeriesEpisodesFailed {
                                request_id,
                                epoch,
                                season_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::GetAdjacentEpisodes {
                canon,
                request_id,
                epoch,
                series_id,
                episode_id,
            } => {
                let mut adjacent = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .adjacent_episodes(session, &series_id, &episode_id)
                        .await
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "adjacent episodes unavailable");
                            jellyfin_api::AdjacentEpisodes::default()
                        }),
                    _ => jellyfin_api::AdjacentEpisodes::default(),
                };
                if canon && let (Some(client),Some(session)) = (client.as_ref(),session.as_ref()) {
                    adjacent.next = canon::neighbor(client,session,&series_id,adjacent.next,true).await;
                    adjacent.previous = canon::neighbor(client,session,&series_id,adjacent.previous,false).await;
                }
                send_event(
                    events,
                    ctx,
                    WorkerEvent::AdjacentEpisodesLoaded {
                        request_id,
                        epoch,
                        episode_id,
                        previous: adjacent.previous.map(Box::new),
                        next: adjacent.next.map(Box::new),
                    },
                )
                .await
            }
            WorkerCommand::ItemAdmin {
                request_id,
                item_id,
                action,
                collection_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => match action {
                        ItemAdminAction::RefreshMetadata => {
                            client.refresh_item_metadata(session, &item_id).await
                        }
                        ItemAdminAction::Delete => client.delete_item(session, &item_id).await,
                        ItemAdminAction::AddToCollection => match collection_id.as_deref() {
                            Some(collection_id) => {
                                client
                                    .add_to_collection(session, collection_id, &item_id)
                                    .await
                            }
                            None => Err(ApiError::InvalidConfiguration),
                        },
                    },
                    _ => Err(ApiError::InvalidConfiguration),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ItemAdminFinished {
                        request_id,
                        item_id,
                        action,
                        result: result.map_err(|error| error.classify()),
                    },
                )
                .await
            }
            WorkerCommand::Metadata {
                request_id,
                item_id,
                op,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        run_metadata_op(client, session, &item_id, op).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                if matches!(result, Err(ApiError::ReauthenticationRequired)) {
                    send_event(
                        events,
                        ctx,
                        WorkerEvent::ReauthenticationRequired {
                            request_id,
                            message: "The server requires you to sign in again.".into(),
                        },
                    )
                    .await;
                }
                send_event(
                    events,
                    ctx,
                    WorkerEvent::MetadataFinished {
                        request_id,
                        result: result.map_err(|error| error.classify()),
                    },
                )
                .await
            }
            WorkerCommand::MetadataThumbnail { request_id, source } => {
                let bytes = match (client.as_ref(), session.as_ref(), &source) {
                    (Some(client), Some(session), ThumbnailSource::Item { item_id, image }) => {
                        client.get_item_image(session, item_id, image).await.ok()
                    }
                    (Some(client), _, ThumbnailSource::Remote(url)) => {
                        client.get_remote_thumbnail(url).await.ok()
                    }
                    _ => None,
                };
                let image = match bytes {
                    Some(bytes) => decode_metadata_thumbnail(bytes, events).await.ok(),
                    None => None,
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::MetadataThumbnailLoaded { request_id, image },
                )
                .await
            }
            WorkerCommand::ListGenres {
                request_id,
                epoch,
                parent_id,
                item_types,
            } => {
                let (genres, studios) = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        let genres = client
                            .list_genres(session, parent_id.as_deref(), item_types.as_deref())
                            .await
                            .unwrap_or_else(|error| {
                                tracing::debug!(%error, "genres unavailable");
                                Vec::new()
                            });
                        let studios = client
                            .list_studios(session, parent_id.as_deref(), item_types.as_deref())
                            .await
                            .unwrap_or_else(|error| {
                                tracing::debug!(%error, "studios unavailable");
                                Vec::new()
                            });
                        (genres, studios)
                    }
                    _ => (Vec::new(), Vec::new()),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::GenresLoaded {
                        request_id,
                        epoch,
                        genres,
                        studios,
                    },
                )
                .await
            }
            WorkerCommand::ListLibrarySuggestions {
                request_id,
                epoch,
                library_id,
            } => {
                let result = if library_id.trim().is_empty() {
                    Err(ApiError::InvalidConfiguration)
                } else {
                    match (client.as_ref(), session.as_ref()) {
                        (Some(client), Some(session)) => {
                            client
                                .list_suggestions(session, Some("Movie"), LIBRARY_TAB_LIMIT)
                                .await
                        }
                        _ => Err(ApiError::InvalidConfiguration),
                    }
                };
                match result {
                    Ok(items) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LibrarySuggestionsLoaded {
                                request_id,
                                epoch,
                                items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::LibrarySuggestionsFailed {
                                request_id,
                                epoch,
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ListUpcomingEpisodes { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.upcoming_episodes(session, LIBRARY_TAB_LIMIT).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(items) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::UpcomingEpisodesLoaded { request_id, items },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::UpcomingEpisodesFailed {
                                request_id,
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::GetTrickplayResolutions {
                request_id,
                item_id,
                media_source_id,
            } => {
                let resolutions = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .trickplay_resolutions(session, &item_id, media_source_id.as_deref())
                        .await
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "trickplay unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::TrickplayResolutionsLoaded {
                        request_id,
                        item_id,
                        resolutions,
                    },
                )
                .await
            }
            WorkerCommand::GetTrickplayTile {
                request_id,
                item_id,
                media_source_id,
                width,
                sheet,
            } => {
                let bytes = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .trickplay_tile(session, &item_id, media_source_id.as_deref(), width, sheet)
                        .await
                        .map_err(|error| tracing::debug!(%error, "trickplay sheet unavailable"))
                        .ok(),
                    _ => None,
                };
                let image = match bytes {
                    Some(bytes) => decode_trickplay_sheet(bytes, events).await.ok(),
                    None => None,
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::TrickplayTileLoaded {
                        request_id,
                        item_id,
                        image,
                    },
                )
                .await
            }
            WorkerCommand::SearchRemoteSubtitles {
                request_id,
                item_id,
                language,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .search_remote_subtitles(session, &item_id, &language)
                        .await
                        .map_err(SubtitleRequestError::from_api),
                    _ => Err(SubtitleRequestError::Failed),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::RemoteSubtitlesLoaded { request_id, result },
                )
                .await
            }
            WorkerCommand::ListSubtitleCultures { request_id } => {
                let cultures = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.cultures(session).await.unwrap_or_else(|error| {
                            tracing::debug!(%error, "cultures unavailable");
                            Vec::new()
                        })
                    }
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::SubtitleCulturesLoaded {
                        request_id,
                        cultures,
                    },
                )
                .await
            }
            WorkerCommand::DownloadRemoteSubtitle {
                request_id,
                item_id,
                subtitle_id,
                for_player,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        download_remote_subtitle(
                            client,
                            session,
                            &item_id,
                            &subtitle_id,
                            for_player,
                        )
                        .await
                    }
                    _ => Err(SubtitleRequestError::Failed),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::RemoteSubtitleDownloaded {
                        request_id,
                        item_id,
                        result,
                    },
                )
                .await
            }
            WorkerCommand::GetLyrics {
                request_id,
                epoch,
                item_id,
            } => {
                let lines = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .track_lyrics(session, &item_id)
                        .await
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "lyrics unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::LyricsLoaded {
                        request_id,
                        epoch,
                        lines,
                    },
                )
                .await
            }
            WorkerCommand::ListExtras {
                request_id,
                epoch,
                item_id,
            } => {
                let extras = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .item_extras(session, &item_id)
                        .await
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "extras unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ExtrasLoaded {
                        request_id,
                        epoch,
                        extras,
                    },
                )
                .await
            }
            WorkerCommand::ListSeasonSiblings {
                request_id,
                epoch,
                series_id,
                season,
            } => {
                let episodes = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .season_episodes_by_number(session, &series_id, season)
                        .await
                        .map(|response| response.items)
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "season episodes unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::SeasonSiblingsLoaded {
                        request_id,
                        epoch,
                        episodes,
                    },
                )
                .await
            }
            WorkerCommand::LoadRecordings { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        match client.list_live_tv_recordings(session).await {
                            Ok(recordings) => client
                                .list_live_tv_timers(session)
                                .await
                                .map(|timers| (recordings, timers)),
                            Err(error) => Err(error),
                        }
                        .map_err(|error| error.classify())
                    }
                    _ => Err(ErrorClass::Unexpected),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::RecordingsLoaded { request_id, result },
                )
                .await
            }
            WorkerCommand::ChangeTimer { request_id, change } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => match &change {
                        TimerChange::Record { program_id } => {
                            client.record_live_tv_program(session, program_id).await
                        }
                        TimerChange::Cancel { timer_id } => {
                            client.cancel_live_tv_timer(session, timer_id).await
                        }
                    }
                    .map_err(|error| error.classify()),
                    _ => Err(ErrorClass::Unexpected),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::TimerChanged { request_id, result },
                )
                .await
            }
            WorkerCommand::ShuffleSeries {
                request_id,
                series_id,
            } => {
                let episodes = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .list_items(
                            session,
                            &ItemQuery {
                                parent_id: Some(series_id),
                                include_item_types: Some(vec!["Episode".to_owned()]),
                                sort_by: Some(vec![jellyfin_api::ItemSortBy::Random]),
                                limit: MAX_SHUFFLE_EPISODES,
                                ..ItemQuery::default()
                            },
                        )
                        .await
                        .map(|response| response.items)
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "shuffle unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ShuffleLoaded {
                        request_id,
                        episodes,
                    },
                )
                .await
            }
            WorkerCommand::ListMenuCollections { request_id } => {
                let collections = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .box_sets(session, MAX_MENU_PLAYLISTS)
                        .await
                        .map(|items| items.into_iter().map(|item| (item.id, item.name)).collect())
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "collections for the item menu unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::MenuCollectionsLoaded {
                        request_id,
                        collections,
                    },
                )
                .await
            }
            WorkerCommand::ListUserPlaylists { request_id } => {
                let playlists = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .list_playlists(session, MAX_MENU_PLAYLISTS)
                        .await
                        .map(|response| {
                            response
                                .items
                                .into_iter()
                                .map(|item| (item.id, item.name))
                                .collect()
                        })
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "playlists for the item menu unavailable");
                            Vec::new()
                        }),
                    _ => Vec::new(),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::UserPlaylistsLoaded {
                        request_id,
                        playlists,
                    },
                )
                .await
            }
            WorkerCommand::GetSeriesNextUp {
                canon,
                request_id,
                series_id,
            } => {
                let episode = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .series_next_up(session, &series_id)
                        .await
                        .unwrap_or_else(|error| {
                            tracing::debug!(%error, "series next up unavailable");
                            None
                        }),
                    _ => None,
                };
                let episode = if canon && let (Some(client), Some(session)) = (client.as_ref(),session.as_ref()) {
                    canon::neighbor(client,session,&series_id,episode,true).await
                } else { episode };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::SeriesNextUpLoaded {
                        request_id,
                        series_id,
                        episode: episode.map(Box::new),
                    },
                )
                .await
            }
            WorkerCommand::ListMusicAlbumTracks {
                request_id,
                epoch,
                album_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        list_music_album_tracks(client, session, &album_id).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(tracks) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::MusicAlbumTracksLoaded {
                                request_id,
                                epoch,
                                album_id,
                                tracks,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::MusicAlbumTracksFailed {
                                request_id,
                                epoch,
                                album_id,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ListPlaylistItems {
                request_id,
                epoch,
                playlist_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        list_playlist_entries(client, session, &playlist_id).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(entries) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistItemsLoaded {
                                request_id,
                                epoch,
                                playlist_id,
                                entries,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistItemsFailed {
                                request_id,
                                epoch,
                                playlist_id,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::LoadPlaylistCandidates { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .list_items(
                                session,
                                &ItemQuery {
                                    recursive: true,
                                    limit: 100,
                                    include_item_types: Some(
                                        ["Movie", "Episode", "Audio"]
                                            .into_iter()
                                            .map(str::to_owned)
                                            .collect(),
                                    ),
                                    ..ItemQuery::default()
                                },
                            )
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(page) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistCandidatesLoaded {
                                request_id,
                                items: page.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistCandidatesFailed {
                                request_id,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::CreatePlaylist { request_id, name } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.create_playlist(session, &name, &[]).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(playlist_id) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistCreated {
                                request_id,
                                playlist_id,
                                name,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistCreateFailed {
                                request_id,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::AddPlaylistItems {
                request_id,
                playlist_id,
                item_ids,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .add_playlist_items(session, &playlist_id, &item_ids)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationCompleted {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Added,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationFailed {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Added,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::RemovePlaylistEntry {
                request_id,
                playlist_id,
                entry_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .remove_playlist_entries(session, &playlist_id, &[entry_id])
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationCompleted {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Removed,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationFailed {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Removed,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::MovePlaylistEntry {
                request_id,
                playlist_id,
                entry_id,
                new_index,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .move_playlist_entry(session, &playlist_id, &entry_id, new_index)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationCompleted {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Moved,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaylistMutationFailed {
                                request_id,
                                playlist_id,
                                kind: PlaylistMutationKind::Moved,
                                error_class: error.classify(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ListSimilar {
                request_id,
                epoch,
                item_id,
                limit,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_similar(session, &item_id, limit)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SimilarItemsLoaded {
                                request_id,
                                epoch,
                                item_id,
                                items: response.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        tracing::debug!(request_id, "similar items request failed");
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::SimilarItemsFailed {
                                request_id,
                                epoch,
                                item_id,
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::ThemeMedia {
                request_id,
                epoch,
                item_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => (client.theme_media(session, &item_id)).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(theme) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ThemeMediaLoaded {
                                request_id,
                                epoch,
                                item_id,
                                videos: theme.theme_videos.items,
                                songs: theme.theme_songs.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        // Theme media is optional; a failure must not surface as an error banner.
                        tracing::debug!(request_id, "theme media request failed");
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ThemeMediaFailed {
                                request_id,
                                epoch,
                                item_id,
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::ListPersonItems {
                request_id,
                epoch,
                person_id,
                limit,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_person_items(session, &person_id, limit)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PersonItemsLoaded {
                                request_id,
                                epoch,
                                person_id,
                                items: response.items,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PersonItemsFailed {
                                request_id,
                                epoch,
                                person_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::GetPersonArtwork {
                request_id,
                name,
                tag,
            } => {
                start_person_artwork_load(
                    request_id,
                    name,
                    tag,
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::GetChapterArtwork {
                request_id,
                item_id,
                index,
                tag,
            } => {
                start_primary_artwork_load(
                    request_id,
                    item_id,
                    ArtworkImage::Chapter { index, tag },
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::GetPrimaryArtwork {
                request_id,
                item_id,
                image_tag,
            } => {
                start_primary_artwork_load(
                    request_id,
                    item_id,
                    ArtworkImage::Primary(image_tag),
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::LoadPhotoThumbnail {
                request_id,
                item_id,
                image_tag,
                photo_index,
                visible,
            } => {
                start_photo_image_load(
                    PhotoImageRequest {
                        request_id,
                        item_id,
                        image_tag,
                        full_size: false,
                        photo_index,
                        visible,
                    },
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::LoadPhotoFullSize {
                request_id,
                item_id,
                image_tag,
                photo_index,
                visible,
            } => {
                start_photo_image_load(
                    PhotoImageRequest {
                        request_id,
                        item_id,
                        image_tag,
                        full_size: true,
                        photo_index,
                        visible,
                    },
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::GetBackdropArtwork {
                request_id,
                item_id,
                ambient,
            } => {
                start_backdrop_artwork_load(
                    request_id,
                    item_id,
                    ambient,
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::GetLogoArtwork {
                generation,
                item_id,
                logo_target_id,
                image_tag,
            } => {
                start_logo_artwork_load(
                    generation,
                    item_id,
                    logo_target_id,
                    image_tag,
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                )
                .await;
            }
            WorkerCommand::LoadCustomBackdrop { request_id, path } => {
                let result = match custom_backdrop::read_custom_backdrop(&path).await {
                    Some(bytes) => decode_backdrop(bytes, events, true).await.ok(),
                    None => None,
                };
                let event = match result {
                    Some((width, height, rgba)) => WorkerEvent::CustomBackdropLoaded {
                        request_id,
                        width,
                        height,
                        rgba,
                    },
                    None => WorkerEvent::CustomBackdropFailed { request_id },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::SaveCachedAmbient {
                path,
                width,
                height,
                rgba,
            } => {
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Some(img) = image::RgbaImage::from_raw(width, height, rgba) {
                        let tmp = path.with_extension("tmp");
                        if img.save_with_format(&tmp, image::ImageFormat::Png).is_ok() {
                            let _ = std::fs::rename(&tmp, &path);
                        } else {
                            let _ = std::fs::remove_file(&tmp);
                        }
                    }
                })
                .await;
            }
            WorkerCommand::FetchCharacterAvatarPack { request_id, pack } => {
                let event = match avatar_pack::fetch(&pack).await {
                    Ok((paths, missing)) => WorkerEvent::CharacterAvatarPackLoaded {
                        request_id,
                        pack,
                        paths,
                        missing,
                    },
                    Err(message) => {
                        WorkerEvent::CharacterAvatarPackFailed { request_id, message }
                    }
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::GetLiveTvLogo {
                request_id,
                epoch,
                channel_id,
                image_tag,
            } => {
                start_live_tv_logo_load(
                    LiveTvLogoRequest {
                        request_id,
                        epoch,
                        channel_id,
                        image_tag: (!image_tag.is_empty()).then_some(image_tag),
                    },
                    client.as_ref().cloned(),
                    session.as_ref().cloned(),
                    events.clone(),
                    ctx.clone(),
                )
                .await;
            }
            WorkerCommand::PlaybackInfo {
                request_id,
                epoch,
                item_id,
                is_audio,
                request,
            } => {
                playback_info_cache = None;
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.playback_info(session, &item_id, &request)).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(response) => {
                        if let Some(error_code) = response.error_code {
                            // Only the typed enum is safe to log; the response can hold signed URLs.
                            tracing::debug!(
                                request_id,
                                ?error_code,
                                "playback negotiation returned an error"
                            );
                        }
                        playback_info_cache = Some(CachedPlaybackInfo {
                            request_id,
                            item_id,
                            is_audio,
                            request: *request,
                            response: response.clone(),
                        });
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackInfoLoaded {
                                request_id,
                                epoch,
                                response,
                            },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackInfoFailed {
                                request_id,
                                epoch,
                                error_class: error.classify(),
                                retry_after: error.retry_after(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::PreparePlayback {
                request_id,
                negotiation_id,
                item_id,
                source_index,
                play_method,
                start_time_ticks,
                burn_in_subtitles,
                subtitle_stream_index_override,
                live_device_profile,
                live_tune_started_at,
            } => {
                let mut external_subtitles = Vec::new();
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => match live_device_profile {
                        Some(device_profile) => {
                            tune_live_tv(
                                client,
                                session,
                                &item_id,
                                &device_profile,
                                live_tune_started_at.unwrap_or_else(std::time::Instant::now),
                                &mut relay_http,
                            )
                            .await
                        }
                        None => {
                            let prepared = prepare_playback(PlaybackPreparation {
                                client: Some(client),
                                session: Some(session),
                                cached: quality_info_cache
                                    .as_ref()
                                    .filter(|cached| cached.request_id == negotiation_id)
                                    .or(playback_info_cache.as_ref()),
                                negotiation_id,
                                item_id: &item_id,
                                source_index,
                                play_method,
                                start_time_ticks,
                                burn_in_subtitles,
                                subtitle_stream_index_override,
                                relay_http: &mut relay_http,
                            });
                            if prepared.is_ok()
                                && let Some(cached) = quality_info_cache
                                    .as_ref()
                                    .filter(|cached| cached.request_id == negotiation_id)
                                    .or(playback_info_cache.as_ref())
                                && let Some(media_source) = cached.response.media_sources.get(source_index)
                            {
                                external_subtitles = playback_external_subtitle_requests(
                                    request_id,
                                    &item_id,
                                    media_source,
                                    media_source.default_subtitle_stream_index,
                                    burn_in_subtitles && play_method == PlayMethod::Transcode,
                                );
                            }
                            prepared
                        }
                    },
                    _ => Err("Connect to a Jellyfin server before starting playback.".into()),
                };
                match result {
                    Ok(playback) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackPrepared {
                                request_id,
                                item_id,
                                playback: Box::new(playback),
                            },
                        )
                        .await;
                        if let (Some(client), Some(session)) =
                            (client.as_ref(), session.as_ref())
                            && !external_subtitles.is_empty()
                        {
                            spawn_playback_external_subtitle_download(
                                client.clone(),
                                session.clone(),
                                events.clone(),
                                ctx.clone(),
                                external_subtitles,
                            );
                        }
                    }
                    Err(message) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackPrepareFailed {
                                request_id,
                                message,
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ReplaceTranscodedSubtitle {
                request_id,
                playback_generation,
                negotiation_id,
                item_id,
                source_index,
                subtitle_stream_index,
                start_time_ticks,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        prepare_transcoded_subtitle_replacement(
                            TranscodedSubtitleReplacementPreparation {
                                client,
                                session,
                                cached: quality_info_cache.as_ref().filter(|cached| cached.request_id == negotiation_id).or(playback_info_cache.as_ref()),
                                replacement: BurnInSubtitleReplacement {
                                    playback_generation,
                                    negotiation_id,
                                    item_id: item_id.clone(),
                                    source_index,
                                    subtitle_stream_index,
                                    start_time_ticks,
                                },
                                relay_http: &mut relay_http,
                            },
                        )
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(playback) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackSubtitleReplacementPrepared {
                                request_id,
                                playback_generation,
                                item_id,
                                playback: Box::new(playback),
                            },
                        )
                        .await;
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackSubtitleReplacementFailed {
                                request_id,
                                playback_generation,
                                item_id,
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::ChangeQuality { request_id, change } => {
                let QualityChange {
                    playback_generation,
                    negotiation_id,
                    item_id,
                    source_id,
                    bitrate_cap,
                    start_time_ticks,
                    burn_in_subtitles,
                    subtitle_stream_index,
                } = change;
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        prepare_quality_replacement(QualityReplacementPreparation {
                            client,
                            session,
                            cached: quality_info_cache.as_ref().filter(|cached| cached.request_id == negotiation_id).or(playback_info_cache.as_ref()),
                            change: QualityChange {
                                playback_generation,
                                negotiation_id,
                                item_id: item_id.clone(),
                                source_id: source_id.clone(),
                                bitrate_cap,
                                start_time_ticks,
                                burn_in_subtitles,
                                subtitle_stream_index,
                            },
                            relay_http: &mut relay_http,
                        })
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok((playback, mut rebuilt)) => {
                        let external_subtitles = playback
                            .quality_selection
                            .as_ref()
                            .and_then(|(source_index, _)| {
                                rebuilt.response.media_sources.get(*source_index)
                            })
                            .map(|source| {
                                playback_external_subtitle_requests(
                                    playback_generation,
                                    &item_id,
                                    source,
                                    subtitle_stream_index,
                                    burn_in_subtitles
                                        && playback.report_metadata.play_method
                                            == PlayMethod::Transcode,
                                )
                            })
                            .unwrap_or_default();
                        if quality_info_cache.as_ref().is_some_and(|cached| cached.request_id == negotiation_id) {
                            playback_info_cache = quality_info_cache.take();
                        }
                        rebuilt.request_id = request_id;
                        quality_info_cache = Some(rebuilt);
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackQualityPrepared {
                                request_id,
                                playback_generation,
                                item_id,
                                playback: Box::new(playback),
                            },
                        )
                        .await;
                        if let (Some(client), Some(session)) =
                            (client.as_ref(), session.as_ref())
                            && !external_subtitles.is_empty()
                        {
                            spawn_playback_external_subtitle_download(
                                client.clone(),
                                session.clone(),
                                events.clone(),
                                ctx.clone(),
                                external_subtitles,
                            );
                        }
                    }
                    Err(error) => {
                        let message = match error {
                            ApiError::InvalidResponse => Some(
                                "The requested quality could not be verified for the current stream; the current stream is unchanged."
                                    .to_owned(),
                            ),
                            _ => None,
                        };
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackQualityFailed {
                                request_id,
                                playback_generation,
                                item_id,
                                message,
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::CloseLiveStream { live_stream_id } => {
                if let (Some(client), Some(session)) = (client.as_ref(), session.as_ref())
                    && let Err(error) = client.close_live_stream(session, &live_stream_id).await
                {
                    tracing::debug!(
                        error_class = ?error.classify(),
                        "could not close a stale Live TV stream"
                    );
                }
            }
            WorkerCommand::ReportPlayback { request_id, action } => {
                let live_stream_id = match &action {
                    PlaybackReportAction::Stopped(info) => info.live_stream_id.clone(),
                    PlaybackReportAction::Started(_) | PlaybackReportAction::Progress(_) => None,
                };
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (async {
                            match action {
                                PlaybackReportAction::Started(info) => {
                                    client.report_playback_start(session, &info).await
                                }
                                PlaybackReportAction::Progress(info) => {
                                    client.report_playback_progress(session, &info).await
                                }
                                PlaybackReportAction::Stopped(info) => {
                                    client.report_playback_stopped(session, &info).await
                                }
                            }
                        })
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                if let (Some(live_stream_id), Some(client), Some(session)) =
                    (live_stream_id.as_deref(), client.as_ref(), session.as_ref())
                {
                    // Server cleanup is independent of whether session reporting succeeded.
                    let _ = client.close_live_stream(session, live_stream_id).await;
                }
                match result {
                    Ok(()) => {
                        send_event(events, ctx, WorkerEvent::PlaybackReportSent { request_id })
                            .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::PlaybackReportFailed {
                                request_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::Disconnect { forget_saved } => {
                events.cancel_subtitle_tasks();
                if let Some(saved) = saved_sign_in.take()
                    && forget_saved
                {
                    saved.forget();
                }
                session = None;
                client = None;
                server = None;
                playback_info_cache = None;
                quick_connect = None;
            }
            WorkerCommand::QuickConnectStart {
                request_id,
                server_url,
                allow_insecure_remote_http,
            } => {
                session = None;
                client = None;
                server = None;
                playback_info_cache = None;
                quick_connect = None;
                send_event(events, ctx, WorkerEvent::CheckingServer { request_id }).await;
                let new_client =
                    match build_client(&server_url, allow_insecure_remote_http, device_id) {
                        Ok(client) => client,
                        Err(message) => {
                            send_event(
                                events,
                                ctx,
                                WorkerEvent::ConnectionFailed {
                                    request_id: Some(request_id),
                                    message,
                                },
                            )
                            .await;
                            return;
                        }
                    };
                match (new_client.quick_connect_enabled()).await {
                    Ok(true) => {}
                    Ok(false) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: "Quick Connect is not enabled on this server.".into(),
                            },
                        )
                        .await;
                        return;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: error.to_string(),
                            },
                        )
                        .await;
                        return;
                    }
                }
                let identity = match (new_client.public_system_info()).await {
                    Ok(info) => server_identity(&info),
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: error.to_string(),
                            },
                        )
                        .await;
                        return;
                    }
                };
                match (new_client.initiate_quick_connect()).await {
                    Ok(request) => {
                        let code = request.code().to_owned();
                        quick_connect = Some(QuickConnectSession {
                            request_id,
                            client: new_client,
                            request,
                            identity,
                        });
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::QuickConnectCode { request_id, code },
                        )
                        .await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::QuickConnectFailed {
                                request_id,
                                message: error.to_string(),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::LoadMetadataManager {
                request_id,
                epoch,
                query,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) if session.user.is_administrator() => client
                        .list_items(session, &query)
                        .await
                        .map_err(|error| error.classify()),
                    _ => Err(jellyfin_api::ErrorClass::Unexpected),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::MetadataManagerLoaded {
                        request_id,
                        epoch,
                        result,
                    },
                )
                .await;
            }
            WorkerCommand::LoadAccountPreferences {
                request_id,
                epoch,
                save,
            } => {
                let mut saved = false;
                let result = async {
                    let (Some(client), Some(session)) = (client.as_ref(), session.as_ref()) else {
                        return Err(ApiError::InvalidConfiguration);
                    };
                    if let Some(preferences) = save.as_deref() {
                        client.set_account_preferences(session, preferences).await?;
                        saved = true;
                    }
                    client.account_preferences(session).await
                }
                .await
                .map_err(|error| error.classify());
                send_event(
                    events,
                    ctx,
                    WorkerEvent::AccountPreferencesLoaded {
                        request_id,
                        epoch,
                        saved,
                        result,
                    },
                )
                .await;
            }
            WorkerCommand::AuthorizeQuickConnect {
                request_id,
                epoch,
                code,
            } => {
                let approval = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client
                        .authorize_quick_connect(session, &code)
                        .await
                        .map_err(|error| error.classify()),
                    _ => Err(jellyfin_api::ErrorClass::Unexpected),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::QuickConnectAuthorized {
                        request_id,
                        epoch,
                        approval,
                    },
                )
                .await;
            }
            WorkerCommand::CheckQuickConnect {
                request_id,
                server_url,
                allow_insecure_remote_http,
            } => {
                let enabled = match build_client(&server_url, allow_insecure_remote_http, device_id)
                {
                    Ok(client) => client.quick_connect_enabled().await.unwrap_or(false),
                    Err(_) => false,
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::QuickConnectAvailability {
                        request_id,
                        enabled,
                    },
                )
                .await;
            }
            WorkerCommand::ForgotPassword {
                request_id,
                server_url,
                allow_insecure_remote_http,
                username,
            } => {
                let result = match build_client(&server_url, allow_insecure_remote_http, device_id)
                {
                    Ok(client) => client
                        .forgot_password(&username)
                        .await
                        .map_err(|error| error.classify()),
                    Err(_) => Err(ErrorClass::Unexpected),
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ForgotPasswordFinished { request_id, result },
                )
                .await;
            }
            WorkerCommand::QuickConnectPoll { request_id } => {
                let outcome = match quick_connect.as_ref() {
                    Some(flow) => quick_connect_outcome(
                        (flow.client.quick_connect_status(flow.request.secret())).await,
                    ),
                    None => PollOutcome::Error,
                };
                send_event(
                    events,
                    ctx,
                    WorkerEvent::QuickConnectPolled {
                        request_id,
                        outcome,
                    },
                )
                .await;
            }
            WorkerCommand::QuickConnectAuthenticate { request_id, saved } => {
                let Some(flow) = quick_connect.take() else {
                    send_event(
                        events,
                        ctx,
                        WorkerEvent::ConnectionFailed {
                            request_id: Some(request_id),
                            message: "Quick Connect is no longer active. Start again.".into(),
                        },
                    )
                    .await;
                    return;
                };
                let auth_result = (flow
                    .client
                    .authenticate_with_quick_connect(flow.request.secret()))
                .await;
                let new_session = match auth_result {
                    Ok(session) => session,
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::ConnectionFailed {
                                request_id: Some(request_id),
                                message: error.to_string(),
                            },
                        )
                        .await;
                        return;
                    }
                };
                let identity = flow.identity.clone();
                let user = new_session.user.clone();
                let scoped_saved = {
                    let base = saved.scope.split("::").next().unwrap_or(saved.scope.as_str());
                    let normalized = user.name.trim().to_ascii_lowercase();
                    let scope = if normalized.is_empty() {
                        saved.scope.clone()
                    } else {
                        format!("{base}::{normalized}")
                    };
                    SavedSignInRequest {
                        scope,
                        remember: saved.remember,
                    }
                };
                saved_sign_in = saved_sign_in::apply_after_sign_in(
                    &events.saved_sign_in,
                    &scoped_saved,
                    &flow.client,
                    identity.id.as_deref(),
                    new_session.token_for_credential_store().as_str(),
                );
                client = Some(flow.client);
                session = Some(new_session);
                session_socket =
                    start_session_socket(client.as_ref(), session.as_ref(), events).await;
                clock_sampler = clock_sampler::start(client.as_ref(), session.as_ref(), events);
                server = Some(identity.clone());
                send_event(
                    events,
                    ctx,
                    WorkerEvent::CatalogLoading {
                        request_id,
                        server: identity.clone(),
                        user: user.clone(),
                    },
                )
                .await;
                let page_result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        (client.list_items(
                            session,
                            &item_query(
                                0,
                                None,
                                None,
                                None,
                                ItemSortBy::SortName,
                                ItemSortOrder::Ascending,
                                None,
                            ),
                        ))
                        .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                handle_items_result(
                    page_result,
                    request_id,
                    Epoch::NONE,
                    identity,
                    user,
                    events,
                    ctx,
                    &mut client,
                    &mut session,
                    &mut server,
                    &mut playback_info_cache,
                )
                .await;
            }
            WorkerCommand::QuickConnectCancel { request_id } => {
                if quick_connect
                    .as_ref()
                    .is_some_and(|flow| flow.request_id == request_id)
                {
                    quick_connect = None;
                }
            }
            WorkerCommand::LoadDashboard { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => load_dashboard(client, session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(snapshot) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::DashboardLoaded {
                                request_id,
                                load: AdminLoad::Loaded(Box::new(snapshot)),
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(ApiError::Forbidden) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::DashboardLoaded {
                                request_id,
                                load: AdminLoad::Refused,
                            },
                        )
                        .await
                    }
                    Err(_) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::DashboardLoaded {
                                request_id,
                                load: AdminLoad::Failed,
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::RefreshAllLibraries { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.refresh_all_libraries(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Library scan started.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::StartScheduledTask {
                request_id,
                task_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.start_scheduled_task(session, &task_id).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Scheduled task started.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::RestartServer { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.restart_server(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Server restart requested.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ShutdownServer { request_id } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => client.shutdown_server(session).await,
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Server shutdown requested.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::SendSessionMessage {
                request_id,
                session_id,
                header,
                text,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client
                            .send_session_message(session, &session_id, &header, &text)
                            .await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Session message sent.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::RevokeDevice {
                request_id,
                device_id,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        client.revoke_device(session, &device_id).await
                    }
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("Device revoked.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::ResetAdminUserPassword {
                request_id,
                generation,
                user_id,
                new_password,
            } => {
                let _ = generation;
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) if user_may_manage_admin_users(&session.user) => {
                        client
                            .reset_user_password(session, &user_id, new_password)
                            .await
                    }
                    (Some(_), Some(_)) => Err(ApiError::Forbidden),
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Ok(()) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: Some("User password updated.".to_owned()),
                                error: None,
                            },
                        )
                        .await
                    }
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    Err(error) => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminActionFinished {
                                request_id,
                                message: None,
                                error: Some(error.to_string()),
                            },
                        )
                        .await
                    }
                }
            }
            WorkerCommand::LoadAdminUsers {
                request_id,
                generation,
            } => {
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) if user_may_manage_admin_users(&session.user) => {
                        client.list_admin_users(session).await
                    }
                    (Some(_), Some(_)) => Err(ApiError::Forbidden),
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    result => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminUsersLoaded {
                                request_id,
                                generation,
                                result: result.map_err(|error| error.classify()),
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::AdminUserMutation {
                request_id,
                generation,
                operation,
            } => {
                let kind = operation.kind();
                let result = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) if user_may_manage_admin_users(&session.user) => {
                        match operation {
                            AdminUserOperation::Create { name, password } => client
                                .create_user(session, &name, Some(password))
                                .await
                                .map(Some),
                            AdminUserOperation::Rename { user_id, name } => client
                                .update_user_name(session, &user_id, &name)
                                .await
                                .map(|()| None),
                            AdminUserOperation::PolicyPatch { user_id, changes } => client
                                .update_user_policy(session, &user_id, &changes)
                                .await
                                .map(|()| None),
                            AdminUserOperation::Delete { user_id } => {
                                client.delete_user(session, &user_id).await.map(|()| None)
                            }
                        }
                    }
                    (Some(_), Some(_)) => Err(ApiError::Forbidden),
                    _ => Err(ApiError::InvalidConfiguration),
                };
                match result {
                    Err(ApiError::ReauthenticationRequired) => {
                        reset_after_reauthentication_required(
                            &mut session,
                            &mut client,
                            &mut server,
                            &mut playback_info_cache,
                        );
                        send_event(events, ctx, reauthentication_required_event(request_id)).await;
                    }
                    result => {
                        send_event(
                            events,
                            ctx,
                            WorkerEvent::AdminUserMutationFinished {
                                request_id,
                                generation,
                                kind,
                                result: result.map_err(|error| error.classify()),
                            },
                        )
                        .await;
                    }
                }
            }
            WorkerCommand::DownloadsOpen { dir } => {
                let event = match downloads::open(&dir) {
                    Ok(manager) => {
                        let event = downloads::list_event(Some(&manager));
                        downloads = Some(Arc::new(manager));
                        event
                    }
                    Err(message) => WorkerEvent::DownloadsOpenFailed { message: message.to_owned() },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::DownloadsList => {
                let event = downloads::list_event(downloads.as_deref());
                send_event(events, ctx, event).await;
                if let Some(event) = downloads::background_error_event(downloads.as_deref()) {
                    send_event(events, ctx, event).await;
                }
            }
            WorkerCommand::DownloadStart { item_id } => {
                let event = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        let auth = client.session_authorization(session);
                        let base_url = client.server_base_url();
                        match downloads::session_owner(session) {
                            Ok(owner) => downloads::start_job(
                                downloads.as_deref(),
                                &owner,
                                base_url,
                                &item_id,
                                &auth,
                            ),
                            Err(message) => Err(message),
                        }
                    }
                    _ => Err(downloads::SIGN_IN_MESSAGE),
                };
                send_event(events, ctx, WorkerEvent::DownloadStartFinished { item_id, result: event.map_err(str::to_owned) }).await;
            }
            WorkerCommand::DownloadPause { item_id } => {
                let event = downloads::pause_event(downloads.as_deref(), &item_id);
                send_event(events, ctx, event).await;
            }
            WorkerCommand::DownloadResume { item_id } => {
                let event = match (client.as_ref(), session.as_ref()) {
                    (Some(client), Some(session)) => {
                        let auth = client.session_authorization(session);
                        let base_url = client.server_base_url();
                        match downloads::session_owner(session) {
                            Ok(owner) => downloads::resume_event(
                                downloads.as_deref(),
                                &owner,
                                base_url,
                                &item_id,
                                &auth,
                            ),
                            Err(message) => downloads::failure_event(message),
                        }
                    }
                    _ => downloads::failure_event(downloads::SIGN_IN_MESSAGE),
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::DownloadPlay {
                request_id,
                item_id,
                row_owner,
            } => {
                // Local playback is deliberately not gated on `client`: a committed
                // download must play while disconnected, and this arm never reads
                // credentials or builds a server request. A live session still decides the
                // owner; the saved row is used only while signed out.
                let event = match session.as_ref() {
                    Some(session) => match downloads::session_owner(session) {
                        Ok(owner) => {
                            downloads::play_event(downloads.as_deref(), request_id, &item_id, &owner)
                        }
                        Err(message) => downloads::play_failed(request_id, &item_id, message),
                    },
                    None => match row_owner {
                        Some(owner) => downloads::play_event(
                            downloads.as_deref(),
                            request_id,
                            &item_id,
                            &owner,
                        ),
                        None => downloads::owner_unknown_event(request_id, &item_id),
                    },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::DownloadVerify {
                request_id,
                item_id,
                row_owner,
            } => {
                let event = match session.as_ref() {
                    Some(session) => match downloads::session_owner(session) {
                        Ok(owner) => downloads::verify_event(
                            downloads.as_deref(),
                            request_id,
                            &item_id,
                            &owner,
                        ),
                        Err(message) => downloads::verify_failed(request_id, &item_id, message),
                    },
                    None => match row_owner {
                        Some(owner) => downloads::verify_event(
                            downloads.as_deref(),
                            request_id,
                            &item_id,
                            &owner,
                        ),
                        None => downloads::verify_failed(
                            request_id,
                            &item_id,
                            "This download was saved without an owner. Download it again to play it.",
                        ),
                    },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::ApplyUpdate { request_id, job } => {
                let outcome = update::run_apply(*job).await;
                send_event(
                    events,
                    ctx,
                    WorkerEvent::UpdateFinished {
                        request_id,
                        outcome,
                    },
                )
                .await;
            }
            WorkerCommand::RollbackUpdate {
                request_id,
                store_dir,
            } => {
                let outcome = update::run_rollback(store_dir).await;
                send_event(
                    events,
                    ctx,
                    WorkerEvent::UpdateFinished {
                        request_id,
                        outcome,
                    },
                )
                .await;
            }
            WorkerCommand::ReconcileUpdate {
                store_dir,
                running_version,
            } => {
                let result = update::run_reconcile_startup(store_dir, running_version).await;
                send_event(events, ctx, WorkerEvent::UpdateReconciled { result }).await;
            }
            WorkerCommand::MarkUpdateHealthy {
                store_dir,
                running_version,
            } => {
                update::run_mark_healthy(store_dir, running_version).await;
            }
            WorkerCommand::CheckLatestRelease {
                request_id,
                channel,
            } => {
                let result = release_check::fetch_latest(env!("CARGO_PKG_VERSION"), channel).await;
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ReleaseCheckFinished { request_id, result },
                )
                .await;
            }
            WorkerCommand::InstallRelease {
                request_id,
                version,
                download_url,
                sha256_url,
                profile_name,
            } => {
                let progress_version = version.clone();
                let result = release_check::download_and_launch_release(
                    &version,
                    &download_url,
                    sha256_url.as_deref(),
                    profile_name.as_deref(),
                    |stage| {
                        let _ = events.sender.try_send(WorkerEvent::ReleaseInstallProgress {
                            request_id,
                            version: progress_version.clone(),
                            stage,
                        });
                        ctx.request_repaint();
                    },
                )
                .await;
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ReleaseInstallFinished {
                        request_id,
                        version,
                        result,
                    },
                )
                .await;
            }
            WorkerCommand::ConfigureMediaRequests { request_id, config } => {
                // Build the replacement set off to the side and publish it in
                // one Arc swap. Reads already running keep the old set alive.
                let mut services = media_requests::MediaRequestsServices::default();
                let configured = services.configure(config);
                media_requests = Arc::new(services);
                send_event(
                    events,
                    ctx,
                    WorkerEvent::MediaRequestsConfigured {
                        request_id,
                        services: configured,
                    },
                )
                .await;
            }
            WorkerCommand::DetectServiceBridge {
                request_id,
                allow_radarr,
                allow_sonarr,
            } => {
                if let (Some(client), Some(session)) = (client.as_ref(), session.as_ref())
                    && session.user.is_administrator()
                    && let Ok(capabilities) = client.service_capabilities(session).await
                {
                    Arc::make_mut(&mut media_requests).apply_service_bridge(
                        client,
                        session,
                        &capabilities,
                        allow_radarr,
                        allow_sonarr,
                    );
                }
                let configured = media_requests.configured();
                send_event(
                    events,
                    ctx,
                    WorkerEvent::ServiceBridgeDetected {
                        request_id,
                        services: configured,
                    },
                )
                .await;
            }
            WorkerCommand::MediaRequests { command } => {
                let event = media_requests::execute_with_addon(
                    command,
                    &media_requests,
                    stream_addon.as_deref(),
                )
                .await;
                send_event(events, ctx, WorkerEvent::MediaRequests { event }).await;
            }
            WorkerCommand::ConfigureStreamAddon { request_id, config } => {
                stream_addon = config
                    .and_then(|access| access.stream_addon_client().ok())
                    .map(Arc::new);
                send_event(
                    events,
                    ctx,
                    WorkerEvent::StreamAddonConfigured {
                        request_id,
                        configured: stream_addon.is_some(),
                    },
                )
                .await;
            }
            WorkerCommand::StartExternalStream {
                generation,
                title,
                url,
                headers,
            } => {
                let event = match start_external_stream_relay(&url, headers) {
                    Ok((relay_url, relay)) => WorkerEvent::ExternalStreamReady {
                        generation,
                        title,
                        relay_url,
                        relay,
                    },
                    Err(message) => WorkerEvent::ExternalStreamFailed {
                        generation,
                        message: message.to_owned(),
                    },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::StartTorrentStream {
                generation,
                title,
                magnet_or_hash,
                file_idx,
            } => {
                let target = torrent_stream::TorrentStreamTarget {
                    title: title.clone(),
                    magnet_or_hash,
                    file_idx,
                };
                let event = match torrent_stream::start_embedded_stream(&target).await {
                    Ok(active) => match start_external_stream_relay(
                        &zeroize::Zeroizing::new(active.local_url().to_owned()),
                        vec![],
                    ) {
                        Ok((relay_url, relay)) => WorkerEvent::ExternalStreamReady {
                            generation,
                            title,
                            relay_url,
                            relay: relay.with_upstream(active),
                        },
                        Err(message) => WorkerEvent::ExternalStreamFailed {
                            generation,
                            message: message.to_owned(),
                        },
                    },
                    Err(message) => WorkerEvent::ExternalStreamFailed {
                        generation,
                        message,
                    },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::LoadExternalArtwork { generation, key, url } => {
                let is_backdrop = key.starts_with("seerr:hero:");
                let event = match media_requests.fetch_external_artwork_sized(&url, is_backdrop)
                    .await
                {
                    Ok(bytes) => match decode_external_artwork(bytes, is_backdrop, events).await {
                        Ok((width, height, rgba)) => WorkerEvent::ExternalArtworkLoaded {
                            generation,
                            key,
                            width: width as usize,
                            height: height as usize,
                            rgba,
                        },
                        Err(()) => WorkerEvent::ExternalArtworkFailed { generation, key },
                    },
                    Err(()) => WorkerEvent::ExternalArtworkFailed { generation, key },
                };
                send_event(events, ctx, event).await;
            }
            WorkerCommand::Shutdown => (),
        }
    }
    .await;
    // The socket belongs to a session. Any path that ends the session (sign-out, expiry,
    // failed sign-in) drops it here, and the drop stops its thread.
    let quality_info_cache = quality_info_cache.filter(|_| session.is_some());
    let session_socket = session_socket.filter(|_| session.is_some());
    let clock_sampler = clock_sampler.filter(|_| session.is_some());
    if had_session && session.is_none() {
        // An expired login can end a session without an explicit Disconnect command.
        media_requests = Arc::default();
    }
    *state = WorkerState {
        client,
        session,
        server,
        playback_info_cache,
        quality_info_cache,
        quick_connect,
        downloads,
        session_socket,
        clock_sampler,
        saved_sign_in,
        relay_http,
        media_requests,
        stream_addon,
    };
}

fn start_external_stream_relay(
    raw_url: &zeroize::Zeroizing<String>,
    headers: Vec<(String, zeroize::Zeroizing<String>)>,
) -> Result<
    (
        jellyfin_playback_relay::RelayPlaybackUrl,
        jellyfin_playback_relay::RelayHandle,
    ),
    &'static str,
> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "Invalid external stream URL.")?;
    if !matches!(parsed.scheme(), "https" | "http")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("External stream URL must be HTTP(S) without credentials.");
    }
    let origin = parsed.origin().ascii_serialization();
    let source_headers: Vec<(String, zeroize::Zeroizing<String>)> = headers
        .into_iter()
        .take(32)
        .filter(|(k, v)| !k.trim().is_empty() && !v.contains('\r') && !v.contains('\n'))
        .collect();
    let url = if trimmed.len() == raw_url.len() {
        raw_url.clone()
    } else {
        zeroize::Zeroizing::new(trimmed.to_owned())
    };
    let source_request =
        jellyfin_api::PlaybackSourceRequest::from_external_zeroizing(url, source_headers);
    jellyfin_playback_relay::start_external_relay(&origin, source_request)
        .map_err(|_| "Could not start the local playback relay for this stream.")
}

async fn run_metadata_op(
    client: &JellyfinClient,
    session: &Session,
    item_id: &str,
    op: MetadataOp,
) -> Result<MetadataReply, ApiError> {
    Ok(match op {
        MetadataOp::Load => {
            MetadataReply::Loaded(Box::new(client.get_item_metadata(session, item_id).await?))
        }
        MetadataOp::Save { item, fields } => {
            client.update_item_metadata(session, &item, &fields).await?;
            MetadataReply::Saved
        }
        MetadataOp::Search { item_type, query } => MetadataReply::SearchResults(
            client
                .remote_search(session, item_id, &item_type, &query)
                .await?,
        ),
        MetadataOp::Apply {
            result,
            replace_images,
        } => {
            client
                .apply_remote_search_result(session, item_id, &result, replace_images)
                .await?;
            MetadataReply::Applied
        }
        MetadataOp::ListImages => {
            MetadataReply::Images(client.item_images(session, item_id).await?)
        }
        MetadataOp::RemoteImages {
            image_type,
            all_languages,
            start_index,
            limit,
        } => {
            let page = client
                .remote_images_page(
                    session,
                    item_id,
                    image_type,
                    all_languages,
                    start_index,
                    limit,
                )
                .await?;
            MetadataReply::RemoteImagesPage {
                start_index: page.start_index,
                total_record_count: page.total_record_count,
                images: page.images,
            }
        }
        MetadataOp::Download { image_type, url } => {
            client
                .download_remote_image(session, item_id, image_type, &url)
                .await?;
            MetadataReply::ImagesChanged
        }
        MetadataOp::DeleteImage { image_type, index } => {
            client
                .delete_item_image(session, item_id, image_type, index)
                .await?;
            MetadataReply::ImagesChanged
        }
    })
}

// Hold the permit in the blocking task even if its async caller is cancelled.
async fn run_decoder<T: Send + 'static>(
    events: &WorkerSink,
    decode: impl FnOnce() -> Result<T, ()> + Send + 'static,
) -> Result<T, ()> {
    let permit = events
        .decoders
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        decode()
    })
    .await
    .map_err(|_| ())?
}

fn decode_bounded_artwork(
    bytes: Vec<u8>,
    max_width: u32,
    max_height: u32,
    max_alloc: u64,
) -> Result<image::DynamicImage, ()> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ())?;
    if !matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png)) {
        return Err(());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_width);
    limits.max_image_height = Some(max_height);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    reader.decode().map_err(|_| ())
}

async fn decode_metadata_thumbnail(
    bytes: Vec<u8>,
    events: &WorkerSink,
) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || decode_metadata_thumbnail_bytes(bytes)).await
}

/// Provider previews can be poster-sized; they are decoded with bounded limits, then shrunk
/// to a small preview so a dialog of results keeps little texture memory.
fn decode_metadata_thumbnail_bytes(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    const MAX_SOURCE_DIMENSION: u32 = 4_000;
    const MAX_SOURCE_ALLOC: u64 = 64 * 1024 * 1024;
    const PREVIEW_DIMENSION: u32 = 240;
    let decoded = decode_bounded_artwork(
        bytes,
        MAX_SOURCE_DIMENSION,
        MAX_SOURCE_DIMENSION,
        MAX_SOURCE_ALLOC,
    )?;
    let image = if decoded.width() > PREVIEW_DIMENSION || decoded.height() > PREVIEW_DIMENSION {
        decoded.thumbnail(PREVIEW_DIMENSION, PREVIEW_DIMENSION)
    } else {
        decoded
    }
    .into_rgba8();
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok((width, height, image.into_raw()))
}

/// Why a subtitle search or download did not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubtitleRequestError {
    /// The user may not manage subtitles on this server (HTTP 403).
    Forbidden,
    /// Anything else: the server, the network or the provider failed.
    Failed,
}

impl SubtitleRequestError {
    fn from_api(error: ApiError) -> Self {
        tracing::debug!(%error, "subtitle request failed");
        if matches!(error, ApiError::Forbidden) {
            Self::Forbidden
        } else {
            Self::Failed
        }
    }
}

/// An external subtitle copied from the server to a local file the player can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedSubtitle {
    pub path: PathBuf,
    pub title: Option<String>,
    pub language: Option<String>,
    pub select: bool,
    /// True only when the viewer explicitly chose this subtitle (for example from subtitle
    /// search), so automatic language memory must not replace that choice.
    pub user_choice: bool,
}

/// How often the stream list is read again while the server is still saving a download.
const SUBTITLE_STREAM_RETRIES: u32 = 3;

/// Downloads `subtitle_id` to the server, then, for the player, copies the external text
/// subtitles that appeared on the item to local files.
async fn download_remote_subtitle(
    client: &JellyfinClient,
    session: &Session,
    item_id: &str,
    subtitle_id: &str,
    for_player: bool,
) -> Result<Vec<DownloadedSubtitle>, SubtitleRequestError> {
    let before = if for_player {
        client
            .item_subtitle_streams(session, item_id)
            .await
            .map_err(SubtitleRequestError::from_api)?
    } else {
        Vec::new()
    };
    client
        .download_remote_subtitle(session, item_id, subtitle_id)
        .await
        .map_err(SubtitleRequestError::from_api)?;
    if !for_player {
        return Ok(Vec::new());
    }
    // The server saves the file and rescans the item; the new stream can take a moment to
    // appear, so the list is read a few times before giving up on loading it now.
    let mut added = Vec::new();
    for attempt in 0..SUBTITLE_STREAM_RETRIES {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
        let Ok(after) = client.item_subtitle_streams(session, item_id).await else {
            continue;
        };
        added = after
            .into_iter()
            .filter(|stream| stream.is_external && stream.is_text && !stream.codec.is_empty())
            .filter(|stream| !before.contains(stream))
            .collect::<Vec<_>>();
        if !added.is_empty() {
            break;
        }
    }
    let mut files = Vec::new();
    for stream in added.into_iter().take(4) {
        let bytes = match client.subtitle_stream_file(session, item_id, &stream).await {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::debug!(%error, "downloaded subtitle could not be read back");
                continue;
            }
        };
        let name = format!(
            "{}-{}-{}.{}",
            safe_file_part(item_id),
            safe_file_part(&stream.media_source_id),
            stream.index,
            stream.codec
        );
        let written = tokio::task::spawn_blocking(move || write_subtitle_file(&name, &bytes))
            .await
            .ok()
            .flatten();
        if let Some(path) = written {
            files.push(DownloadedSubtitle {
                path,
                title: stream.title,
                language: stream.language,
                select: true,
                user_choice: true,
            });
        }
    }
    Ok(files)
}

/// Letters, digits and `-` only, at most 64 characters, so the name cannot leave its folder.
fn safe_file_part(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect()
}

/// Writes one subtitle file into the app's cache folder, replacing an older copy.
fn write_subtitle_file(name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let folder = kattri_platform::app_dirs::AppDirs::get()?
        .cache_dir()
        .join("subtitles");
    write_subtitle_file_in(&folder, name, bytes)
}

fn write_subtitle_file_in(folder: &Path, name: &str, bytes: &[u8]) -> Option<PathBuf> {
    std::fs::create_dir_all(folder).ok()?;
    let path = folder.join(name);
    static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);
    let temp_path = folder.join(format!(
        ".subtitle-{}-{}.part",
        std::process::id(),
        TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::write(&temp_path, bytes).is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return None;
    }
    #[cfg(windows)]
    if path.exists() && std::fs::remove_file(&path).is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return None;
    }
    if std::fs::rename(&temp_path, &path).is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return None;
    }
    Some(path)
}

/// Trickplay sheets are larger than card artwork (a 10x10 sheet of 320 px thumbnails is
/// 3200x1800), so they get their own bounds.
async fn decode_trickplay_sheet(
    bytes: Vec<u8>,
    events: &WorkerSink,
) -> Result<egui::ColorImage, ()> {
    run_decoder(events, move || decode_trickplay_sheet_bytes(bytes)).await
}

fn decode_trickplay_sheet_bytes(bytes: Vec<u8>) -> Result<egui::ColorImage, ()> {
    const MAX_DIMENSION: u32 = 6_400;
    const MAX_ALLOC: u64 = 96 * 1024 * 1024;
    let image = decode_bounded_artwork(bytes, MAX_DIMENSION, MAX_DIMENSION, MAX_ALLOC)?;
    let size = [image.width() as usize, image.height() as usize];
    crate::trickplay::sheet_bytes(size).ok_or(())?;
    // JPEG sheets can go directly from RGB to the final texture pixels. Keep conversion
    // under the decoder permit so the UI only has to enqueue the upload.
    Ok(match image {
        image::DynamicImage::ImageRgb8(rgb) => egui::ColorImage::from_rgb(size, &rgb),
        other => crate::trickplay::sheet_image(size, &other.into_rgba8()),
    })
}

fn decode_external_artwork_bytes(
    bytes: Vec<u8>,
    is_backdrop: bool,
) -> Result<(u32, u32, Vec<u8>), ()> {
    const MAX_INPUT_DIMENSION: u32 = 4096;
    const MAX_INPUT_ALLOC: u64 = 64 * 1024 * 1024;
    let (max_w, max_h) = if is_backdrop { (1280, 720) } else { (360, 540) };
    let image = decode_bounded_artwork(
        bytes,
        MAX_INPUT_DIMENSION,
        MAX_INPUT_DIMENSION,
        MAX_INPUT_ALLOC,
    )?;
    let image = if image.width() > max_w || image.height() > max_h {
        image.thumbnail(max_w, max_h)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok((width, height, rgba.into_raw()))
}

async fn decode_external_artwork(
    bytes: Vec<u8>,
    is_backdrop: bool,
    events: &WorkerSink,
) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || {
        decode_external_artwork_bytes(bytes, is_backdrop)
    })
    .await
}

async fn decode_artwork(bytes: Vec<u8>, events: &WorkerSink) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || decode_primary_artwork(bytes)).await
}

/// Backdrops fill the hero and the detail header, so they get larger limits than card
/// artwork (which is capped at 512x768 and would reject a full-width backdrop).
async fn decode_backdrop(
    bytes: Vec<u8>,
    events: &WorkerSink,
    ambient: bool,
) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || {
        if ambient {
            decode_ambient_backdrop_artwork(bytes)
        } else {
            decode_backdrop_artwork(bytes)
        }
    })
    .await
}

async fn decode_live_tv_logo(
    bytes: Vec<u8>,
    events: &WorkerSink,
) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || decode_live_tv_logo_image(bytes)).await
}

// Logos are requested at 640x240 and drawn inside roughly 340x96 pt, so they get
// logo-sized bounds instead of the backdrop decoder's 3840x2160 cap.
async fn decode_logo(bytes: Vec<u8>, events: &WorkerSink) -> Result<(u32, u32, Vec<u8>), ()> {
    run_decoder(events, move || decode_logo_artwork(bytes)).await
}

async fn decode_photo_image(
    bytes: Vec<u8>,
    full_size: bool,
    photo_index: usize,
    visible: bool,
    events: &WorkerSink,
) -> Result<(u32, u32, Vec<u8>), ()> {
    #[cfg(feature = "photo-counters")]
    let counters = events.photo_decode_counters.clone();
    run_decoder(events, move || {
        #[cfg(feature = "photo-counters")]
        {
            decode_photo_image_bytes_counted(bytes, full_size, photo_index, visible, &counters)
        }
        #[cfg(not(feature = "photo-counters"))]
        {
            let _ = (photo_index, visible);
            decode_photo_image_bytes(bytes, full_size)
        }
    })
    .await
}

#[cfg(feature = "photo-counters")]
pub(crate) fn decode_photo_image_bytes_counted(
    bytes: Vec<u8>,
    full_size: bool,
    photo_index: usize,
    visible: bool,
    counters: &kattri_client_core::photo_grid::DecodeCounters,
) -> Result<(u32, u32, Vec<u8>), ()> {
    let decoded = decode_photo_image_bytes(bytes, full_size)?;
    counters.record_decode(photo_index, visible);
    Ok(decoded)
}

fn decode_photo_image_bytes(bytes: Vec<u8>, full_size: bool) -> Result<(u32, u32, Vec<u8>), ()> {
    const THUMBNAIL_MAX_DIMENSION: u32 = 512;
    const THUMBNAIL_MAX_ALLOC: u64 = 4 * 1024 * 1024;
    const FULL_SIZE_MAX_DIMENSION: u32 = 8_000;
    const FULL_SIZE_MAX_ALLOC: u64 = 256 * 1024 * 1024;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ())?;
    if !matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png)) {
        return Err(());
    }
    let (max_dimension, max_alloc) = if full_size {
        (FULL_SIZE_MAX_DIMENSION, FULL_SIZE_MAX_ALLOC)
    } else {
        (THUMBNAIL_MAX_DIMENSION, THUMBNAIL_MAX_ALLOC)
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_dimension);
    limits.max_image_height = Some(max_dimension);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| ())?;
    let orientation = decoder.orientation().map_err(|_| ())?;
    let mut decoded = image::DynamicImage::from_decoder(decoder).map_err(|_| ())?;
    decoded.apply_orientation(orientation);
    let image = decoded.into_rgba8();
    let (width, height) = (image.width(), image.height());
    let rgba = image.into_raw();
    let expected_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(())?;
    if width == 0
        || height == 0
        || width > max_dimension
        || height > max_dimension
        || rgba.len() != expected_len
        || u64::try_from(rgba.len()).map_err(|_| ())? > max_alloc
    {
        return Err(());
    }
    Ok((width, height, rgba))
}

fn decode_live_tv_logo_image(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    const MAX_DECODED_BYTES: usize = 1024 * 1024;
    let image = decode_bounded_artwork(bytes, 128, 128, MAX_DECODED_BYTES as u64)?.into_rgba8();
    let (width, height) = (image.width(), image.height());
    let decoded_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(())?;
    let rgba = image.into_raw();
    if width == 0 || height == 0 || rgba.len() != decoded_len || rgba.len() > MAX_DECODED_BYTES {
        return Err(());
    }
    Ok((width, height, rgba))
}

fn decode_logo_artwork(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    const MAX_DECODE_DIMENSION: u32 = 1280;
    const MAX_DECODE_ALLOC: u64 = 16 * 1024 * 1024;
    const TARGET_WIDTH: u32 = 640;
    const TARGET_HEIGHT: u32 = 240;
    let decoded = decode_bounded_artwork(
        bytes,
        MAX_DECODE_DIMENSION,
        MAX_DECODE_DIMENSION,
        MAX_DECODE_ALLOC,
    )?;
    // A server that ignored the requested size still yields a logo-sized texture.
    let image = if decoded.width() > TARGET_WIDTH || decoded.height() > TARGET_HEIGHT {
        decoded.resize(
            TARGET_WIDTH,
            TARGET_HEIGHT,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        decoded
    }
    .into_rgba8();
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok((width, height, image.into_raw()))
}

fn decode_primary_artwork(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    let image = decode_bounded_artwork(bytes, 512, 768, 8 * 1024 * 1024)?.into_rgba8();
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok((width, height, image.into_raw()))
}

fn decode_backdrop_artwork(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    let image = decode_bounded_artwork(
        bytes,
        BACKDROP_MAX_WIDTH,
        BACKDROP_MAX_HEIGHT,
        u64::from(BACKDROP_MAX_WIDTH) * u64::from(BACKDROP_MAX_HEIGHT) * 4,
    )?
    .into_rgba8();
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok((width, height, image.into_raw()))
}

fn decode_ambient_backdrop_artwork(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), ()> {
    let (width, height, rgba) = decode_backdrop_artwork(bytes)?;
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or(())?;
    let image = image::DynamicImage::ImageRgba8(image);
    let image = if image.width() > 480 {
        image.resize(480, u32::MAX, image::imageops::FilterType::Lanczos3)
    } else {
        image
    }
    .into_rgba8();
    let image = image::imageops::blur(&image, 6.0);
    Ok((image.width(), image.height(), image.into_raw()))
}

/// The request asks for 1920 wide; these bounds also accept a server that ignores maxWidth
/// on a 4K backdrop.
const BACKDROP_MAX_WIDTH: u32 = 3840;
const BACKDROP_MAX_HEIGHT: u32 = 2160;

#[cfg(test)]
mod ambient_backdrop_tests {
    use super::decode_ambient_backdrop_artwork;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    #[test]
    fn ambient_backdrop_blurs_contrast_and_bounds_tiny_images() {
        let checkerboard = RgbaImage::from_fn(960, 540, |x, y| {
            if (x + y) % 2 == 0 {
                Rgba([0, 0, 0, 255])
            } else {
                Rgba([255, 255, 255, 255])
            }
        });
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(checkerboard)
            .write_to(&mut encoded, ImageFormat::Png)
            .expect("encode checkerboard");
        let (width, height, rgba) = decode_ambient_backdrop_artwork(encoded.into_inner())
            .expect("decode ambient checkerboard");
        assert!(width <= 480 && width > 0 && height > 0);
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        assert!(rgba.as_chunks::<4>().0.iter().all(|pixel| {
            pixel[0] > 80 && pixel[0] < 175 && pixel[0] == pixel[1] && pixel[1] == pixel[2]
        }));

        let mut tiny = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(1, 1, Rgba([20, 40, 60, 255])))
            .write_to(&mut tiny, ImageFormat::Png)
            .expect("encode tiny backdrop");
        let (width, height, rgba) =
            decode_ambient_backdrop_artwork(tiny.into_inner()).expect("decode tiny backdrop");
        assert_eq!((width, height, rgba.len()), (1, 1, 4));
    }
}

async fn start_person_artwork_load(
    request_id: u64,
    name: String,
    tag: Option<String>,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
    ctx: egui::Context,
) {
    let (Some(client), Some(session)) = (client, session) else {
        send_event(&events, &ctx, WorkerEvent::PersonImageFailed { request_id }).await;
        return;
    };

    let result = (client.get_person_image(&session, &name, tag.as_deref())).await;
    match result {
        Ok(bytes) => match decode_artwork(bytes, &events).await {
            Ok((width, height, rgba)) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::PersonImageLoaded {
                        request_id,
                        name,
                        width,
                        height,
                        rgba,
                    },
                )
                .await
            }
            Err(()) => {
                send_event(&events, &ctx, WorkerEvent::PersonImageFailed { request_id }).await
            }
        },
        Err(ApiError::ReauthenticationRequired) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await
        }
        Err(_) => send_event(&events, &ctx, WorkerEvent::PersonImageFailed { request_id }).await,
    }
}

enum ArtworkImage {
    Primary(Option<String>),
    Chapter { index: usize, tag: String },
}

async fn start_primary_artwork_load(
    request_id: u64,
    item_id: String,
    image: ArtworkImage,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
    ctx: egui::Context,
) {
    let (Some(client), Some(session)) = (client, session) else {
        send_event(
            &events,
            &ctx,
            WorkerEvent::PrimaryArtworkFailed { request_id },
        )
        .await;
        return;
    };

    let (result, item_id) = match image {
        ArtworkImage::Chapter { index, tag } => (
            client
                .get_chapter_image(&session, &item_id, index, &tag)
                .await,
            format!("{item_id}:chapter:{index}"),
        ),
        ArtworkImage::Primary(tag) => (
            client
                .get_primary_image(&session, &item_id, tag.as_deref())
                .await,
            item_id,
        ),
    };
    match result {
        Ok(bytes) => match decode_artwork(bytes, &events).await {
            Ok((width, height, rgba)) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::PrimaryArtworkLoaded {
                        request_id,
                        item_id,
                        width,
                        height,
                        rgba,
                    },
                )
                .await
            }
            Err(()) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::PrimaryArtworkFailed { request_id },
                )
                .await
            }
        },
        Err(ApiError::ReauthenticationRequired) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await
        }
        Err(ApiError::HttpStatus(status)) if status.as_u16() == 404 => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::PrimaryArtworkNotFound { request_id },
            )
            .await
        }
        Err(_) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::PrimaryArtworkFailed { request_id },
            )
            .await
        }
    }
}

async fn start_logo_artwork_load(
    generation: u64,
    item_id: String,
    logo_target_id: String,
    image_tag: Option<String>,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
) {
    let (Some(client), Some(session)) = (client, session) else {
        return;
    };
    let Ok(bytes) = client
        .get_logo_image(&session, &logo_target_id, image_tag.as_deref())
        .await
    else {
        return;
    };
    if let Ok((width, height, rgba)) = decode_logo(bytes, &events).await {
        send_event(
            &events,
            &events.ctx,
            WorkerEvent::LogoArtworkLoaded {
                generation,
                item_id,
                width,
                height,
                rgba,
            },
        )
        .await;
    }
}

async fn start_backdrop_artwork_load(
    request_id: u64,
    item_id: String,
    ambient: bool,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
    ctx: egui::Context,
) {
    let (Some(client), Some(session)) = (client, session) else {
        send_event(
            &events,
            &ctx,
            WorkerEvent::BackdropArtworkFailed {
                request_id,
                item_id,
            },
        )
        .await;
        return;
    };

    let result = if ambient {
        client
            .get_ambient_backdrop_image(&session, &item_id, None)
            .await
            .map_err(|error| match error {
                ApiError::HttpStatus(reqwest::StatusCode::NOT_FOUND) => {
                    BackdropImageError::NotFoundOrEmptyImage
                }
                other => BackdropImageError::Api(other),
            })
    } else {
        client.get_backdrop_image(&session, &item_id).await
    };
    match result {
        Ok(bytes) => match decode_backdrop(bytes, &events, ambient).await {
            Ok((width, height, rgba)) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::BackdropArtworkLoaded {
                        request_id,
                        item_id,
                        width,
                        height,
                        rgba,
                    },
                )
                .await
            }
            Err(()) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::BackdropArtworkFailed {
                        request_id,
                        item_id,
                    },
                )
                .await
            }
        },
        Err(BackdropImageError::NotFoundOrEmptyImage) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::BackdropArtworkUnavailable {
                    request_id,
                    item_id,
                },
            )
            .await
        }
        Err(BackdropImageError::Api(ApiError::ReauthenticationRequired)) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await
        }
        Err(BackdropImageError::Api(_)) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::BackdropArtworkFailed {
                    request_id,
                    item_id,
                },
            )
            .await
        }
    }
}

struct LiveTvLogoRequest {
    request_id: u64,
    epoch: Epoch,
    channel_id: String,
    image_tag: Option<String>,
}

async fn start_live_tv_logo_load(
    request: LiveTvLogoRequest,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
    ctx: egui::Context,
) {
    let LiveTvLogoRequest {
        request_id,
        epoch,
        channel_id,
        image_tag,
    } = request;
    let (Some(client), Some(session)) = (client, session) else {
        send_event(
            &events,
            &ctx,
            WorkerEvent::LiveTvLogoFailed {
                request_id,
                epoch,
                channel_id,
            },
        )
        .await;
        return;
    };

    match client
        .get_live_tv_channel_logo(&session, &channel_id, image_tag.as_deref())
        .await
    {
        Ok(bytes) => match decode_live_tv_logo(bytes, &events).await {
            Ok((width, height, rgba)) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::LiveTvLogoLoaded {
                        request_id,
                        epoch,
                        channel_id,
                        width,
                        height,
                        rgba,
                    },
                )
                .await;
            }
            Err(()) => {
                send_event(
                    &events,
                    &ctx,
                    WorkerEvent::LiveTvLogoFailed {
                        request_id,
                        epoch,
                        channel_id,
                    },
                )
                .await;
            }
        },
        Err(ApiError::ReauthenticationRequired) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await;
        }
        Err(_) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::LiveTvLogoFailed {
                    request_id,
                    epoch,
                    channel_id,
                },
            )
            .await;
        }
    }
}

struct PhotoImageRequest {
    request_id: u64,
    item_id: String,
    image_tag: Option<String>,
    full_size: bool,
    photo_index: usize,
    visible: bool,
}

async fn start_photo_image_load(
    request: PhotoImageRequest,
    client: Option<JellyfinClient>,
    session: Option<Session>,
    events: WorkerSink,
    ctx: egui::Context,
) {
    let PhotoImageRequest {
        request_id,
        item_id,
        image_tag,
        full_size,
        photo_index,
        visible,
    } = request;
    let (Some(client), Some(session)) = (client, session) else {
        send_photo_image_failure(request_id, item_id, full_size, &events, &ctx).await;
        return;
    };

    let result = if full_size {
        client
            .get_photo_full_size_image(&session, &item_id, image_tag.as_deref())
            .await
    } else {
        client
            .get_photo_thumbnail(&session, &item_id, image_tag.as_deref())
            .await
    };
    match result {
        Ok(bytes) => {
            match decode_photo_image(bytes, full_size, photo_index, visible, &events).await {
                Ok((width, height, rgba)) => {
                    let event = if full_size {
                        WorkerEvent::PhotoFullSizeLoaded {
                            request_id,
                            item_id,
                            width,
                            height,
                            rgba,
                        }
                    } else {
                        WorkerEvent::PhotoThumbnailLoaded {
                            request_id,
                            item_id,
                            width,
                            height,
                            rgba,
                        }
                    };
                    send_event(&events, &ctx, event).await;
                }
                Err(()) => {
                    send_photo_image_failure(request_id, item_id, full_size, &events, &ctx).await
                }
            }
        }
        Err(ApiError::ReauthenticationRequired) => {
            send_event(
                &events,
                &ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await;
        }
        Err(_) => send_photo_image_failure(request_id, item_id, full_size, &events, &ctx).await,
    }
}

async fn send_photo_image_failure(
    request_id: u64,
    item_id: String,
    full_size: bool,
    events: &WorkerSink,
    ctx: &egui::Context,
) {
    let event = if full_size {
        WorkerEvent::PhotoFullSizeFailed {
            request_id,
            item_id,
        }
    } else {
        WorkerEvent::PhotoThumbnailFailed {
            request_id,
            item_id,
        }
    };
    send_event(events, ctx, event).await;
}

/// The read-only admin calls. Only the decoded counts and names reach the UI.
async fn load_dashboard(
    client: &JellyfinClient,
    session: &Session,
) -> Result<AdminSnapshot, ApiError> {
    let server = client.server_info(session).await?;
    let libraries = client.virtual_folders(session).await?;
    let sessions_list = client.active_sessions(session).await?;
    let active_sessions = sessions_list.len();
    let users = client.user_counts(session).await?;
    let tasks = client.scheduled_tasks(session).await?;
    let item_counts = match client.item_counts(session).await {
        Ok(counts) => Some(counts),
        Err(ApiError::ReauthenticationRequired) => return Err(ApiError::ReauthenticationRequired),
        Err(ApiError::Forbidden) => return Err(ApiError::Forbidden),
        Err(_) => None,
    };
    let activity_entries = match client.activity_log_entries(session, 25).await {
        Ok(entries) => entries,
        Err(ApiError::ReauthenticationRequired) => return Err(ApiError::ReauthenticationRequired),
        Err(_) => Vec::new(),
    };
    let mut library_item_counts = Vec::with_capacity(libraries.len().min(MAX_COUNTED_LIBRARIES));
    for library in libraries.iter().take(MAX_COUNTED_LIBRARIES) {
        let count = match library.item_id.as_deref() {
            Some(id) => match client.library_item_count(session, id).await {
                Ok(count) => count,
                // A revoked admin right must hide the section, not crash it.
                Err(ApiError::Forbidden) => return Err(ApiError::Forbidden),
                // One unreadable count must not hide the whole dashboard.
                Err(_) => None,
            },
            None => None,
        };
        library_item_counts.push(count);
    }
    Ok(AdminSnapshot::from_reads(
        &server,
        &libraries,
        &library_item_counts,
        active_sessions,
        users,
        &tasks,
        item_counts,
        sessions_list,
        activity_entries,
    ))
}

async fn load_home_row(
    client: &JellyfinClient,
    session: &Session,
    row: HomeRowKind,
) -> Result<Vec<BaseItemDto>, ApiError> {
    let mut items = match row {
        HomeRowKind::ContinueWatching => client.resume_items(session, HOME_ROW_LIMIT).await?.items,
        HomeRowKind::NextUp => client.next_up(session, HOME_ROW_LIMIT).await?.items,
        HomeRowKind::LatestMovies => {
            client
                .latest_items_of_type(session, None, Some("Movie"), HOME_ROW_LIMIT)
                .await?
        }
        HomeRowKind::LatestShows => {
            client
                .latest_items_of_type(session, None, Some("Series"), HOME_ROW_LIMIT)
                .await?
        }
    };
    items.truncate(HOME_ROW_LIMIT as usize);
    Ok(items)
}

async fn list_music_album_tracks(
    client: &JellyfinClient,
    session: &Session,
    album_id: &str,
) -> Result<Vec<BaseItemDto>, ApiError> {
    const PAGE_SIZE: u32 = 100;
    let mut start_index = 0_u32;
    let mut tracks = Vec::new();
    loop {
        let response = client
            .list_items(
                session,
                &ItemQuery {
                    recursive: false,
                    start_index,
                    limit: PAGE_SIZE,
                    parent_id: Some(album_id.to_owned()),
                    include_item_types: Some(vec!["Audio".to_owned()]),
                    enable_total_record_count: Some(true),
                    name_starts_with: None,
                    name_less_than: None,
                    studio_ids: None,
                    ..ItemQuery::default()
                },
            )
            .await?;
        if response
            .total_record_count
            .is_some_and(|total| usize::try_from(total).is_ok_and(|total| total > MAX_QUEUE_LEN))
            || tracks.len().saturating_add(response.items.len()) > MAX_QUEUE_LEN
        {
            return Err(ApiError::InvalidResponse);
        }
        let received =
            u32::try_from(response.items.len()).map_err(|_| ApiError::InvalidResponse)?;
        tracks.extend(
            response
                .items
                .into_iter()
                .filter(|item| item.item_type.as_deref() == Some("Audio")),
        );
        start_index = start_index
            .checked_add(received)
            .ok_or(ApiError::InvalidResponse)?;
        let total_reached = response
            .total_record_count
            .is_some_and(|total| start_index >= total);
        if total_reached || received < PAGE_SIZE {
            break;
        }
    }
    sort_music_album_tracks(&mut tracks);
    Ok(tracks)
}

async fn list_playlist_entries(
    client: &JellyfinClient,
    session: &Session,
    playlist_id: &str,
) -> Result<Vec<PlaylistEntry>, ApiError> {
    const PAGE_SIZE: u32 = 100;
    let mut start_index = 0_u32;
    let mut entries = Vec::new();
    loop {
        let page = client
            .list_playlist_items(session, playlist_id, start_index, PAGE_SIZE)
            .await?;
        if page
            .total_record_count
            .is_some_and(|total| usize::try_from(total).is_ok_and(|total| total > MAX_QUEUE_LEN))
            || entries.len().saturating_add(page.items.len()) > MAX_QUEUE_LEN
        {
            return Err(ApiError::InvalidResponse);
        }
        let received = u32::try_from(page.items.len()).map_err(|_| ApiError::InvalidResponse)?;
        entries.extend(page.items);
        start_index = start_index
            .checked_add(received)
            .ok_or(ApiError::InvalidResponse)?;
        if page
            .total_record_count
            .is_some_and(|total| start_index >= total)
            || received < PAGE_SIZE
        {
            break;
        }
    }
    Ok(entries)
}

fn sort_music_album_tracks(tracks: &mut [BaseItemDto]) {
    tracks.sort_by_key(|track| {
        (
            track.index_number.is_none(),
            track.index_number.unwrap_or_default(),
        )
    });
}

async fn load_home_catalog(
    client: &JellyfinClient,
    session: &Session,
    kind: HomeCatalogKind,
) -> Result<HomeCatalogData, ApiError> {
    match kind {
        HomeCatalogKind::Libraries => client
            .user_views(session)
            .await
            .map(HomeCatalogData::Libraries),
        HomeCatalogKind::Collections => client
            .box_sets(session, HOME_ROW_LIMIT)
            .await
            .map(HomeCatalogData::Collections),
    }
}

fn item_query(
    start_index: u32,
    search_term: Option<String>,
    parent_id: Option<String>,
    include_item_types: Option<Vec<String>>,
    sort_by: ItemSortBy,
    sort_order: ItemSortOrder,
    filters: Option<Vec<ItemFilter>>,
) -> ItemQuery {
    ItemQuery {
        recursive: true,
        start_index,
        limit: CATALOG_PAGE_SIZE,
        parent_id,
        include_item_types,
        search_term,
        sort_by: Some(vec![sort_by]),
        sort_order: Some(vec![sort_order]),
        filters,
        genres: None,
        years: None,
        person_ids: None,
        ids: None,
        enable_total_record_count: Some(true),
        name_starts_with: None,
        name_less_than: None,
        studio_ids: None,
        ..ItemQuery::default()
    }
}

struct CachedPlaybackInfo {
    request_id: u64,
    item_id: String,
    is_audio: bool,
    request: PlaybackInfoRequest,
    response: PlaybackInfoResponse,
}

struct PlaybackPreparation<'a> {
    client: Option<&'a JellyfinClient>,
    session: Option<&'a Session>,
    cached: Option<&'a CachedPlaybackInfo>,
    negotiation_id: u64,
    item_id: &'a str,
    source_index: usize,
    play_method: PlayMethod,
    start_time_ticks: Option<i64>,
    burn_in_subtitles: bool,
    subtitle_stream_index_override: Option<Option<i32>>,
    relay_http: &'a mut Option<jellyfin_playback_relay::HttpClient>,
}

struct TranscodedSubtitleReplacementPreparation<'a> {
    client: &'a JellyfinClient,
    session: &'a Session,
    cached: Option<&'a CachedPlaybackInfo>,
    replacement: BurnInSubtitleReplacement,
    relay_http: &'a mut Option<jellyfin_playback_relay::HttpClient>,
}

/// The burn-in option to hand the URL builder. Burn-in needs all three: the setting, a server
/// transcode, and a selected subtitle track. Direct play and direct stream keep their URL.
fn burn_in_subtitle(
    enabled: bool,
    play_method: PlayMethod,
    subtitle_stream_index: Option<i32>,
) -> Option<BurnInSubtitle> {
    if !enabled || play_method != PlayMethod::Transcode {
        return None;
    }
    let stream_index = u32::try_from(subtitle_stream_index?).ok()?;
    Some(BurnInSubtitle { stream_index })
}

fn prepare_playback(preparation: PlaybackPreparation<'_>) -> Result<PreparedPlayback, String> {
    let PlaybackPreparation {
        client,
        session,
        cached,
        negotiation_id,
        item_id,
        source_index,
        play_method,
        start_time_ticks,
        burn_in_subtitles,
        subtitle_stream_index_override,
        relay_http,
    } = preparation;
    let (Some(client), Some(session)) = (client, session) else {
        return Err("Connect to a Jellyfin server before starting playback.".into());
    };
    let Some(cached) = cached else {
        return Err("Request server playback options before starting a stream.".into());
    };
    if cached.request_id != negotiation_id || cached.item_id != item_id {
        return Err("Playback options expired; request them again.".into());
    }
    let Some(media_source) = cached.response.media_sources.get(source_index) else {
        return Err("The selected playback source is no longer available.".into());
    };
    let subtitle_stream_index =
        subtitle_stream_index_override.unwrap_or(media_source.default_subtitle_stream_index);
    let start_time_ticks = start_time_ticks.filter(|ticks| *ticks > 0);
    let options = PlaybackSourceRequestOptions {
        item_id,
        media_source,
        play_method,
        play_session_id: cached.response.play_session_id.as_deref(),
        audio_stream_index: media_source.default_audio_stream_index,
        subtitle_stream_index,
        start_time_ticks: start_time_ticks.map(JellyfinTicks::from_ticks),
    };
    let burn_in = (!cached.is_audio)
        .then(|| burn_in_subtitle(burn_in_subtitles, play_method, subtitle_stream_index))
        .flatten();
    let request = if cached.is_audio {
        client.build_audio_playback_source_request(session, options)
    } else {
        client.build_playback_source_request_with_burn_in_subtitle(session, options, burn_in)
    }
    .map_err(|error| error.to_string())?;
    let allowed_origin = client.server_origin();
    let (custom_ca, identity) = client_tls_pem()?;
    *relay_http = Some(
        jellyfin_playback_relay::build_relay_http_client_with_tls(
            custom_ca.as_deref(),
            identity.as_deref(),
        )
        .map_err(|error| error.to_string())?,
    );
    let (url, relay) = jellyfin_playback_relay::start_relay_with_client(
        allowed_origin.as_str(),
        request,
        relay_http.clone(),
    )
    .map_err(|error| error.to_string())?;
    Ok(PreparedPlayback {
        direct_file_bytes: media_source.size.filter(|size| {
            *size > 0
                && play_method == PlayMethod::DirectPlay
                && media_source.live_stream_id.is_none()
                && !media_source.is_infinite_stream
        }),
        url,
        relay: Some(relay),
        start_time_ticks,
        report_metadata: PlaybackReportMetadata {
            item_id: item_id.to_owned(),
            media_source_id: media_source.id.clone(),
            live_stream_id: media_source.live_stream_id.clone(),
            live_tune_started_at: None,
            // Defaults do not identify mpv's local tracks, and a transcode URL can
            // override the requested audio index. Burn-in explicitly replaces its URL index.
            audio_stream_index: None,
            subtitle_stream_index: burn_in.and(subtitle_stream_index),
            play_session_id: cached.response.play_session_id.clone(),
            play_method,
            can_seek: None,
            repeat_mode: None,
            playback_order: None,
            now_playing_queue: None,
        },
        series_id: None,
        preserve_paused: None,
        subtitle_replacement: false,
        quality_replacement: false,
        quality_selection: None,
        external_subtitles: Vec::new(),
        default_embedded_subtitle_ordinal: (!cached.is_audio && burn_in.is_none())
            .then(|| embedded_subtitle_ordinal(media_source, subtitle_stream_index))
            .flatten(),
    })
}

fn is_external_text_subtitle(stream: &jellyfin_api::MediaStreamInfo) -> bool {
    if stream.stream_type.as_deref() != Some("Subtitle") {
        return false;
    }
    let external = stream.is_external || stream.delivery_method.as_deref() == Some("External");
    if !external {
        return false;
    }
    if stream.is_text_subtitle_stream {
        return true;
    }
    stream
        .codec
        .as_deref()
        .and_then(jellyfin_api::subtitle_file_format)
        .is_some_and(|codec| {
            matches!(
                codec.as_str(),
                "srt" | "ass" | "ssa" | "vtt" | "smi" | "ttml"
            )
        })
}

fn embedded_subtitle_ordinal(
    media_source: &jellyfin_api::MediaSourceInfo,
    target_stream_index: Option<i32>,
) -> Option<usize> {
    let target = target_stream_index?;
    let streams = media_source.media_streams.as_deref()?;
    let mut ordinal = 0usize;
    for stream in streams {
        if stream.stream_type.as_deref() != Some("Subtitle") {
            continue;
        }
        let external = stream.is_external || stream.delivery_method.as_deref() == Some("External");
        if external {
            continue;
        }
        if stream.index == Some(target) {
            return Some(ordinal);
        }
        ordinal += 1;
    }
    None
}

const PLAYBACK_EXTERNAL_SUBTITLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_PLAYBACK_EXTERNAL_SUBTITLES: usize = 16;

struct PlaybackExternalSubtitleRequest {
    playback_generation: u64,
    item_id: String,
    media_source_id: String,
    index: i32,
    codec: String,
    select: bool,
    stream: jellyfin_api::ItemSubtitleStream,
}

/// Collect the external text subtitles for a playback so they can be fetched off the
/// preparation path. The server-selected stream downloads first; the rest are cached for the
/// player's subtitle menu without changing the default selection.
fn playback_external_subtitle_requests(
    playback_generation: u64,
    item_id: &str,
    media_source: &jellyfin_api::MediaSourceInfo,
    target_subtitle_stream_index: Option<i32>,
    burn_in_active: bool,
) -> Vec<PlaybackExternalSubtitleRequest> {
    if burn_in_active {
        return Vec::new();
    }
    let Some(source_id) = media_source.id.as_deref() else {
        return Vec::new();
    };
    let Some(streams) = media_source.media_streams.as_deref() else {
        return Vec::new();
    };
    streams
        .iter()
        .filter(|stream| is_external_text_subtitle(stream))
        .take(MAX_PLAYBACK_EXTERNAL_SUBTITLES)
        .filter_map(|stream| {
            let index = stream.index.filter(|index| *index >= 0)?;
            let codec = stream
                .codec
                .as_deref()
                .and_then(jellyfin_api::subtitle_file_format)?;
            let title = stream
                .display_title
                .clone()
                .or_else(|| stream.title.clone());
            Some(PlaybackExternalSubtitleRequest {
                playback_generation,
                item_id: item_id.to_owned(),
                media_source_id: source_id.to_owned(),
                index,
                codec: codec.clone(),
                select: target_subtitle_stream_index == Some(index),
                stream: jellyfin_api::ItemSubtitleStream {
                    media_source_id: source_id.to_owned(),
                    index,
                    codec,
                    language: stream.language.clone(),
                    title,
                    is_external: true,
                    is_text: true,
                },
            })
        })
        .collect()
}

fn spawn_playback_external_subtitle_download(
    client: JellyfinClient,
    session: Session,
    events: WorkerSink,
    ctx: egui::Context,
    mut requests: Vec<PlaybackExternalSubtitleRequest>,
) {
    if requests.is_empty() {
        return;
    }
    let playback_generation = requests[0].playback_generation;
    events.cancel_subtitle_tasks_for(playback_generation);
    requests.sort_by_key(|request| !request.select);
    let task_events = events.clone();
    let handle = tokio::spawn(async move {
        for request in requests {
            let bytes = match tokio::time::timeout(
                PLAYBACK_EXTERNAL_SUBTITLE_TIMEOUT,
                client.subtitle_stream_file(&session, &request.item_id, &request.stream),
            )
            .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(error)) => {
                    tracing::debug!(
                        %error,
                        index = request.index,
                        "external playback subtitle could not be fetched"
                    );
                    continue;
                }
                Err(_) => {
                    tracing::debug!(
                        index = request.index,
                        "external playback subtitle fetch timed out"
                    );
                    continue;
                }
            };
            let name = format!(
                "{}-{}-{}.{}",
                safe_file_part(&request.item_id),
                safe_file_part(&request.media_source_id),
                request.index,
                request.codec
            );
            let written = tokio::task::spawn_blocking(move || write_subtitle_file(&name, &bytes))
                .await
                .ok()
                .flatten();
            let Some(path) = written else {
                continue;
            };
            let subtitle = DownloadedSubtitle {
                path,
                title: request.stream.title,
                language: request.stream.language,
                select: request.select,
                user_choice: false,
            };
            send_event(
                &events,
                &ctx,
                WorkerEvent::PlaybackExternalSubtitlesLoaded {
                    playback_generation: request.playback_generation,
                    item_id: request.item_id,
                    subtitles: vec![subtitle],
                },
            )
            .await;
        }
    });
    task_events.prune_finished_subtitle_tasks();
    if let Ok(mut tasks) = task_events.subtitle_tasks.lock() {
        tasks.push((playback_generation, handle.abort_handle()));
    }
}

async fn prepare_transcoded_subtitle_replacement(
    preparation: TranscodedSubtitleReplacementPreparation<'_>,
) -> Result<PreparedPlayback, ApiError> {
    let TranscodedSubtitleReplacementPreparation {
        client,
        session,
        cached,
        replacement,
        relay_http,
    } = preparation;
    let BurnInSubtitleReplacement {
        negotiation_id,
        item_id,
        source_index,
        subtitle_stream_index,
        start_time_ticks,
        ..
    } = replacement;
    let (source_id, request) = transcoded_subtitle_replacement_request(
        cached,
        negotiation_id,
        &item_id,
        source_index,
        subtitle_stream_index,
        start_time_ticks,
    )?;
    let response = match client.playback_info(session, &item_id, &request).await {
        Ok(r) => r,
        Err(e) => return Err(e),
    };
    if response.error_code.is_some() {
        return Err(ApiError::InvalidResponse);
    }
    let Some(rebuilt_source_index) = response
        .media_sources
        .iter()
        .position(|candidate| candidate.id.as_deref() == Some(source_id.as_str()))
    else {
        return Err(ApiError::InvalidResponse);
    };
    let rebuilt = CachedPlaybackInfo {
        request_id: negotiation_id,
        item_id: item_id.clone(),
        is_audio: false,
        request,
        response,
    };
    let mut playback = prepare_playback(PlaybackPreparation {
        client: Some(client),
        session: Some(session),
        cached: Some(&rebuilt),
        negotiation_id,
        item_id: &item_id,
        source_index: rebuilt_source_index,
        play_method: PlayMethod::Transcode,
        start_time_ticks,
        burn_in_subtitles: true,
        subtitle_stream_index_override: Some(subtitle_stream_index),
        relay_http,
    })
    .map_err(|_| ApiError::InvalidResponse)?;
    playback.set_resume_position_ticks(start_time_ticks);
    playback.subtitle_replacement = true;
    Ok(playback)
}

fn transcoded_subtitle_replacement_request(
    cached: Option<&CachedPlaybackInfo>,
    negotiation_id: u64,
    item_id: &str,
    source_index: usize,
    subtitle_stream_index: Option<i32>,
    start_time_ticks: Option<i64>,
) -> Result<(String, PlaybackInfoRequest), ApiError> {
    if subtitle_stream_index.is_some_and(|index| index < 0) {
        return Err(ApiError::InvalidResponse);
    }
    let Some(cached) = cached.filter(|cached| {
        cached.request_id == negotiation_id && cached.item_id == item_id && !cached.is_audio
    }) else {
        return Err(ApiError::InvalidResponse);
    };
    let Some(source) = cached.response.media_sources.get(source_index) else {
        return Err(ApiError::InvalidResponse);
    };
    let Some(source_id) = source.id.as_deref().filter(|id| !id.is_empty()) else {
        return Err(ApiError::InvalidResponse);
    };
    if !source.supports_transcoding {
        return Err(ApiError::InvalidResponse);
    }

    let mut request = cached.request.clone();
    request.media_source_id = Some(source_id.to_owned());
    request.subtitle_stream_index = subtitle_stream_index;
    request.start_time_ticks = start_time_ticks.filter(|ticks| *ticks > 0);
    request.always_burn_in_subtitle_when_transcoding = Some(subtitle_stream_index.is_some());
    Ok((source_id.to_owned(), request))
}

struct QualityReplacementPreparation<'a> {
    client: &'a JellyfinClient,
    session: &'a Session,
    cached: Option<&'a CachedPlaybackInfo>,
    change: QualityChange,
    relay_http: &'a mut Option<jellyfin_playback_relay::HttpClient>,
}

/// Renegotiate the active item under an explicit bitrate cap.
///
/// The outgoing relay stays selected until this returns, so a failure leaves the
/// viewer on the previous stream. The cap reaches both the request and the device
/// profile; selection refuses a too-high direct source when its bitrate is known.
async fn prepare_quality_replacement(
    preparation: QualityReplacementPreparation<'_>,
) -> Result<(PreparedPlayback, CachedPlaybackInfo), ApiError> {
    let QualityReplacementPreparation {
        client,
        session,
        cached,
        change,
        relay_http,
    } = preparation;
    let QualityChange {
        negotiation_id,
        item_id,
        source_id,
        bitrate_cap,
        start_time_ticks,
        burn_in_subtitles,
        subtitle_stream_index,
        playback_generation: _,
    } = change;
    let cached = cached.filter(|cached| {
        cached.request_id == negotiation_id && cached.item_id == item_id && !cached.is_audio
    });
    let Some(cached) = cached else {
        return Err(ApiError::InvalidResponse);
    };
    // Changing quality must not switch to a different edit or discard an
    // explicit transcode policy. Ask for the active source and check the reply
    // even when a server ignores MediaSourceId or returns reordered versions.
    let overrides = PlaybackRequestOverrides {
        max_streaming_bitrate: bitrate_cap,
        force_transcode: cached.request.enable_direct_play == Some(false)
            && cached.request.enable_direct_stream == Some(false),
    };
    let mut request = PlaybackInfoRequest::for_mpv_profile(
        cached.request.device_profile.clone().unwrap_or_default(),
        overrides,
    );
    request.media_source_id = source_id.clone();
    let response = client.playback_info(session, &item_id, &request).await?;
    if response.error_code.is_some() {
        return Err(ApiError::InvalidResponse);
    }
    let source_index = match source_id.as_deref() {
        Some(id) if !id.trim().is_empty() => {
            let mut matches = response
                .media_sources
                .iter()
                .enumerate()
                .filter(|(_, source)| source.id.as_deref() == Some(id));
            let (index, _) = matches.next().ok_or(ApiError::InvalidResponse)?;
            if matches.next().is_some() {
                return Err(ApiError::InvalidResponse);
            }
            index
        }
        None if cached.response.media_sources.len() == 1 && response.media_sources.len() == 1 => 0,
        _ => return Err(ApiError::InvalidResponse),
    };
    let source = &response.media_sources[source_index];
    let profile = request
        .device_profile
        .as_ref()
        .ok_or(ApiError::InvalidResponse)?;
    let assessment = kattri_client_core::playback_plan::assess_source(source, profile, overrides);
    // For an explicit quality change an unknown source rate cannot demonstrate
    // compliance. Select the negotiated transcode or keep the current stream.
    let capabilities = assessment.capabilities;
    let method = if assessment.bitrate_unknown_under_cap {
        (capabilities.supports_transcoding && capabilities.has_transcoding_url)
            .then_some(PlanMethod::Transcode)
    } else {
        capabilities.preferred_method()
    };
    let method = match method.ok_or(ApiError::InvalidResponse)? {
        PlanMethod::DirectPlay => PlayMethod::DirectPlay,
        PlanMethod::DirectStream => PlayMethod::DirectStream,
        PlanMethod::Transcode => PlayMethod::Transcode,
    };
    let rebuilt = CachedPlaybackInfo {
        request_id: negotiation_id,
        item_id: item_id.clone(),
        is_audio: false,
        request,
        response,
    };
    let mut playback = prepare_playback(PlaybackPreparation {
        client: Some(client),
        session: Some(session),
        cached: Some(&rebuilt),
        negotiation_id,
        item_id: &item_id,
        source_index,
        play_method: method,
        start_time_ticks,
        burn_in_subtitles,
        subtitle_stream_index_override: Some(subtitle_stream_index),
        relay_http,
    })
    .map_err(|_| ApiError::InvalidResponse)?;
    playback.set_resume_position_ticks(start_time_ticks);
    playback.quality_replacement = true;
    playback.quality_selection = Some((source_index, rebuilt.response.clone()));
    Ok((playback, rebuilt))
}

async fn tune_live_tv(
    client: &JellyfinClient,
    session: &Session,
    channel_id: &str,
    device_profile: &DeviceProfile,
    tune_started_at: std::time::Instant,
    relay_http: &mut Option<jellyfin_playback_relay::HttpClient>,
) -> Result<PreparedPlayback, String> {
    let request = PlaybackInfoRequest {
        device_profile: Some(device_profile.clone()),
        enable_direct_play: Some(true),
        enable_direct_stream: Some(true),
        enable_transcoding: Some(true),
        // Jellyfin obtains the tuner-specific open token during PlaybackInfo.
        auto_open_live_stream: Some(true),
        ..PlaybackInfoRequest::default()
    };
    let mut response = client
        .playback_info(session, channel_id, &request)
        .await
        .map_err(live_tune_error)?;
    response.media_sources.retain(|source| {
        source
            .live_stream_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
    });
    let opened_ids = response
        .media_sources
        .iter()
        .filter_map(|source| source.live_stream_id.clone())
        .collect::<std::collections::HashSet<_>>();
    let result = (|| {
        let selection = kattri_client_core::playback_plan::select_playback_info_source_for_profile(
            &response,
            device_profile,
        )
        .ok_or_else(|| "The server did not offer a playable live source.".to_owned())?;
        let source_index = selection.source_index;
        let play_method = match selection.method {
            kattri_client_core::playback_plan::PlaybackMethod::DirectPlay => PlayMethod::DirectPlay,
            kattri_client_core::playback_plan::PlaybackMethod::DirectStream => {
                PlayMethod::DirectStream
            }
            kattri_client_core::playback_plan::PlaybackMethod::Transcode => PlayMethod::Transcode,
        };
        let cached = CachedPlaybackInfo {
            request_id: 0,
            item_id: channel_id.to_owned(),
            is_audio: false,
            request,
            response,
        };
        let mut playback = prepare_playback(PlaybackPreparation {
            client: Some(client),
            session: Some(session),
            cached: Some(&cached),
            negotiation_id: 0,
            item_id: channel_id,
            source_index,
            play_method,
            start_time_ticks: None,
            burn_in_subtitles: false,
            subtitle_stream_index_override: None,
            relay_http,
        })?;
        playback.report_metadata.live_tune_started_at = Some(tune_started_at);
        Ok(playback)
    })();

    let kept_id = result
        .as_ref()
        .ok()
        .and_then(PreparedPlayback::live_stream_id);
    for id in opened_ids {
        if kept_id != Some(id.as_str()) {
            let _ = client.close_live_stream(session, &id).await;
        }
    }
    result
}

fn live_tune_error(error: ApiError) -> String {
    if matches!(error, ApiError::Unavailable { .. }) {
        "All tuners are busy.".into()
    } else if matches!(error, ApiError::ReauthenticationRequired) {
        "The server requires you to sign in again.".into()
    } else {
        "Could not tune this channel.".into()
    }
}

// The result and the worker state slots it must update are one request's context.
#[allow(clippy::too_many_arguments)]
async fn handle_items_result(
    result: Result<ItemsResponse, ApiError>,
    request_id: u64,
    epoch: Epoch,
    server_identity: ServerIdentity,
    user: UserDto,
    events: &WorkerSink,
    ctx: &egui::Context,
    client: &mut Option<JellyfinClient>,
    session: &mut Option<Session>,
    server: &mut Option<ServerIdentity>,
    playback_info_cache: &mut Option<CachedPlaybackInfo>,
) {
    match result {
        Ok(page) => {
            send_event(
                events,
                ctx,
                WorkerEvent::ItemsLoaded {
                    request_id,
                    epoch,
                    server: server_identity,
                    user,
                    page,
                },
            )
            .await
        }
        Err(ApiError::ReauthenticationRequired) => {
            *session = None;
            *client = None;
            *server = None;
            *playback_info_cache = None;
            send_event(
                events,
                ctx,
                WorkerEvent::ReauthenticationRequired {
                    request_id,
                    message: "The server requires you to sign in again.".into(),
                },
            )
            .await;
        }
        Err(error) => {
            let unsupported_filter = match &error {
                ApiError::UnsupportedItemFilter(filter) => Some(*filter),
                _ => None,
            };
            send_event(
                events,
                ctx,
                WorkerEvent::ItemsFailed {
                    request_id,
                    epoch,
                    unsupported_filter,
                    error_class: error.classify(),
                    retry_after: error.retry_after(),
                },
            )
            .await;
        }
    }
}

/// Run one linked target read.
///
/// The saved session is resumed for this command only: nothing is stored in
/// `WorkerState`, so a second server cannot change the active session, its
/// socket, or its saved sign-in. The origin key is checked against the target
/// before the page is returned, so an address that answers as another server
/// never reaches the merge.
async fn linked_read_one(
    target: &linked::LinkedServerTarget,
    term: &str,
    start_index: u32,
    limit: u32,
    include_item_types: &[String],
    saved_sign_in: &SavedSignInStore,
    device_id: &str,
) -> Result<(ServerKey, ServerIdentity, ItemsResponse), linked::LinkedSearchError> {
    use linked::LinkedSearchError;

    let client = build_client(
        target.server_url(),
        target.allow_insecure_remote_http(),
        device_id,
    )
    .map_err(|_| LinkedSearchError::Unavailable)?;
    let public_info = client
        .public_system_info()
        .await
        .map_err(|_| LinkedSearchError::Unavailable)?;
    let identity = server_identity(&public_info);
    let origin = identity
        .id
        .as_deref()
        .and_then(|id| ServerKey::from_guid(id).ok())
        .ok_or(LinkedSearchError::InvalidResponse)?;
    if &origin != target.server() {
        // The configured address answered as another server.
        return Err(LinkedSearchError::InvalidResponse);
    }
    let key = identity
        .id
        .as_deref()
        .and_then(|id| saved_sign_in::credential_key(target.saved_scope(), id, &client))
        .ok_or(LinkedSearchError::NoSavedSignIn)?;
    let token = saved_sign_in
        .load(&key)
        .ok_or(LinkedSearchError::NoSavedSignIn)?;
    let resumed = client.resume_session(token.as_str()).await;
    drop(token);
    let session = match resumed {
        Ok(session) => session,
        Err(ApiError::ReauthenticationRequired) => return Err(LinkedSearchError::Expired),
        Err(_) => return Err(LinkedSearchError::Unavailable),
    };
    let term = term.trim();
    let query = ItemQuery {
        recursive: true,
        start_index,
        limit: limit.clamp(1, 100),
        parent_id: target.parent_id().map(str::to_owned),
        include_item_types: (!include_item_types.is_empty()).then(|| include_item_types.to_vec()),
        search_term: (!term.is_empty()).then(|| term.to_owned()),
        enable_total_record_count: Some(true),
        ..ItemQuery::default()
    };
    let page = match client.list_items(&session, &query).await {
        Ok(page) => page,
        Err(ApiError::ReauthenticationRequired) => return Err(LinkedSearchError::Expired),
        Err(_) => return Err(LinkedSearchError::Refused),
    };
    Ok((origin, identity, page))
}

/// Execute one cross-server write batch. `gate_enabled` is the production
/// constant; tests pass `true` to exercise the path without enabling it.
async fn run_linked_sync(
    request_id: u64,
    epoch: Epoch,
    profile: ProfileKey,
    targets: Vec<SyncTargetRequest>,
    gate_enabled: bool,
    events: &WorkerSink,
    device_id: &str,
) {
    if !gate_enabled {
        for target in &targets {
            send_event(
                events,
                &events.ctx,
                WorkerEvent::LinkedSyncTargetFinished {
                    request_id,
                    epoch,
                    profile: profile.clone(),
                    server: target.server().clone(),
                    generation: target.generation(),
                    origin_item_id: target.origin_item_id().to_owned(),
                    target_item_id: target.target_item_id().to_owned(),
                    kind: target.kind(),
                    desired: target.desired(),
                    attempts: 0,
                    result: SyncTargetResult::Failed(SyncFailure::ProductionGateDisabled),
                },
            )
            .await;
        }
    } else {
        let mut tasks = tokio::task::JoinSet::new();
        for target in targets {
            let sink = events.clone();
            let device = device_id.to_owned();
            tasks.spawn(async move {
                let attempt = linked_sync_one(&target, &sink.saved_sign_in, &device).await;
                send_event(
                    &sink,
                    &sink.ctx,
                    WorkerEvent::LinkedSyncTargetFinished {
                        request_id,
                        epoch,
                        profile: target.profile().clone(),
                        server: target.server().clone(),
                        generation: target.generation(),
                        origin_item_id: target.origin_item_id().to_owned(),
                        target_item_id: target.target_item_id().to_owned(),
                        kind: target.kind(),
                        desired: target.desired(),
                        attempts: attempt.attempts,
                        result: attempt.result,
                    },
                )
                .await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }
    send_event(
        events,
        &events.ctx,
        WorkerEvent::LinkedSyncFinished {
            request_id,
            epoch,
            profile,
        },
    )
    .await;
}

/// One target's final result after bounded retries.
struct LinkedSyncAttempt {
    result: SyncTargetResult,
    attempts: u8,
}

/// Retry only an idempotent absolute-state write whose failure proves it never
/// reached the server. The loop is bounded by
/// [`MAX_SYNC_ATTEMPTS_PER_TARGET`] and has no unbounded backoff.
async fn linked_sync_one(
    target: &SyncTargetRequest,
    saved_sign_in: &SavedSignInStore,
    device_id: &str,
) -> LinkedSyncAttempt {
    let mut attempts = 1;
    loop {
        let result = linked_sync_attempt(target, saved_sign_in, device_id).await;
        if result.retryable() && attempts < MAX_SYNC_ATTEMPTS_PER_TARGET {
            attempts = attempts.saturating_add(1);
            continue;
        }
        return LinkedSyncAttempt { result, attempts };
    }
}

/// One target write with that target's own address, saved token and session.
async fn linked_sync_attempt(
    target: &SyncTargetRequest,
    saved_sign_in: &SavedSignInStore,
    device_id: &str,
) -> SyncTargetResult {
    let address = target.address();
    let client = match build_client(
        address.url(),
        address.allow_insecure_remote_http(),
        device_id,
    ) {
        Ok(client) => client,
        // A malformed address or TLS configuration is not a transient outage.
        Err(_) => return SyncTargetResult::Failed(SyncFailure::Refused),
    };
    let public_info = match client.public_system_info().await {
        Ok(info) => info,
        Err(error) => return SyncTargetResult::Failed(classify_sync_error(error)),
    };
    let identity = server_identity(&public_info);
    let Some(origin) = identity
        .id
        .as_deref()
        .and_then(|id| ServerKey::from_guid(id).ok())
    else {
        return SyncTargetResult::Failed(SyncFailure::InvalidResponse);
    };
    if &origin != target.server() {
        // The configured address answered as another server.
        return SyncTargetResult::Failed(SyncFailure::InvalidResponse);
    }
    let Some(key) = identity
        .id
        .as_deref()
        .and_then(|id| saved_sign_in::credential_key(target.saved_scope(), id, &client))
    else {
        return SyncTargetResult::Failed(SyncFailure::NoSavedSignIn);
    };
    let Some(token) = saved_sign_in.load(&key) else {
        return SyncTargetResult::Failed(SyncFailure::NoSavedSignIn);
    };
    let resumed = client.resume_session(token.as_str()).await;
    drop(token);
    let session = match resumed {
        Ok(session) => session,
        Err(error) => return SyncTargetResult::Failed(classify_sync_error(error)),
    };
    let result = match target.kind() {
        UserDataKind::Watched => client
            .set_played(&session, target.target_item_id(), target.desired())
            .await
            .map(|data| data.played),
        UserDataKind::Favorite => client
            .set_favorite(&session, target.target_item_id(), target.desired())
            .await
            .map(|data| data.is_favorite),
    };
    match result {
        Ok(Some(value)) if value == target.desired() => SyncTargetResult::Applied,
        Ok(_) => SyncTargetResult::Failed(SyncFailure::NotApplied),
        Err(error) => SyncTargetResult::Failed(classify_sync_error(error)),
    }
}

/// Fold an API error into the fixed sync failure vocabulary. Only a failure
/// classified retryable is retried; a refused token or a server error is final.
fn classify_sync_error(error: ApiError) -> SyncFailure {
    match error {
        ApiError::ReauthenticationRequired => SyncFailure::Expired,
        error if error.classify().is_retryable() => SyncFailure::Unavailable,
        _ => SyncFailure::Refused,
    }
}

fn server_identity(info: &PublicSystemInfo) -> ServerIdentity {
    let verdict = kattri_client_core::server_compat::ServerCompatibility::shipped()
        .classify(info.version.as_deref())
        .verdict();
    if verdict != kattri_client_core::server_compat::CompatibilityVerdict::Tested {
        // The verdict only: the raw version text is server-controlled.
        tracing::warn!(
            ?verdict,
            "server version is outside the recorded tested range"
        );
    }
    ServerIdentity {
        name: info
            .server_name
            .clone()
            .or_else(|| info.product_name.clone())
            .unwrap_or_else(|| "Jellyfin server".into()),
        version: info.version.clone(),
        id: info.id.clone().filter(|id| !id.is_empty()),
    }
}

/// Largest remote session message the worker parses. Real command envelopes are far smaller;
/// the bound keeps a broken or hostile peer from queueing unbounded text.
const MAX_REMOTE_MESSAGE_BYTES: usize = 16 * 1024;

/// Start the session socket for the signed-in session.
///
/// Capability advertisement is deliberately NOT done here: it is a consequence the app's
/// `SessionMachine` declares (`SessionEffect::AdvertiseCapabilities`) and executes through
/// `WorkerCommand::AdvertiseCapabilities`, so there is one owner of that side effect (C2) and a
/// reconnect re-advertises for the record its socket carries (C3).
async fn start_session_socket(
    client: Option<&JellyfinClient>,
    session: Option<&Session>,
    events: &WorkerSink,
) -> Option<session_socket::SessionSocketHandle> {
    session_socket::start(client, session, events)
}

/// Parse one inbound session message into the player action it asks for. `None` means the
/// message was refused or is not a command this client runs. Nothing is guessed, and the
/// payload is not logged.
pub(crate) fn remote_action_event(message: &str, max_volume_percent: u32) -> Option<WorkerEvent> {
    if message.len() > MAX_REMOTE_MESSAGE_BYTES {
        tracing::warn!("remote session message refused: larger than the size bound");
        return None;
    }
    match kattri_client_core::remote::map_session_message(message, max_volume_percent) {
        Ok(action) => Some(WorkerEvent::RemoteAction { action }),
        Err(error) => {
            tracing::warn!(?error, "remote session command not executed");
            None
        }
    }
}

#[cfg(test)]
mod remote_action_tests {
    use super::{MAX_REMOTE_MESSAGE_BYTES, WorkerEvent, remote_action_event};
    use kattri_client_core::remote::LocalAction;

    #[test]
    fn buffered_event_from_replaced_session_is_discarded() {
        use super::{ApiWorker, Epoch, session_scoped_event};

        let (worker, sender) = ApiWorker::with_event_sender_for_test();
        sender
            .try_send(session_scoped_event(
                Some(Epoch::NONE),
                WorkerEvent::SessionSocketConnected,
            ))
            .unwrap();
        worker.disconnect().unwrap();
        sender
            .try_send(session_scoped_event(
                Some(Epoch::NONE.next()),
                WorkerEvent::SessionSocketConnected,
            ))
            .unwrap();
        assert!(matches!(
            worker.try_recv(),
            Some(WorkerEvent::SessionSocketConnected)
        ));
        assert!(worker.try_recv().is_none());
    }

    #[test]
    fn playstate_pause_maps_to_a_pause_event() {
        let message = r#"{"MessageType":"Playstate","Data":{"Command":"Pause"}}"#;
        assert!(matches!(
            remote_action_event(message, 100),
            Some(WorkerEvent::RemoteAction {
                action: LocalAction::Pause
            })
        ));
    }

    #[test]
    fn volume_is_clamped_to_the_local_maximum() {
        let message = r#"{"MessageType":"GeneralCommand","Data":{"Name":"SetVolume","Arguments":{"Volume":"60"}}}"#;
        assert!(matches!(
            remote_action_event(message, 50),
            Some(WorkerEvent::RemoteAction {
                action: LocalAction::SetVolume { percent: 50 }
            })
        ));
    }

    #[test]
    fn unsupported_invalid_and_oversized_messages_produce_no_event() {
        let rewind = r#"{"MessageType":"Playstate","Data":{"Command":"Rewind"}}"#;
        assert!(remote_action_event(rewind, 100).is_none());
        assert!(remote_action_event("not json", 100).is_none());
        let oversized = format!(
            r#"{{"MessageType":"Sessions","Data":"{}"}}"#,
            "x".repeat(MAX_REMOTE_MESSAGE_BYTES)
        );
        assert!(remote_action_event(&oversized, 100).is_none());
    }
}

fn session_scoped_event(epoch: Option<Epoch>, event: WorkerEvent) -> WorkerEvent {
    match epoch {
        Some(epoch) => WorkerEvent::SessionScoped {
            epoch,
            event: Box::new(event),
        },
        None => event,
    }
}

async fn send_event(events: &WorkerSink, ctx: &egui::Context, event: WorkerEvent) {
    if matches!(event, WorkerEvent::ReauthenticationRequired { .. }) {
        events.authentication_expired.store(true, Ordering::Release);
    }
    ctx.request_repaint();
    let event = if matches!(
        event,
        WorkerEvent::ReauthenticationRequired { .. }
            | WorkerEvent::ServerClockSampled { .. }
            | WorkerEvent::PlaybackExternalSubtitlesLoaded { .. }
    ) {
        session_scoped_event(events.session_scope, event)
    } else {
        event
    };
    let _ = events.sender.send(event).await;
    ctx.request_repaint();
}

#[cfg(test)]
mod item_query_tests {
    use super::item_query;
    use jellyfin_api::{ItemFilter, ItemQuery, ItemSortBy, ItemSortOrder};

    #[test]
    fn item_query_forwards_server_category_filter_and_pagination() {
        let query = item_query(
            200,
            None,
            Some("series-id".into()),
            Some(vec!["Series".into(), "Episode".into()]),
            ItemSortBy::SortName,
            ItemSortOrder::Ascending,
            Some(vec![ItemFilter::IsUnplayed, ItemFilter::IsFavorite]),
        );

        assert_eq!(
            query,
            ItemQuery {
                recursive: true,
                start_index: 200,
                limit: 50,
                parent_id: Some("series-id".into()),
                include_item_types: Some(vec!["Series".into(), "Episode".into()]),
                search_term: None,
                sort_by: Some(vec![ItemSortBy::SortName]),
                sort_order: Some(vec![ItemSortOrder::Ascending]),
                filters: Some(vec![ItemFilter::IsUnplayed, ItemFilter::IsFavorite]),
                genres: None,
                years: None,
                person_ids: None,
                ids: None,
                enable_total_record_count: Some(true),
                name_starts_with: None,
                name_less_than: None,
                studio_ids: None,
                ..ItemQuery::default()
            }
        );
    }

    #[test]
    fn global_search_does_not_inherit_a_category_filter() {
        let query = item_query(
            0,
            Some("space".into()),
            None,
            None,
            ItemSortBy::DateCreated,
            ItemSortOrder::Descending,
            None,
        );

        assert_eq!(query.include_item_types, None);
        assert_eq!(query.search_term.as_deref(), Some("space"));
    }
}

#[cfg(test)]
mod artwork_decode_tests {
    use super::decode_primary_artwork;
    use image::{
        ExtendedColorType, ImageEncoder,
        codecs::{jpeg::JpegEncoder, png::PngEncoder},
    };

    #[test]
    fn trickplay_worker_preserves_jpeg_and_translucent_png_pixels() {
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode(&[32, 96, 160, 220, 180, 40], 2, 1, ExtendedColorType::Rgb8)
            .unwrap();
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(
                &[32, 96, 160, 128, 220, 180, 40, 0],
                2,
                1,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        for encoded in [jpeg, png] {
            let reference = image::load_from_memory(&encoded).unwrap().into_rgba8();
            let actual = super::decode_trickplay_sheet_bytes(encoded).unwrap();
            assert_eq!(
                actual,
                egui::ColorImage::from_rgba_unmultiplied([2, 1], &reference)
            );
        }
        assert!(super::decode_trickplay_sheet_bytes(vec![0; 16]).is_err());
    }

    #[test]
    fn decodes_server_jpeg_to_bounded_rgba_pixels() {
        let rgb = [32_u8, 96, 160, 220, 180, 40];
        let mut encoded = Vec::new();
        JpegEncoder::new(&mut encoded)
            .encode(&rgb, 2, 1, ExtendedColorType::Rgb8)
            .expect("encode small JPEG fixture");

        let (width, height, rgba) = decode_primary_artwork(encoded).expect("decode JPEG");
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgba.len(), 8);
    }

    #[test]
    fn decodes_png_channel_logo_to_bounded_rgba_pixels() {
        let pixels = [16_u8, 80, 144, 255, 200, 120, 40, 255];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, 2, 1, ExtendedColorType::Rgba8)
            .expect("encode small PNG fixture");

        let (width, height, rgba) = decode_primary_artwork(encoded).expect("decode PNG logo");
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgba.len(), 8);
    }

    #[test]
    fn rejects_unsupported_primary_image_payloads() {
        assert!(decode_primary_artwork(b"not an image".to_vec()).is_err());
    }
}

#[cfg(test)]
mod person_artwork_decode_tests {
    use super::decode_primary_artwork;
    use image::{
        ExtendedColorType, ImageEncoder,
        codecs::{jpeg::JpegEncoder, png::PngEncoder},
    };

    #[test]
    fn decodes_valid_jpeg_to_bounded_rgba_pixels() {
        let pixels = [16_u8, 80, 144, 200, 120, 40];
        let mut encoded = Vec::new();
        JpegEncoder::new(&mut encoded)
            .encode(&pixels, 2, 1, ExtendedColorType::Rgb8)
            .expect("encode small JPEG fixture");

        let (width, height, rgba) = decode_primary_artwork(encoded).expect("decode JPEG");
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgba.len(), 8);
    }

    #[test]
    fn decodes_valid_png_to_bounded_rgba_pixels() {
        let pixels = [16_u8, 80, 144, 255, 200, 120, 40, 255];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, 2, 1, ExtendedColorType::Rgba8)
            .expect("encode small PNG fixture");

        let (width, height, rgba) = decode_primary_artwork(encoded).expect("decode PNG");
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgba.len(), 8);
    }

    #[test]
    fn rejects_person_artwork_exceeding_dimension_limits() {
        let pixels = vec![255_u8; 514 * 4];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, 514, 1, ExtendedColorType::Rgba8)
            .expect("encode oversized PNG fixture");

        assert!(decode_primary_artwork(encoded).is_err());
    }
}

#[cfg(test)]
mod live_tv_logo_decode_tests {
    use super::decode_live_tv_logo_image;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    #[test]
    fn decodes_logo_within_128_pixel_and_one_mib_limits() {
        let pixels = vec![255_u8; 128 * 128 * 4];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, 128, 128, ExtendedColorType::Rgba8)
            .expect("encode bounded PNG fixture");

        let (width, height, rgba) =
            decode_live_tv_logo_image(encoded).expect("decode bounded logo");
        assert_eq!((width, height), (128, 128));
        assert_eq!(rgba.len(), 128 * 128 * 4);
        assert!(rgba.len() <= 1024 * 1024);
    }

    #[test]
    fn rejects_logo_dimensions_above_128_pixels() {
        let pixels = vec![255_u8; 129 * 4];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, 129, 1, ExtendedColorType::Rgba8)
            .expect("encode oversized PNG fixture");

        assert!(decode_live_tv_logo_image(encoded).is_err());
    }
}

#[cfg(test)]
mod logo_artwork_decode_tests {
    use super::decode_logo_artwork;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    fn solid_png(width: u32, height: u32) -> Vec<u8> {
        let pixels = vec![255_u8; (width * height * 4) as usize];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
            .expect("encode PNG fixture");
        encoded
    }

    #[test]
    fn decodes_logo_at_requested_size_unchanged() {
        let (width, height, rgba) =
            decode_logo_artwork(solid_png(640, 240)).expect("decode requested-size logo");
        assert_eq!((width, height), (640, 240));
        assert_eq!(rgba.len(), 640 * 240 * 4);
    }

    #[test]
    fn shrinks_oversized_logo_to_requested_bounds() {
        let (width, height, rgba) =
            decode_logo_artwork(solid_png(1280, 480)).expect("decode oversized logo");
        assert_eq!((width, height), (640, 240));
        assert_eq!(rgba.len(), 640 * 240 * 4);
    }

    #[test]
    fn rejects_logo_above_decode_dimension_limit() {
        assert!(decode_logo_artwork(solid_png(1281, 1)).is_err());
    }
}

#[cfg(test)]
mod photo_image_worker_tests {
    use super::{ApiWorker, CommandQueue, WorkerCommand, decode_photo_image_bytes};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use std::sync::{Arc, Mutex};

    fn worker_with_command_receiver() -> (ApiWorker, Arc<CommandQueue>) {
        let commands = Arc::new(CommandQueue::default());
        let command_rx = commands.clone();
        let (_events, event_rx) = tokio::sync::mpsc::channel(32);
        (
            ApiWorker {
                commands,
                events: Mutex::new(event_rx),
                thread: None,
                #[cfg(feature = "photo-counters")]
                photo_decode_counters: Default::default(),
            },
            command_rx,
        )
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let pixels = vec![128_u8; width as usize * height as usize * 4];
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
            .expect("encode PNG fixture");
        encoded
    }

    #[test]
    fn thumbnail_and_full_size_commands_preserve_request_metadata() {
        let (worker, commands) = worker_with_command_receiver();
        assert_eq!(
            worker.load_photo_thumbnail(71, "photo-1".into(), Some("thumb".into()), 12, true),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::LoadPhotoThumbnail {
                request_id: 71,
                item_id,
                image_tag: Some(tag),
                photo_index: 12,
                visible: true,
            }) if item_id == "photo-1" && tag == "thumb"
        ));
        assert_eq!(
            worker.load_photo_full_size(72, "photo-2".into(), None, 13, false),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::LoadPhotoFullSize {
                request_id: 72,
                item_id,
                image_tag: None,
                photo_index: 13,
                visible: false,
            }) if item_id == "photo-2"
        ));
    }

    #[test]
    fn thumbnail_decode_is_bounded_and_full_size_allows_eight_thousand_pixels() {
        let (width, height, rgba) =
            decode_photo_image_bytes(png(512, 256), false).expect("decode thumbnail");
        assert_eq!((width, height), (512, 256));
        assert_eq!(rgba.len(), 512 * 256 * 4);

        let (width, height, rgba) =
            decode_photo_image_bytes(png(1, 8_000), true).expect("decode full-size image");
        assert_eq!((width, height), (1, 8_000));
        assert_eq!(rgba.len(), 8_000 * 4);
        assert!(decode_photo_image_bytes(png(513, 1), false).is_err());
        assert!(decode_photo_image_bytes(png(8_001, 1), true).is_err());
        assert!(decode_photo_image_bytes(b"not an image".to_vec(), true).is_err());
    }
}

#[cfg(test)]
mod series_command_tests {
    use super::WorkerCommand;
    use super::{ApiWorker, CommandQueue};
    use std::sync::{Arc, Mutex};

    fn worker_with_command_receiver() -> (ApiWorker, Arc<CommandQueue>) {
        let commands = Arc::new(CommandQueue::default());
        let command_rx = commands.clone();
        let (_events, event_rx) = tokio::sync::mpsc::channel(32);
        (
            ApiWorker {
                commands,
                events: Mutex::new(event_rx),
                thread: None,
                #[cfg(feature = "photo-counters")]
                photo_decode_counters: Default::default(),
            },
            command_rx,
        )
    }

    #[test]
    fn list_media_segments_enqueues_the_item_request() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.list_media_segments(
                51,
                kattri_client_core::epoch::Epoch::NONE,
                "episode-4".into()
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListMediaSegments {
                request_id: 51,
                item_id,
                ..
            }) if item_id == "episode-4"
        ));
    }

    #[test]
    fn list_seasons_enqueues_the_series_request() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.list_seasons(
                41,
                kattri_client_core::epoch::Epoch::NONE,
                "series-7".into()
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListSeasons {
                request_id: 41,
                series_id,
                ..
            }) if series_id == "series-7"
        ));
    }

    #[test]
    fn list_episodes_enqueues_both_parent_ids() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.list_episodes(
                42,
                kattri_client_core::epoch::Epoch::NONE,
                "series-7".into(),
                "season-3".into()
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListEpisodes {
                request_id: 42,
                series_id,
                season_id,
                ..
            }) if series_id == "series-7" && season_id == "season-3"
        ));
    }
}

#[cfg(test)]
mod people_command_tests {
    use super::WorkerCommand;
    use super::{ApiWorker, CommandQueue};
    use std::sync::{Arc, Mutex};

    fn worker_with_command_receiver() -> (ApiWorker, Arc<CommandQueue>) {
        let commands = Arc::new(CommandQueue::default());
        let command_rx = commands.clone();
        let (_events, event_rx) = tokio::sync::mpsc::channel(32);
        (
            ApiWorker {
                commands,
                events: Mutex::new(event_rx),
                thread: None,
                #[cfg(feature = "photo-counters")]
                photo_decode_counters: Default::default(),
            },
            command_rx,
        )
    }

    #[test]
    fn set_played_enqueues_item_and_played_flag() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(worker.set_played(60, "item-7".into(), true), Ok(()));
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::SetPlayed {
                request_id: 60,
                item_id,
                played: true,
            }) if item_id == "item-7"
        ));
        assert_eq!(worker.set_played(61, "item-7".into(), false), Ok(()));
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::SetPlayed {
                request_id: 61,
                played: false,
                ..
            })
        ));
    }

    #[test]
    fn list_similar_enqueues_item_and_limit() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.list_similar(
                51,
                kattri_client_core::epoch::Epoch::NONE,
                "item-9".into(),
                12
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListSimilar {
                request_id: 51,
                item_id,
                limit: 12,
                ..
            }) if item_id == "item-9"
        ));
    }

    #[test]
    fn theme_media_enqueues_item() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.theme_media(
                54,
                kattri_client_core::epoch::Epoch::NONE,
                "item-theme".into()
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ThemeMedia {
                request_id: 54,
                item_id,
                ..
            }) if item_id == "item-theme"
        ));
    }

    #[test]
    fn list_person_items_enqueues_person_and_limit() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.list_person_items(
                52,
                kattri_client_core::epoch::Epoch::NONE,
                "person-4".into(),
                30
            ),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListPersonItems {
                request_id: 52,
                person_id,
                limit: 30,
                ..
            }) if person_id == "person-4"
        ));
    }

    #[test]
    fn get_person_artwork_enqueues_name_and_tag() {
        let (worker, commands) = worker_with_command_receiver();

        assert_eq!(
            worker.get_person_artwork(53, "Performer Name".into(), Some("tag-1".into()),),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::GetPersonArtwork {
                request_id: 53,
                name,
                tag: Some(tag),
            }) if name == "Performer Name" && tag == "tag-1"
        ));
    }
}

#[cfg(test)]
mod live_tv_worker_tests {
    use super::{WorkerCommand, WorkerEvent, WorkerSink, WorkerState, execute_command};
    use jellyfin_api::{
        ClientConfig, DeviceProfile, JellyfinClient, PlayMethod, baseline_device_profile,
    };
    use serde_json::{Value, json};
    use std::{
        net::SocketAddr,
        sync::{Arc, Mutex},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        task::JoinHandle,
    };

    const CHANNEL_ID: &str = "00000000000000000000000000000001";
    const ACCESS_TOKEN: &str = "sentinel-access-token";
    const LIVE_STREAM_ID: &str = "sentinel-live-stream-id";
    const PRIVATE_VALUE: &str = "sentinel-private-value";

    struct CapturedRequest {
        path: String,
        body: Value,
    }

    async fn spawn_fixture(
        playback_status: u16,
    ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>, JoinHandle<()>) {
        spawn_fixture_with_playback_info(playback_status, None).await
    }

    async fn spawn_fixture_with_playback_info(
        playback_status: u16,
        playback_info_body: Option<Value>,
    ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind in-process Jellyfin fixture");
        let address = listener.local_addr().expect("read fixture address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let captured = captured.clone();
                let playback_info_body = playback_info_body.clone();
                tokio::spawn(async move {
                    serve_request(stream, captured, playback_status, playback_info_body).await;
                });
            }
        });
        (format!("http://{address}"), requests, task)
    }

    async fn serve_request(
        mut stream: TcpStream,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
        playback_status: u16,
        playback_info_body: Option<Value>,
    ) {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while bytes.len() < header_end.saturating_add(content_length) {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let request_line = headers.lines().next().unwrap_or_default();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let body = serde_json::from_slice(&bytes[header_end..header_end + content_length])
            .unwrap_or(Value::Null);
        if let Ok(mut requests) = requests.lock() {
            requests.push(CapturedRequest {
                path: path.clone(),
                body,
            });
        }

        let (status, body) = match path.split('?').next().unwrap_or_default() {
            "/Users/AuthenticateByName" => (
                200,
                json!({
                    "User": {"Id": "test-user", "Name": "test"},
                    "AccessToken": ACCESS_TOKEN,
                }),
            ),
            path if path.ends_with("/PlaybackInfo") => (
                playback_status,
                playback_info_body.unwrap_or_else(|| json!({
                    "MediaSources": [{
                        "Protocol": "File", "Id": "negotiated-source", "Container": "mp4",
                        "LiveStreamId": LIVE_STREAM_ID,
                        "SupportsDirectPlay": false, "SupportsDirectStream": false,
                        "SupportsTranscoding": true,
                        "TranscodingUrl": "/Videos/live/master.m3u8?PrivateFixtureValue=sentinel-private-value",
                        "TranscodingSubProtocol": "hls", "TranscodingContainer": "ts",
                        "MediaStreams": [
                            {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080},
                            {"Type": "Audio", "Codec": "aac", "Channels": 2},
                        ],
                        "DefaultAudioStreamIndex": 1,
                    }],
                    "PlaySessionId": "negotiated-play-session",
                    "PrivateFixtureValue": PRIVATE_VALUE,
                })),
            ),
            path if path.split('?').next() == Some("/Videos/live/master.m3u8") => {
                (200, Value::Null)
            }
            "/LiveStreams/Close" => (204, Value::Null),
            "/Sessions/Playing/Stopped" => (500, json!({"Message": PRIVATE_VALUE})),
            _ => (404, json!({"Message": "not found"})),
        };
        let manifest_path = path.split('?').next().unwrap_or_default();
        let (content_type, response_body) = if status == 204 {
            ("application/json", Vec::new())
        } else if manifest_path == "/Videos/live/master.m3u8" {
            (
                "application/vnd.apple.mpegurl",
                b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\nsegment.ts\n".to_vec(),
            )
        } else {
            (
                "application/json",
                serde_json::to_vec(&body).expect("serialize fixture response"),
            )
        };
        let reason = match status {
            200 => "OK",
            204 => "No Content",
            503 => "Service Unavailable",
            500 => "Internal Server Error",
            _ => "Not Found",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response_body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.write_all(&response_body).await;
    }

    async fn authenticated_client(base_url: &str) -> (JellyfinClient, jellyfin_api::Session) {
        let client = JellyfinClient::new(
            ClientConfig::new(base_url, "worker-test", "fixture", "device", "test")
                .expect("valid fixture client config"),
        )
        .expect("construct fixture client");
        let session = client
            .authenticate("test", "test")
            .await
            .expect("authenticate to in-process fixture");
        (client, session)
    }

    #[tokio::test]
    async fn prepared_reporting_uses_only_explicit_server_burn_in() {
        use super::{CachedPlaybackInfo, PlaybackPreparation, prepare_playback};
        use jellyfin_api::{PlaybackInfoRequest, PlaybackInfoResponse};

        let (base_url, _requests, fixture) = spawn_fixture(200).await;
        let (client, session) = authenticated_client(&base_url).await;
        let response: PlaybackInfoResponse = serde_json::from_value(json!({
            "MediaSources": [
                {"Id": "first", "Container": "mp4", "SupportsDirectPlay": true,
                 "SupportsDirectStream": true, "SupportsTranscoding": true,
                 "TranscodingUrl": "/Videos/live/master.m3u8?audioStreamIndex=99&subtitleStreamIndex=88",
                 "DefaultAudioStreamIndex": 0, "DefaultSubtitleStreamIndex": 0},
                {"Id": "alternate", "Container": "mp4", "SupportsDirectPlay": true,
                 "SupportsDirectStream": true, "SupportsTranscoding": true,
                 "TranscodingUrl": "/Videos/live/master.m3u8?audioStreamIndex=99&subtitleStreamIndex=88",
                 "DefaultAudioStreamIndex": 13, "DefaultSubtitleStreamIndex": 17}
            ]
        })).expect("valid negotiated response");
        let mut cached = CachedPlaybackInfo {
            request_id: 1,
            item_id: CHANNEL_ID.to_owned(),
            is_audio: false,
            request: PlaybackInfoRequest::default(),
            response,
        };
        let mut relay_http = None;
        for (source_index, method, burn, override_index, audio, expected) in [
            (0, PlayMethod::DirectPlay, false, None, false, None),
            (1, PlayMethod::DirectStream, true, None, false, None),
            (1, PlayMethod::Transcode, false, None, false, None),
            (1, PlayMethod::Transcode, true, None, false, Some(17)),
            (0, PlayMethod::Transcode, true, None, false, Some(0)),
            (
                1,
                PlayMethod::Transcode,
                true,
                Some(Some(31)),
                false,
                Some(31),
            ),
            (1, PlayMethod::Transcode, true, Some(None), false, None),
            (1, PlayMethod::Transcode, true, None, true, None),
        ] {
            cached.is_audio = audio;
            let playback = prepare_playback(PlaybackPreparation {
                client: Some(&client),
                session: Some(&session),
                cached: Some(&cached),
                negotiation_id: 1,
                item_id: CHANNEL_ID,
                source_index,
                play_method: method,
                start_time_ticks: None,
                burn_in_subtitles: burn,
                subtitle_stream_index_override: override_index,
                relay_http: &mut relay_http,
            })
            .expect("prepare playback");
            let (_, _, metadata, _) = playback.into_parts();
            assert_eq!(metadata.audio_stream_index, None);
            assert_eq!(metadata.subtitle_stream_index, expected);
            assert_eq!(
                metadata.media_source_id.as_deref(),
                Some(if source_index == 0 {
                    "first"
                } else {
                    "alternate"
                })
            );
        }
        fixture.abort();
    }

    fn playback_command(profile: DeviceProfile) -> WorkerCommand {
        WorkerCommand::PreparePlayback {
            request_id: 77,
            negotiation_id: 0,
            item_id: CHANNEL_ID.to_owned(),
            source_index: 0,
            play_method: PlayMethod::DirectPlay,
            start_time_ticks: None,
            burn_in_subtitles: false,
            subtitle_stream_index_override: None,
            live_device_profile: Some(Box::new(profile)),
            live_tune_started_at: Some(std::time::Instant::now()),
        }
    }

    #[tokio::test]
    async fn tune_command_negotiates_selects_relays_and_emits_channel_metadata() {
        let (base_url, requests, fixture) = spawn_fixture(200).await;
        let (client, session) = authenticated_client(&base_url).await;
        assert!(!format!("{session:?}").contains(ACCESS_TOKEN));
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (event_sender, mut event_receiver) = tokio::sync::mpsc::channel(4);
        let events = WorkerSink::for_test(event_sender);
        execute_command(
            playback_command(baseline_device_profile()),
            &mut state,
            &events,
            "device",
        )
        .await;
        let event = event_receiver.recv().await.expect("prepared event");
        let WorkerEvent::PlaybackPrepared {
            request_id,
            item_id,
            playback,
        } = event
        else {
            if let WorkerEvent::PlaybackPrepareFailed { message, .. } = event {
                panic!("live tune failed: {message}");
            }
            panic!("expected PlaybackPrepared event");
        };
        assert_eq!(request_id, 77);
        assert_eq!(item_id, CHANNEL_ID);
        let (url, relay, metadata, _) = playback.into_parts();
        assert!(url.as_str().starts_with("http://127.0.0.1:"));
        assert!(!url.as_str().contains(ACCESS_TOKEN));
        assert!(!url.as_str().contains(PRIVATE_VALUE));
        let host = url
            .as_str()
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .map(|(host, _)| host)
            .expect("relay URL host");
        let address: SocketAddr = host.parse().expect("relay URL is a socket address");
        assert!(address.ip().is_loopback());
        let relay_path = url
            .as_str()
            .strip_prefix(&format!("http://{host}"))
            .expect("relay URL path follows its loopback authority");
        let mut relay_request = TcpStream::connect(address)
            .await
            .expect("connect to the loopback playback relay");
        relay_request
            .write_all(
                format!("GET {relay_path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .expect("request the live HLS manifest through the relay");
        let mut relay_response = Vec::new();
        relay_request
            .read_to_end(&mut relay_response)
            .await
            .expect("read the bounded mock HLS manifest");
        let body_start = relay_response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|index| index + 4)
            .expect("relay response headers");
        let manifest = String::from_utf8_lossy(&relay_response[body_start..]);
        assert!(manifest.contains("#EXTM3U"));
        assert!(manifest.contains("#EXTINF:6,"));
        assert!(!manifest.contains("#EXT-X-ENDLIST"));
        assert!(!manifest.contains(PRIVATE_VALUE));
        assert_eq!(metadata.item_id, CHANNEL_ID);
        assert_eq!(
            metadata.media_source_id.as_deref(),
            Some("negotiated-source")
        );
        assert_eq!(metadata.live_stream_id.as_deref(), Some(LIVE_STREAM_ID));
        assert_eq!(
            metadata.play_session_id.as_deref(),
            Some("negotiated-play-session")
        );
        assert_eq!(metadata.play_method, PlayMethod::Transcode);

        let captured = requests.lock().expect("fixture request lock");
        assert_eq!(captured.len(), 3);
        assert_eq!(captured[0].path, "/Users/AuthenticateByName");
        assert_eq!(
            captured[1].path,
            format!("/Items/{CHANNEL_ID}/PlaybackInfo")
        );
        assert_eq!(captured[1].body["AutoOpenLiveStream"], true);
        assert_eq!(captured[1].body["DeviceProfile"]["Name"], "Jetfin (libmpv)");
        assert!(captured[2].path.starts_with("/Videos/live/master.m3u8"));
        drop(captured);
        relay
            .expect("relay handle")
            .shutdown()
            .expect("stop loopback relay");
        fixture.abort();
    }

    #[tokio::test]
    async fn failed_live_negotiation_closes_opened_stream_and_redacts_errors() {
        let (base_url, requests, fixture) = spawn_fixture_with_playback_info(
            200,
            Some(json!({
                "MediaSources": [{
                    "Id": "unplayable", "LiveStreamId": LIVE_STREAM_ID,
                    "SupportsDirectPlay": false, "SupportsDirectStream": false,
                    "SupportsTranscoding": false, "PrivateFixtureValue": PRIVATE_VALUE,
                }],
            })),
        )
        .await;
        let (client, session) = authenticated_client(&base_url).await;
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (event_sender, mut event_receiver) = tokio::sync::mpsc::channel(4);
        let events = WorkerSink::for_test(event_sender);
        execute_command(
            playback_command(baseline_device_profile()),
            &mut state,
            &events,
            "device",
        )
        .await;
        let event = event_receiver.recv().await.expect("failure event");
        let WorkerEvent::PlaybackPrepareFailed {
            request_id,
            message,
        } = event
        else {
            panic!("expected playback failure event");
        };
        assert_eq!(request_id, 77);
        assert_eq!(message, "The server did not offer a playable live source.");
        assert!(!message.contains(ACCESS_TOKEN));
        assert!(!message.contains(PRIVATE_VALUE));
        let captured = requests.lock().expect("fixture request lock");
        assert_eq!(captured.len(), 3);
        assert_eq!(
            captured[1].path,
            format!("/Items/{CHANNEL_ID}/PlaybackInfo")
        );
        assert_eq!(
            captured[2].path,
            format!("/LiveStreams/Close?liveStreamId={LIVE_STREAM_ID}")
        );
        let debug_paths = format!(
            "{:?}",
            captured
                .iter()
                .map(|request| &request.path)
                .collect::<Vec<_>>()
        );
        assert!(!debug_paths.contains(ACCESS_TOKEN));
        assert!(!debug_paths.contains(PRIVATE_VALUE));
        fixture.abort();
    }

    #[tokio::test]
    async fn stopped_live_report_closes_stream_even_when_report_fails() {
        let (base_url, requests, fixture) = spawn_fixture(200).await;
        let (client, session) = authenticated_client(&base_url).await;
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (event_sender, mut event_receiver) = tokio::sync::mpsc::channel(4);
        let events = WorkerSink::for_test(event_sender);
        let mut stop = jellyfin_api::session_reporting::PlaybackStopInfo::new(CHANNEL_ID);
        stop.live_stream_id = Some(LIVE_STREAM_ID.to_owned());
        let command = WorkerCommand::ReportPlayback {
            request_id: 88,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Stopped(stop),
        };
        execute_command(command, &mut state, &events, "device").await;
        let event = event_receiver.recv().await.expect("failed report event");
        assert!(matches!(
            event,
            WorkerEvent::PlaybackReportFailed { request_id: 88, message }
                if message.contains("500") && !message.contains(PRIVATE_VALUE)
        ));

        let captured = requests.lock().expect("fixture request lock");
        assert_eq!(captured.len(), 3);
        assert_eq!(captured[1].path, "/Sessions/Playing/Stopped");
        assert_eq!(
            captured[2].path,
            format!("/LiveStreams/Close?liveStreamId={LIVE_STREAM_ID}")
        );
        fixture.abort();
    }

    #[tokio::test]
    async fn quality_replacement_rejects_unverified_finite_cap_without_verifiable_alternative() {
        use super::{
            CachedPlaybackInfo, QualityChange, QualityReplacementPreparation,
            prepare_quality_replacement,
        };
        use jellyfin_api::{
            PlaybackInfoRequest, PlaybackInfoResponse, PlaybackRequestOverrides,
            baseline_device_profile,
        };

        let playback_info = json!({
            "MediaSources": [{
                "Id": "source-1",
                "Container": "mkv",
                "SupportsDirectPlay": true,
                "SupportsDirectStream": true,
                "SupportsTranscoding": false,
                "Bitrate": null,
                "MediaStreams": [
                    {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "BitDepth": 8, "VideoRangeType": "SDR"},
                    {"Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true, "Index": 1}
                ]
            }]
        });
        let (base_url, _requests, fixture) =
            spawn_fixture_with_playback_info(200, Some(playback_info.clone())).await;
        let (client, session) = authenticated_client(&base_url).await;
        let response: PlaybackInfoResponse =
            serde_json::from_value(playback_info).expect("valid playback info response");
        let cached = CachedPlaybackInfo {
            request_id: 1,
            item_id: "item-1".to_owned(),
            is_audio: false,
            request: PlaybackInfoRequest::for_mpv_profile(
                baseline_device_profile(),
                PlaybackRequestOverrides::default(),
            ),
            response,
        };
        let mut relay_http = None;
        let result = prepare_quality_replacement(QualityReplacementPreparation {
            client: &client,
            session: &session,
            cached: Some(&cached),
            change: QualityChange {
                playback_generation: 7,
                negotiation_id: 1,
                item_id: "item-1".to_owned(),
                source_id: Some("source-1".to_owned()),
                bitrate_cap: Some(4_000_000),
                start_time_ticks: None,
                burn_in_subtitles: false,
                subtitle_stream_index: None,
            },
            relay_http: &mut relay_http,
        })
        .await;
        let error = match result {
            Ok(_) => panic!("unknown-bitrate direct play cannot prove a finite cap"),
            Err(error) => error,
        };

        assert!(
            matches!(error, jellyfin_api::ApiError::InvalidResponse),
            "unverified finite cap should be rejected as invalid response: {error:?}"
        );
        fixture.abort();
    }

    #[tokio::test]
    async fn quality_replacement_preserves_the_cut_and_uses_the_negotiated_transcode() {
        use super::{
            CachedPlaybackInfo, QualityChange, QualityReplacementPreparation,
            prepare_quality_replacement,
        };
        use jellyfin_api::{
            PlaybackInfoRequest, PlaybackRequestOverrides, baseline_device_profile,
        };

        for (rate, force, offered, can_replace) in [
            (None, false, "extended", true),
            (Some(2_000_000), true, "extended", true),
            (Some(2_000_000), false, "theatrical", false),
        ] {
            let source = json!({
                "Id": "extended", "Container": "mkv", "SupportsDirectPlay": true,
                "SupportsTranscoding": true, "Bitrate": rate,
                "TranscodingUrl": "/Videos/item-1/master.m3u8",
                "MediaStreams": [
                    {"Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR"},
                    {"Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1}
                ]
            });
            let mut fresh = source.clone();
            fresh["Id"] = json!(offered);
            let (url, _requests, fixture) =
                spawn_fixture_with_playback_info(200, Some(json!({"MediaSources":[fresh]}))).await;
            let (client, session) = authenticated_client(&url).await;
            let cached = CachedPlaybackInfo {
                request_id: 1,
                item_id: "item-1".to_owned(),
                is_audio: false,
                request: PlaybackInfoRequest::for_mpv_profile(
                    baseline_device_profile(),
                    PlaybackRequestOverrides {
                        force_transcode: force,
                        ..Default::default()
                    },
                ),
                response: serde_json::from_value(json!({"MediaSources":[source]})).unwrap(),
            };
            let mut relay_http = None;
            let result = prepare_quality_replacement(QualityReplacementPreparation {
                client: &client,
                session: &session,
                cached: Some(&cached),
                relay_http: &mut relay_http,
                change: QualityChange {
                    playback_generation: 7,
                    negotiation_id: 1,
                    item_id: "item-1".into(),
                    source_id: Some("extended".into()),
                    bitrate_cap: Some(4_000_000),
                    start_time_ticks: Some(123),
                    burn_in_subtitles: false,
                    subtitle_stream_index: None,
                },
            })
            .await;
            fixture.abort();
            if can_replace {
                let (prepared, updated) = result.expect("same cut available");
                let (_, _, report, _) = prepared.into_parts();
                assert_eq!(report.play_method, jellyfin_api::PlayMethod::Transcode);
                assert_eq!(updated.request.enable_direct_play, Some(!force));
            } else {
                assert!(matches!(
                    result,
                    Err(jellyfin_api::ApiError::InvalidResponse)
                ));
            }
        }
    }

    #[tokio::test]
    async fn quality_replacement_owns_a_fresh_direct_play_relay() {
        use super::{
            CachedPlaybackInfo, QualityChange, QualityReplacementPreparation,
            prepare_quality_replacement,
        };
        use jellyfin_api::{
            PlaybackInfoRequest, PlaybackInfoResponse, PlaybackRequestOverrides,
            baseline_device_profile,
        };

        let playback_info = json!({
            "MediaSources": [{
                "Id": "source-1",
                "Container": "mkv",
                "Path": "/media/movie.mkv",
                "SupportsDirectPlay": true,
                "SupportsDirectStream": true,
                "SupportsTranscoding": true,
                "Bitrate": 20_000_000,
                "MediaStreams": [
                    {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "BitDepth": 8, "VideoRangeType": "SDR"},
                    {"Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true, "Index": 1}
                ]
            }]
        });
        let (base_url, _requests, fixture) =
            spawn_fixture_with_playback_info(200, Some(playback_info.clone())).await;
        let (client, session) = authenticated_client(&base_url).await;
        let response: PlaybackInfoResponse =
            serde_json::from_value(playback_info).expect("valid playback info response");
        let cached = CachedPlaybackInfo {
            request_id: 1,
            item_id: "item-1".to_owned(),
            is_audio: false,
            request: PlaybackInfoRequest::for_mpv_profile(
                baseline_device_profile(),
                PlaybackRequestOverrides::default(),
            ),
            response,
        };
        let mut relay_http = None;
        let result = prepare_quality_replacement(QualityReplacementPreparation {
            client: &client,
            session: &session,
            cached: Some(&cached),
            change: QualityChange {
                playback_generation: 11,
                negotiation_id: 1,
                item_id: "item-1".to_owned(),
                source_id: Some("source-1".to_owned()),
                bitrate_cap: None,
                start_time_ticks: Some(123),
                burn_in_subtitles: false,
                subtitle_stream_index: None,
            },
            relay_http: &mut relay_http,
        })
        .await;
        let prepared = match result {
            Ok((p, _)) => p,
            Err(e) => panic!("same source should get an independently owned relay: {e:?}"),
        };

        assert!(prepared.is_quality_replacement(), "quality replacement");
        let (_url, relay, metadata, resume_ticks) = prepared.into_parts();
        assert!(
            relay.is_some(),
            "replacement must own its relay before the old entry ends"
        );
        assert_eq!(metadata.item_id, "item-1");
        assert_eq!(metadata.media_source_id.as_deref(), Some("source-1"));
        assert_eq!(resume_ticks, Some(123));
        fixture.abort();
    }
}

#[cfg(test)]
mod subtitle_task_pruning_tests {
    use super::WorkerSink;
    use tokio::sync::{mpsc, oneshot};

    #[tokio::test]
    async fn prune_finished_subtitle_tasks_keeps_active_downloads() {
        let (sender, _receiver) = mpsc::channel(1);
        let sink = WorkerSink::for_test(sender);

        let finished = tokio::spawn(async {});
        let finished_handle = finished.abort_handle();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let pending = tokio::spawn(async move {
            let _ = release_rx.await;
        });
        let pending_handle = pending.abort_handle();

        {
            let mut tasks = sink.subtitle_tasks.lock().expect("lock subtitle tasks");
            tasks.push((1, finished_handle));
            tasks.push((2, pending_handle));
        }
        finished.await.expect("finished task completes");

        sink.prune_finished_subtitle_tasks();

        {
            let tasks = sink.subtitle_tasks.lock().expect("lock subtitle tasks");
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].0, 2);
            assert!(!tasks[0].1.is_finished());
        }

        let _ = release_tx.send(());
        pending.await.expect("pending task completes after release");
    }
}

#[cfg(test)]
mod playback_external_subtitle_tests {
    use super::{WorkerCommand, WorkerEvent, WorkerSink, WorkerState, execute_command};
    use jellyfin_api::{ClientConfig, JellyfinClient, PlayMethod, PlaybackInfoRequest};
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{Semaphore, mpsc as tokio_mpsc};
    use tokio::task::JoinHandle;

    struct SubtitleFixture {
        url: String,
        requests: Arc<Mutex<Vec<String>>>,
        subtitle_request: tokio_mpsc::UnboundedReceiver<String>,
        release: Arc<Semaphore>,
        task: JoinHandle<()>,
    }

    impl SubtitleFixture {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind subtitle fixture");
            let address = listener.local_addr().expect("fixture address");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let captured = requests.clone();
            let (request_tx, subtitle_request) = tokio_mpsc::unbounded_channel();
            let release = Arc::new(Semaphore::new(0));
            let task_release = release.clone();
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let captured = captured.clone();
                    let request_tx = request_tx.clone();
                    let release = task_release.clone();
                    tokio::spawn(async move {
                        serve(stream, captured, request_tx, release).await;
                    });
                }
            });
            Self {
                url: format!("http://{address}"),
                requests,
                subtitle_request,
                release,
                task,
            }
        }
    }

    async fn serve(
        mut stream: TcpStream,
        requests: Arc<Mutex<Vec<String>>>,
        request_tx: tokio_mpsc::UnboundedSender<String>,
        release: Arc<Semaphore>,
    ) {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while bytes.len() < header_end.saturating_add(content_length) {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let path = headers
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        if let Ok(mut captured) = requests.lock() {
            captured.push(path.clone());
        }

        let (status, content_type, body): (u16, &str, Vec<u8>) =
            if path.contains("/Users/AuthenticateByName") {
                (
                    200,
                    "application/json",
                    serde_json::to_vec(&json!({
                        "User": {"Id": "test-user", "Name": "test"},
                        "AccessToken": "test-token",
                    }))
                    .expect("serialize auth response"),
                )
            } else if path.contains("/PlaybackInfo") {
                (
                    200,
                    "application/json",
                    serde_json::to_vec(&json!({
                        "MediaSources": [{
                            "Id": "source-1",
                            "Container": "mp4",
                            "SupportsDirectPlay": true,
                            "SupportsDirectStream": true,
                            "SupportsTranscoding": false,
                            "DefaultSubtitleStreamIndex": 2,
                            "MediaStreams": [
                                {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080},
                                {"Type": "Audio", "Codec": "aac", "Channels": 2, "Index": 1},
                                {
                                    "Type": "Subtitle",
                                    "Codec": "srt",
                                    "Index": 2,
                                    "IsExternal": true,
                                    "DeliveryMethod": "External",
                                    "IsTextSubtitleStream": true,
                                    "DisplayTitle": "English",
                                    "Language": "eng"
                                },
                                {
                                    "Type": "Subtitle",
                                    "Codec": "srt",
                                    "Index": 3,
                                    "IsExternal": true,
                                    "DeliveryMethod": "External",
                                    "IsTextSubtitleStream": true,
                                    "DisplayTitle": "French",
                                    "Language": "fra"
                                }
                            ]
                        }],
                        "PlaySessionId": "play-session",
                    }))
                    .expect("serialize playback info"),
                )
            } else if path.contains("/Subtitles/") {
                let _ = request_tx.send(path.clone());
                let Ok(_permit) = release.acquire().await else {
                    return;
                };
                (
                    200,
                    "application/x-subrip",
                    b"1\n00:00:00,000 --> 00:00:01,000\nhello\n".to_vec(),
                )
            } else {
                (404, "application/json", b"{}".to_vec())
            };
        let reason = match status {
            200 => "OK",
            404 => "Not Found",
            _ => "Error",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.write_all(&body).await;
    }

    async fn authenticated_client(base_url: &str) -> (JellyfinClient, jellyfin_api::Session) {
        let client = JellyfinClient::new(
            ClientConfig::new(base_url, "worker-test", "fixture", "device", "test")
                .expect("valid fixture client config"),
        )
        .expect("construct fixture client");
        let session = client
            .authenticate("test", "test")
            .await
            .expect("authenticate to fixture");
        (client, session)
    }

    #[tokio::test]
    async fn prepared_playback_is_not_blocked_by_slow_external_subtitle_downloads() {
        let mut fixture = SubtitleFixture::start().await;
        let (client, session) = authenticated_client(&fixture.url).await;
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (event_sender, mut events) = tokio_mpsc::channel(8);
        let sink = WorkerSink::for_test(event_sender);

        execute_command(
            WorkerCommand::PlaybackInfo {
                request_id: 7,
                epoch: kattri_client_core::epoch::Epoch::NONE,
                item_id: "item-1".into(),
                is_audio: false,
                request: Box::new(PlaybackInfoRequest::default()),
            },
            &mut state,
            &sink,
            "device",
        )
        .await;
        let info = events.recv().await.expect("playback info event");
        assert!(matches!(
            info,
            WorkerEvent::PlaybackInfoLoaded { request_id: 7, .. }
        ));

        tokio::time::timeout(
            Duration::from_secs(2),
            execute_command(
                WorkerCommand::PreparePlayback {
                    request_id: 8,
                    negotiation_id: 7,
                    item_id: "item-1".into(),
                    source_index: 0,
                    play_method: PlayMethod::DirectPlay,
                    start_time_ticks: None,
                    burn_in_subtitles: false,
                    subtitle_stream_index_override: None,
                    live_device_profile: None,
                    live_tune_started_at: None,
                },
                &mut state,
                &sink,
                "device",
            ),
        )
        .await
        .expect("PlaybackPrepared must not wait for external subtitles");

        let prepared = events.recv().await.expect("prepared event");
        let WorkerEvent::PlaybackPrepared {
            request_id,
            item_id,
            mut playback,
        } = prepared
        else {
            panic!("expected PlaybackPrepared");
        };
        assert_eq!(request_id, 8);
        assert_eq!(item_id, "item-1");
        assert!(
            playback.take_external_subtitles().is_empty(),
            "prepared playback must not carry synchronously downloaded subtitles"
        );

        let requested =
            tokio::time::timeout(Duration::from_secs(2), fixture.subtitle_request.recv())
                .await
                .expect("subtitle request should start after preparation")
                .expect("subtitle request stream");
        assert!(requested.contains("/Subtitles/2/Stream.srt"));

        fixture.release.add_permits(1);
        let loaded = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Some(event @ WorkerEvent::PlaybackExternalSubtitlesLoaded { .. }) => {
                        break event;
                    }
                    Some(_) => {}
                    None => panic!("worker event stream closed"),
                }
            }
        })
        .await
        .expect("external subtitle event");
        let WorkerEvent::PlaybackExternalSubtitlesLoaded {
            playback_generation,
            item_id,
            subtitles,
        } = loaded
        else {
            unreachable!();
        };
        assert_eq!(playback_generation, 8);
        assert_eq!(item_id, "item-1");
        assert_eq!(subtitles.len(), 1);
        assert!(subtitles[0].select);
        assert!(!subtitles[0].user_choice);
        assert_eq!(subtitles[0].language.as_deref(), Some("eng"));
        let _ = std::fs::remove_file(&subtitles[0].path);

        let next_request =
            tokio::time::timeout(Duration::from_secs(2), fixture.subtitle_request.recv())
                .await
                .expect("remaining subtitle request should follow")
                .expect("subtitle request stream");
        assert!(next_request.contains("/Subtitles/3/Stream.srt"));
        fixture.release.add_permits(1);
        let loaded = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Some(event @ WorkerEvent::PlaybackExternalSubtitlesLoaded { .. }) => {
                        break event;
                    }
                    Some(_) => {}
                    None => panic!("worker event stream closed"),
                }
            }
        })
        .await
        .expect("second external subtitle event");
        let WorkerEvent::PlaybackExternalSubtitlesLoaded {
            playback_generation,
            item_id,
            subtitles,
        } = loaded
        else {
            unreachable!();
        };
        assert_eq!(playback_generation, 8);
        assert_eq!(item_id, "item-1");
        assert_eq!(subtitles.len(), 1);
        assert!(!subtitles[0].select);
        assert!(!subtitles[0].user_choice);
        assert_eq!(subtitles[0].language.as_deref(), Some("fra"));
        let _ = std::fs::remove_file(&subtitles[0].path);

        let paths = fixture.requests.lock().expect("fixture requests").clone();
        assert!(
            paths
                .iter()
                .any(|path| path.contains("/Subtitles/2/Stream.srt"))
        );
        assert!(
            paths
                .iter()
                .any(|path| path.contains("/Subtitles/3/Stream.srt"))
        );
        fixture.task.abort();
    }
}

#[cfg(test)]
mod devices_command_tests {
    use super::{
        ApiError, ApiWorker, CommandQueue, RemoteAuthExpired, RemoteControlAction,
        RemoteControlKind, WorkerCommand, WorkerEvent, remote_control_outcome,
        remote_sessions_outcome,
    };
    use jellyfin_api::ErrorClass;
    use std::sync::{Arc, Mutex};

    fn worker_with_command_receiver() -> (ApiWorker, Arc<CommandQueue>) {
        let commands = Arc::new(CommandQueue::default());
        let command_rx = commands.clone();
        let (_events, event_rx) = tokio::sync::mpsc::channel(32);
        (
            ApiWorker {
                commands,
                events: Mutex::new(event_rx),
                thread: None,
                #[cfg(feature = "photo-counters")]
                photo_decode_counters: Default::default(),
            },
            command_rx,
        )
    }

    #[test]
    fn list_and_control_commands_carry_their_request_and_target() {
        let (worker, commands) = worker_with_command_receiver();
        assert_eq!(worker.list_remote_sessions(7), Ok(()));
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::ListRemoteSessions { request_id: 7 })
        ));

        let action = RemoteControlAction::Seek {
            position: jellyfin_api::JellyfinTicks::from_ticks(42),
        };
        assert_eq!(
            worker.remote_control(8, "target-session".to_owned(), action.clone()),
            Ok(())
        );
        assert!(matches!(
            commands.recv(),
            Ok(WorkerCommand::RemoteControl {
                request_id: 8,
                target_session_id,
                action: queued,
            }) if target_session_id == "target-session" && queued == action
        ));
    }

    #[test]
    fn remote_control_kind_names_each_action() {
        assert_eq!(
            RemoteControlAction::PlayItem {
                item_id: "item".to_owned(),
                start_position_ticks: None,
            }
            .kind(),
            RemoteControlKind::PlayItem
        );
        assert_eq!(RemoteControlAction::Pause.kind(), RemoteControlKind::Pause);
        assert_eq!(
            RemoteControlAction::Resume.kind(),
            RemoteControlKind::Resume
        );
        assert_eq!(
            RemoteControlAction::Seek {
                position: jellyfin_api::JellyfinTicks::from_ticks(1),
            }
            .kind(),
            RemoteControlKind::Seek
        );
    }

    #[test]
    fn a_list_failure_keeps_its_typed_error_class() {
        let Ok(WorkerEvent::RemoteSessionsLoaded { request_id, result }) =
            remote_sessions_outcome(3, Err(ApiError::HttpStatus(reqwest::StatusCode::NOT_FOUND)))
        else {
            panic!("expected a list event");
        };
        assert_eq!(request_id, 3);
        assert_eq!(result, Err(ErrorClass::NotFound));
    }

    #[test]
    fn command_failures_are_typed_and_never_local_playback() {
        let cases = [
            (ApiError::Forbidden, ErrorClass::Forbidden),
            (
                ApiError::HttpStatus(reqwest::StatusCode::NOT_FOUND),
                ErrorClass::NotFound,
            ),
            (
                ApiError::Unavailable {
                    status: reqwest::StatusCode::SERVICE_UNAVAILABLE,
                    retry_after: None,
                },
                ErrorClass::ServerUnavailable,
            ),
            (ApiError::Unreachable, ErrorClass::Offline),
            (ApiError::Timeout, ErrorClass::Timeout),
        ];
        for (error, expected) in cases {
            let Ok(WorkerEvent::RemoteControlFinished {
                request_id,
                target_session_id,
                result,
            }) = remote_control_outcome(4, "target".to_owned(), Err(error))
            else {
                panic!("expected a command event");
            };
            assert_eq!(request_id, 4);
            assert_eq!(target_session_id, "target");
            assert_eq!(result, Err(expected));
        }
    }

    #[test]
    fn an_expired_sign_in_resolves_to_reauthentication_instead_of_a_row_error() {
        assert!(matches!(
            remote_sessions_outcome(5, Err(ApiError::ReauthenticationRequired)),
            Err(RemoteAuthExpired)
        ));
        assert!(matches!(
            remote_control_outcome(
                6,
                "target".to_owned(),
                Err(ApiError::ReauthenticationRequired)
            ),
            Err(RemoteAuthExpired)
        ));
    }

    #[test]
    fn a_successful_command_reports_the_target_and_no_playback() {
        let Ok(WorkerEvent::RemoteControlFinished {
            request_id,
            target_session_id,
            result,
        }) = remote_control_outcome(9, "target".to_owned(), Ok(()))
        else {
            panic!("expected a command event");
        };
        assert_eq!(request_id, 9);
        assert_eq!(target_session_id, "target");
        assert_eq!(result, Ok(()));
    }
}

#[cfg(test)]
mod service_bridge_worker_tests {
    use super::{
        WorkerCommand, WorkerEvent, WorkerSink, WorkerState, execute_command, media_requests,
    };
    use jellyfin_api::{ClientConfig, JellyfinClient};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    #[derive(Clone, Debug)]
    struct Captured {
        path: String,
        has_api_key: bool,
        has_authorization: bool,
    }

    struct Fixture {
        url: String,
        requests: Arc<Mutex<Vec<Captured>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn start_fixture(administrator: bool) -> Fixture {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let captured = Arc::clone(&captured);
                tokio::spawn(async move {
                    serve_bridge_fixture(stream, captured, administrator).await;
                });
            }
        });
        Fixture {
            url: format!("http://{address}"),
            requests,
            task,
        }
    }

    async fn serve_bridge_fixture(
        mut stream: TcpStream,
        captured: Arc<Mutex<Vec<Captured>>>,
        administrator: bool,
    ) {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while bytes.len() < header_end + content_length {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let request_line = headers.lines().next().unwrap_or_default();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let lower = headers.to_ascii_lowercase();
        if let Ok(mut requests) = captured.lock() {
            requests.push(Captured {
                path: path.clone(),
                has_api_key: lower.contains("x-api-key:"),
                has_authorization: lower.contains("authorization:"),
            });
        }
        let route = path.split('?').next().unwrap_or_default();
        let (status, body) = if route.ends_with("/Users/AuthenticateByName") {
            (
                200,
                format!(
                    r#"{{"AccessToken":"worker-session-token","User":{{"Id":"user-1","Name":"Fixture","Policy":{{"IsAdministrator":{administrator}}}}}}}"#
                ),
            )
        } else if route.ends_with("/Jetfin/Services") {
            (
                200,
                r#"{"version":1,"sonarr":true,"radarr":true}"#.to_owned(),
            )
        } else if route.contains("/Jetfin/Services/sonarr/api/v3/series")
            || route.contains("/Jetfin/Services/radarr/api/v3/movie")
            || route.contains("/local-radarr/api/v3/movie")
        {
            (200, "[]".to_owned())
        } else {
            (404, "{}".to_owned())
        };
        let reason = if status == 200 { "OK" } else { "Not Found" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
    }

    async fn authenticate(fixture: &Fixture) -> (JellyfinClient, jellyfin_api::Session) {
        let client = JellyfinClient::new(
            ClientConfig::new(
                &format!("{}/jellyfin", fixture.url),
                "worker-test",
                "fixture",
                "device",
                "test",
            )
            .expect("valid config"),
        )
        .expect("client");
        let session = client
            .authenticate("fixture", "fixture")
            .await
            .expect("authenticate");
        (client, session)
    }

    fn local_radarr_access(fixture: &Fixture) -> media_requests::ServiceAccess {
        media_requests::ServiceAccess {
            base_url: format!("{}/local-radarr", fixture.url),
            api_key: zeroize::Zeroizing::new("local-radarr-key".to_owned()),
            allow_insecure_remote_http: false,
        }
    }

    #[tokio::test]
    async fn bridge_probe_adds_missing_services_and_preserves_local_radarr() {
        let fixture = start_fixture(true).await;
        let (client, session) = authenticate(&fixture).await;
        let mut local = media_requests::MediaRequestsServices::default();
        local.configure(media_requests::MediaRequestsConfig {
            radarr: Some(local_radarr_access(&fixture)),
            ..media_requests::MediaRequestsConfig::default()
        });
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            media_requests: Arc::new(local),
            ..WorkerState::default()
        };
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let events = WorkerSink::for_test(sender);

        execute_command(
            WorkerCommand::DetectServiceBridge {
                request_id: 11,
                allow_radarr: true,
                allow_sonarr: true,
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        let event = receiver.recv().await.expect("detected event");
        let WorkerEvent::ServiceBridgeDetected {
            request_id,
            services,
        } = event
        else {
            panic!("expected ServiceBridgeDetected");
        };
        assert_eq!(request_id, 11);
        assert!(!services.seerr());
        assert!(services.radarr());
        assert!(services.sonarr());

        execute_command(
            WorkerCommand::MediaRequests {
                command: media_requests::MediaRequestsCommand::LoadMovies { request_id: 12 },
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        assert!(matches!(
            receiver.recv().await.expect("movies event"),
            WorkerEvent::MediaRequests {
                event: media_requests::MediaRequestsEvent::MoviesLoaded { request_id: 12, .. }
            }
        ));
        execute_command(
            WorkerCommand::MediaRequests {
                command: media_requests::MediaRequestsCommand::LoadSeries { request_id: 13 },
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        assert!(matches!(
            receiver.recv().await.expect("series event"),
            WorkerEvent::MediaRequests {
                event: media_requests::MediaRequestsEvent::SeriesLoaded { request_id: 13, .. }
            }
        ));

        let requests = fixture.requests.lock().expect("requests").clone();
        let capability = requests
            .iter()
            .find(|request| request.path.ends_with("/jellyfin/Jetfin/Services"))
            .expect("capability probe");
        assert!(capability.has_authorization);
        assert!(!capability.has_api_key);
        let movies = requests
            .iter()
            .find(|request| request.path.contains("/local-radarr/api/v3/movie"))
            .expect("local Radarr request");
        assert!(movies.has_api_key);
        assert!(!movies.has_authorization);
        assert!(
            !requests
                .iter()
                .any(|request| request.path.contains("/Jetfin/Services/radarr/")),
            "local Radarr must not be replaced by the bridge"
        );
        let series = requests
            .iter()
            .find(|request| {
                request
                    .path
                    .contains("/Jetfin/Services/sonarr/api/v3/series")
            })
            .expect("bridged Sonarr request");
        assert!(series.has_authorization);
        assert!(!series.has_api_key);
    }

    #[tokio::test]
    async fn sign_out_drops_bridge_clients_and_stops_session_use() {
        let fixture = start_fixture(true).await;
        let (client, session) = authenticate(&fixture).await;
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let events = WorkerSink::for_test(sender);
        execute_command(
            WorkerCommand::DetectServiceBridge {
                request_id: 21,
                allow_radarr: true,
                allow_sonarr: true,
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        assert!(matches!(
            receiver.recv().await.expect("detected"),
            WorkerEvent::ServiceBridgeDetected { services, .. }
                if services.radarr() && services.sonarr()
        ));
        assert!(state.media_requests.configured().radarr());

        execute_command(
            WorkerCommand::Disconnect { forget_saved: true },
            &mut state,
            &events,
            "device",
        )
        .await;
        assert!(state.session.is_none());
        assert!(state.client.is_none());
        let configured = state.media_requests.configured();
        assert!(!configured.radarr());
        assert!(!configured.sonarr());
    }

    #[tokio::test]
    async fn non_admin_never_probes_or_installs_bridge_services() {
        let fixture = start_fixture(false).await;
        let (client, session) = authenticate(&fixture).await;
        let mut state = WorkerState {
            client: Some(client),
            session: Some(session),
            ..WorkerState::default()
        };
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let events = WorkerSink::for_test(sender);
        execute_command(
            WorkerCommand::DetectServiceBridge {
                request_id: 31,
                allow_radarr: true,
                allow_sonarr: true,
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        assert!(matches!(
            receiver.recv().await.expect("detected"),
            WorkerEvent::ServiceBridgeDetected { services, .. }
                if !services.radarr() && !services.sonarr()
        ));
        let requests = fixture.requests.lock().expect("requests").clone();
        assert!(
            !requests
                .iter()
                .any(|request| request.path.ends_with("/Jetfin/Services")),
            "non-admin probes are refused locally"
        );
    }
}

#[cfg(test)]
mod media_requests_snapshot_tests {
    use super::{
        WorkerCommand, WorkerEvent, WorkerSink, WorkerState, execute_command, media_requests,
    };
    use std::sync::Arc;

    fn access() -> media_requests::ServiceAccess {
        media_requests::ServiceAccess {
            base_url: "http://127.0.0.1:1".to_owned(),
            api_key: zeroize::Zeroizing::new("local-disposable-placeholder".to_owned()),
            allow_insecure_remote_http: false,
        }
    }

    #[tokio::test]
    async fn configured_services_survive_read_snapshot() {
        let mut state = WorkerState::default();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
        let events = WorkerSink::for_test(sender);
        execute_command(
            WorkerCommand::ConfigureMediaRequests {
                request_id: 7,
                config: media_requests::MediaRequestsConfig {
                    seerr: Some(access()),
                    radarr: Some(access()),
                    sonarr: Some(access()),
                },
            },
            &mut state,
            &events,
            "device",
        )
        .await;
        let event = receiver.recv().await.expect("configured event");
        let WorkerEvent::MediaRequestsConfigured {
            request_id,
            services,
        } = event
        else {
            panic!("expected MediaRequestsConfigured");
        };
        assert_eq!(request_id, 7);
        assert!(services.seerr() && services.radarr() && services.sonarr());

        let snapshot = state.read_snapshot();
        let ready = snapshot.media_requests.configured();
        assert_eq!(
            [ready.seerr(), ready.radarr(), ready.sonarr()],
            [true, true, true]
        );
        assert!(
            Arc::ptr_eq(&state.media_requests, &snapshot.media_requests),
            "the snapshot shares the immutable service set"
        );
    }

    #[test]
    fn a_snapshot_keeps_the_configuration_it_was_issued_for() {
        let mut services = media_requests::MediaRequestsServices::default();
        services.configure(media_requests::MediaRequestsConfig {
            seerr: Some(access()),
            ..media_requests::MediaRequestsConfig::default()
        });
        let mut state = WorkerState {
            media_requests: Arc::new(services),
            ..WorkerState::default()
        };
        let snapshot = state.read_snapshot();

        state.media_requests = Arc::new(media_requests::MediaRequestsServices::default());
        assert!(snapshot.media_requests.configured().seerr());
        assert!(!state.media_requests.configured().seerr());
    }

    #[test]
    fn external_artwork_decoder_downscales_large_posters_and_backdrops() {
        use image::{ImageFormat, RgbImage};
        use std::io::Cursor;

        fn png_bytes(width: u32, height: u32) -> Vec<u8> {
            let img = RgbImage::from_pixel(width, height, image::Rgb([40, 80, 120]));
            let mut out = Vec::new();
            img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .expect("encode png");
            out
        }

        let poster = png_bytes(1000, 1500);
        assert!(
            super::decode_primary_artwork(poster.clone()).is_err(),
            "primary card decoder rejects 1000x1500 posters"
        );
        let (pw, ph, prgba) =
            super::decode_external_artwork_bytes(poster, false).expect("poster decodes");
        assert!(pw <= 360 && ph <= 540, "poster scaled to {pw}x{ph}");
        assert_eq!(prgba.len(), (pw * ph * 4) as usize);

        let backdrop = png_bytes(1600, 900);
        let (bw, bh, brgba) =
            super::decode_external_artwork_bytes(backdrop, true).expect("backdrop decodes");
        assert!(bw <= 1280 && bh <= 720, "backdrop scaled to {bw}x{bh}");
        assert_eq!(brgba.len(), (bw * bh * 4) as usize);
    }
}

#[cfg(test)]
mod linked_sync_loopback_tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use jellyfin_api::{ClientConfig, JellyfinClient};
    use kattri_client_core::epoch::Epoch;
    use kattri_client_core::linked_scope::{ProfileKey, ScopeTag, ServerKey, UserDataKind};
    use kattri_platform::CredentialStore;
    use kattri_platform::memory::MemoryCredentialStore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;

    use super::linked_sync_executor::{
        SyncFailure, SyncServerAddress, SyncTargetRequest, SyncTargetResult,
    };
    use super::saved_sign_in::SavedSignInStore;
    use super::{WorkerEvent, WorkerSink, run_linked_sync};

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const TOKEN_A: &str = "sentinel-token-a";
    const TOKEN_B: &str = "sentinel-token-b";

    struct LoopbackServer {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
        task: JoinHandle<()>,
    }

    impl Drop for LoopbackServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn spawn_server(guid: &str, user: &str, token: &str) -> LoopbackServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind disposable loopback server");
        let address = listener.local_addr().expect("loopback address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let guid = guid.to_owned();
        let user = user.to_owned();
        let token = token.to_owned();
        // First write attempt is refused with a retryable 503, then succeeds.
        let fail_first_write = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let captured = captured.clone();
                let guid = guid.clone();
                let user = user.clone();
                let token = token.clone();
                let fail_first_write = fail_first_write.clone();
                tokio::spawn(async move {
                    serve(stream, &guid, &user, &token, &fail_first_write, &captured).await;
                });
            }
        });
        LoopbackServer {
            base_url: format!("http://{address}"),
            requests,
            task,
        }
    }

    async fn serve(
        mut stream: TcpStream,
        guid: &str,
        user: &str,
        token: &str,
        fail_first_write: &AtomicBool,
        requests: &Mutex<Vec<String>>,
    ) {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let request_line = headers.lines().next().unwrap_or_default();
        let method = request_line.split_whitespace().next().unwrap_or_default();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let authorization = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_default();
        let authenticated = authorization.contains(&format!("Token=\"{token}\""));
        if let Ok(mut captured) = requests.lock() {
            captured.push(format!("{method} {path} authenticated={authenticated}"));
        }
        let route = path.split('?').next().unwrap_or_default();
        let (status, body) = if route == "/System/Info/Public" {
            (
                200,
                format!(r#"{{"Id":"{guid}","ServerName":"Loopback {guid}","Version":"10.9.0"}}"#),
            )
        } else if route == "/Users/Me" {
            if authenticated {
                (
                    200,
                    format!(r#"{{"Id":"{user}","ServerId":"{guid}","Name":"{user}"}}"#),
                )
            } else {
                (401, r#"{"Message":"refused"}"#.to_owned())
            }
        } else if route.starts_with("/UserPlayedItems/") || route.starts_with("/UserFavoriteItems/")
        {
            if !authenticated {
                (401, r#"{"Message":"refused"}"#.to_owned())
            } else if fail_first_write.swap(false, Ordering::SeqCst) {
                (503, r#"{"Message":"transient"}"#.to_owned())
            } else {
                let desired = method.eq_ignore_ascii_case("POST");
                (
                    200,
                    format!(
                        r#"{{"Played":{desired},"IsFavorite":{desired},"PlaybackPositionTicks":0}}"#
                    ),
                )
            }
        } else {
            (404, r#"{"Message":"not found"}"#.to_owned())
        };
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            503 => "Service Unavailable",
            _ => "Error",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.write_all(body.as_bytes()).await;
    }

    fn profile() -> ProfileKey {
        ProfileKey::parse("default").expect("profile")
    }

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("server")
    }

    #[allow(clippy::too_many_arguments)]
    fn target(
        url: &str,
        server: &ServerKey,
        item: &str,
        origin: &ServerKey,
        kind: UserDataKind,
        desired: bool,
    ) -> SyncTargetRequest {
        SyncTargetRequest::new(
            5,
            profile(),
            origin.clone(),
            "origin-item",
            kind,
            desired,
            server.clone(),
            item,
            1,
            ScopeTag::new(profile(), server.clone(), Epoch::FIRST),
            SyncServerAddress::new(url, false).expect("loopback address"),
            "default",
        )
        .expect("target")
    }

    fn signed_in_store(servers: &[(&str, &str, &str)]) -> SavedSignInStore {
        let inner = Arc::new(Mutex::new(MemoryCredentialStore::new()));
        let shared: Arc<Mutex<dyn CredentialStore + Send>> = inner;
        let store = SavedSignInStore::shared(shared);
        for (url, guid, token) in servers {
            let client = JellyfinClient::new(
                ClientConfig::new(url, "test", "test", "device", "1").expect("client config"),
            )
            .expect("client");
            let key = super::saved_sign_in::credential_key("default", guid, &client)
                .expect("credential key");
            assert!(store.save(&key, token), "saved token for {guid}");
        }
        store
    }

    struct Collected {
        results: Vec<(ServerKey, SyncTargetResult, u8)>,
    }

    async fn run(store: SavedSignInStore, targets: Vec<SyncTargetRequest>) -> Collected {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let sink = WorkerSink {
            saved_sign_in: store,
            ..WorkerSink::for_test(sender)
        };
        run_linked_sync(5, Epoch::FIRST, profile(), targets, true, &sink, "device").await;
        let mut results = Vec::new();
        loop {
            match receiver.recv().await.expect("worker event") {
                WorkerEvent::LinkedSyncTargetFinished {
                    server,
                    result,
                    attempts,
                    ..
                } => results.push((server, result, attempts)),
                WorkerEvent::LinkedSyncFinished { .. } => break,
                _ => {}
            }
        }
        Collected { results }
    }

    #[tokio::test]
    async fn each_target_uses_its_own_saved_token_and_equivalent_item_id() {
        let a = spawn_server(GUID_A, "user-a", TOKEN_A).await;
        let b = spawn_server(GUID_B, "user-b", TOKEN_B).await;
        let store = signed_in_store(&[
            (&a.base_url, GUID_A, TOKEN_A),
            (&b.base_url, GUID_B, TOKEN_B),
        ]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let collected = run(
            store,
            vec![
                target(
                    &a.base_url,
                    &key_a,
                    "a-item",
                    &key_a,
                    UserDataKind::Watched,
                    true,
                ),
                target(
                    &b.base_url,
                    &key_b,
                    "b-item",
                    &key_a,
                    UserDataKind::Watched,
                    true,
                ),
            ],
        )
        .await;
        assert_eq!(collected.results.len(), 2);
        // The 503 on each server's first write is retried once.
        for (server, result, attempts) in &collected.results {
            assert_eq!(*result, SyncTargetResult::Applied, "{server}");
            assert_eq!(*attempts, 2, "{server}");
        }
        let a_requests = a
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let b_requests = b
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            a_requests
                .iter()
                .any(|line| line.contains("authenticated=true"))
        );
        assert!(
            b_requests
                .iter()
                .any(|line| line.contains("authenticated=true"))
        );
        assert!(
            b_requests
                .iter()
                .any(|line| line.contains("/UserPlayedItems/b-item"))
        );
        assert!(
            !a_requests
                .iter()
                .any(|line| line.contains("/UserPlayedItems/b-item"))
        );
    }

    #[tokio::test]
    async fn a_refused_token_fails_only_that_target() {
        let a = spawn_server(GUID_A, "user-a", TOKEN_A).await;
        let b = spawn_server(GUID_B, "user-b", TOKEN_B).await;
        // B's saved token is wrong, so only B is refused.
        let store = signed_in_store(&[
            (&a.base_url, GUID_A, TOKEN_A),
            (&b.base_url, GUID_B, "wrong-token"),
        ]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let collected = run(
            store,
            vec![
                target(
                    &a.base_url,
                    &key_a,
                    "a-item",
                    &key_a,
                    UserDataKind::Favorite,
                    true,
                ),
                target(
                    &b.base_url,
                    &key_b,
                    "b-item",
                    &key_a,
                    UserDataKind::Favorite,
                    true,
                ),
            ],
        )
        .await;
        let result_for = |server: &ServerKey| {
            collected
                .results
                .iter()
                .find(|(candidate, ..)| candidate == server)
                .map(|(_, result, attempts)| (*result, *attempts))
                .expect("result")
        };
        assert_eq!(result_for(&key_a).0, SyncTargetResult::Applied);
        assert!(matches!(
            result_for(&key_b),
            (SyncTargetResult::Failed(_), 1)
        ));
    }

    #[tokio::test]
    async fn unwatch_and_unfavorite_send_delete_and_verify_false() {
        let a = spawn_server(GUID_A, "user-a", TOKEN_A).await;
        let b = spawn_server(GUID_B, "user-b", TOKEN_B).await;
        let store = signed_in_store(&[
            (&a.base_url, GUID_A, TOKEN_A),
            (&b.base_url, GUID_B, TOKEN_B),
        ]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let collected = run(
            store,
            vec![
                target(
                    &a.base_url,
                    &key_a,
                    "a-item",
                    &key_a,
                    UserDataKind::Watched,
                    false,
                ),
                target(
                    &b.base_url,
                    &key_b,
                    "b-item",
                    &key_a,
                    UserDataKind::Favorite,
                    false,
                ),
            ],
        )
        .await;
        assert_eq!(collected.results.len(), 2);
        for (server, result, attempts) in &collected.results {
            assert_eq!(*result, SyncTargetResult::Applied, "{server}");
            assert_eq!(*attempts, 2, "{server}");
        }
        let a_reqs = a
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let b_reqs = b
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            a_reqs
                .iter()
                .any(|line| line.starts_with("DELETE /UserPlayedItems/a-item"))
        );
        assert!(
            b_reqs
                .iter()
                .any(|line| line.starts_with("DELETE /UserFavoriteItems/b-item"))
        );
    }

    #[tokio::test]
    async fn mismatched_target_server_guid_refuses_before_sending_token() {
        // B's endpoint answers with GUID_A instead of GUID_B.
        let spoofed_b = spawn_server(GUID_A, "user-b", TOKEN_B).await;
        let store = signed_in_store(&[(&spoofed_b.base_url, GUID_B, TOKEN_B)]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let collected = run(
            store,
            vec![target(
                &spoofed_b.base_url,
                &key_b,
                "b-item",
                &key_a,
                UserDataKind::Watched,
                true,
            )],
        )
        .await;
        assert_eq!(collected.results.len(), 1);
        assert_eq!(
            collected.results[0].1,
            SyncTargetResult::Failed(SyncFailure::InvalidResponse)
        );
        assert_eq!(collected.results[0].2, 1);
        let reqs = spoofed_b
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            !reqs.iter().any(|line| line.contains("authenticated=true")),
            "token must never be sent to a mismatched server GUID"
        );
    }

    #[tokio::test]
    async fn gate_disabled_sends_zero_requests_to_either_server() {
        let a = spawn_server(GUID_A, "user-a", TOKEN_A).await;
        let b = spawn_server(GUID_B, "user-b", TOKEN_B).await;
        let store = signed_in_store(&[
            (&a.base_url, GUID_A, TOKEN_A),
            (&b.base_url, GUID_B, TOKEN_B),
        ]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let sink = WorkerSink {
            saved_sign_in: store,
            ..WorkerSink::for_test(sender)
        };
        run_linked_sync(
            9,
            Epoch::FIRST,
            profile(),
            vec![
                target(
                    &a.base_url,
                    &key_a,
                    "a-item",
                    &key_a,
                    UserDataKind::Watched,
                    true,
                ),
                target(
                    &b.base_url,
                    &key_b,
                    "b-item",
                    &key_a,
                    UserDataKind::Favorite,
                    true,
                ),
            ],
            false,
            &sink,
            "device",
        )
        .await;
        let mut results = Vec::new();
        loop {
            match receiver.recv().await.expect("worker event") {
                WorkerEvent::LinkedSyncTargetFinished {
                    server,
                    result,
                    attempts,
                    ..
                } => results.push((server, result, attempts)),
                WorkerEvent::LinkedSyncFinished { .. } => break,
                _ => {}
            }
        }
        assert_eq!(results.len(), 2);
        for (_, result, attempts) in results {
            assert_eq!(
                result,
                SyncTargetResult::Failed(SyncFailure::ProductionGateDisabled)
            );
            assert_eq!(attempts, 0);
        }
        assert!(
            a.requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        assert!(
            b.requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }

    #[tokio::test]
    async fn missing_saved_sign_in_skips_mutation_without_auth_header() {
        let b = spawn_server(GUID_B, "user-b", TOKEN_B).await;
        let store = signed_in_store(&[]);
        let (key_a, key_b) = (server(GUID_A), server(GUID_B));
        let collected = run(
            store,
            vec![target(
                &b.base_url,
                &key_b,
                "b-item",
                &key_a,
                UserDataKind::Watched,
                true,
            )],
        )
        .await;
        assert_eq!(collected.results.len(), 1);
        assert_eq!(
            collected.results[0].1,
            SyncTargetResult::Failed(SyncFailure::NoSavedSignIn)
        );
        assert_eq!(collected.results[0].2, 1);
        let reqs = b
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(!reqs.iter().any(|line| line.contains("/UserPlayedItems/")));
    }
}
