//! Worker-side bridge for the Requests & Manage screen.
//!
//! `ui::media_requests` is a pure view: it keeps only redacted indicators and
//! emits typed actions. This module turns those actions into commands that run
//! on the API worker thread, and turns the replies back into rows for the view.
//!
//! API keys live in the clients here, in zeroizing storage. Nothing in a
//! command, event, error, or `Debug` output carries a key, URL, or header.

use std::fmt;
use std::time::Duration;

use jellyfin_api::radarr::{
    MoviesSearchCommand, RadarrClient, RadarrConfig, RadarrError, RadarrMovie, RadarrMoviePage,
    RadarrQueueItem, RadarrRelease, ToggleMonitoredRequest,
};
use jellyfin_api::seerr::{
    MAX_SEERR_RESPONSE_BYTES, SeerrConfig, SeerrDiscoverFeed, SeerrError, SeerrMediaDetail,
    SeerrRequestPayload, SeerrRequestResponse, SeerrSearchResponse, SeerrSearchResult,
    decode as decode_seerr,
};
use jellyfin_api::service_bridge::ServiceCapabilities;
use jellyfin_api::sonarr::{
    SonarrClient, SonarrCommand, SonarrConfig, SonarrError, SonarrQueueItem,
    SonarrSeasonPassRequest, SonarrSeries, SonarrSeriesEditorRequest,
};
use jellyfin_api::stream_addon::{
    StreamAddonClient, StreamAddonConfig, StreamAddonError, StreamAddonStream,
};
use jellyfin_api::{JellyfinClient, Session};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use crate::ui::media_requests::{
    MAX_ROWS, MediaRequestsAction, MediaRequestsState, QueueSnapshot, QueueStatus, ReleaseSnapshot,
    RequestArrInsight, RequestsTab, SeerrSearchRequest, StreamMediaType, TorrentReleaseRow,
    resolve_request_arr_insight,
};

/// Header that carries the Seerr API key. The key is never a query parameter.
const SEERR_API_KEY_HEADER: &str = "X-Api-Key";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Which external services have a usable client right now.
///
/// It carries booleans only: the view uses it for its redacted indicators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfiguredServices {
    seerr: bool,
    radarr: bool,
    sonarr: bool,
    stream_addon: bool,
}

impl ConfiguredServices {
    pub(crate) const fn new(seerr: bool, radarr: bool, sonarr: bool) -> Self {
        Self {
            seerr,
            radarr,
            sonarr,
            stream_addon: false,
        }
    }

    pub(crate) const fn with_stream_addon(mut self, stream_addon: bool) -> Self {
        self.stream_addon = stream_addon;
        self
    }

    pub(crate) const fn seerr(self) -> bool {
        self.seerr
    }

    pub(crate) const fn radarr(self) -> bool {
        self.radarr
    }

    pub(crate) const fn sonarr(self) -> bool {
        self.sonarr
    }

    const fn has(self, service: MediaRequestsService) -> bool {
        match service {
            MediaRequestsService::Seerr => self.seerr,
            MediaRequestsService::Radarr => self.radarr,
            MediaRequestsService::Sonarr => self.sonarr,
            MediaRequestsService::StreamAddon => self.stream_addon,
        }
    }
}

/// One external service an action talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaRequestsService {
    Seerr,
    Radarr,
    Sonarr,
    StreamAddon,
}

impl MediaRequestsService {
    const fn label(self) -> &'static str {
        match self {
            Self::Seerr => "Seerr",
            Self::Radarr => "Radarr",
            Self::Sonarr => "Sonarr",
            Self::StreamAddon => "Stream addon",
        }
    }
}

/// A Requests & Manage failure, with no URL, key, header, or response text.
#[derive(Debug)]
pub(crate) enum MediaRequestsError {
    NotConfigured(MediaRequestsService),
    QueueNotConfigured,
    Seerr(SeerrClientError),
    Radarr(RadarrError),
    Sonarr(SonarrError),
    StreamAddon(StreamAddonError),
}

impl fmt::Display for MediaRequestsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured(service) => {
                write!(formatter, "{} is not configured.", service.label())
            }
            Self::QueueNotConfigured => {
                formatter.write_str("Radarr and Sonarr are not configured.")
            }
            Self::Seerr(error) => write!(formatter, "{error}"),
            Self::Radarr(error) => write!(formatter, "{error}"),
            Self::Sonarr(error) => write!(formatter, "{error}"),
            Self::StreamAddon(error) => write!(formatter, "{error}"),
        }
    }
}

impl From<StreamAddonError> for MediaRequestsError {
    fn from(error: StreamAddonError) -> Self {
        Self::StreamAddon(error)
    }
}

impl From<SeerrClientError> for MediaRequestsError {
    fn from(error: SeerrClientError) -> Self {
        Self::Seerr(error)
    }
}

impl From<RadarrError> for MediaRequestsError {
    fn from(error: RadarrError) -> Self {
        Self::Radarr(error)
    }
}

impl From<SonarrError> for MediaRequestsError {
    fn from(error: SonarrError) -> Self {
        Self::Sonarr(error)
    }
}

/// One request queued for the API worker.
///
/// It carries ids and desired values only. Keys stay in [`MediaRequestsServices`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MediaRequestsCommand {
    LoadDiscover {
        request_id: u64,
        search: SeerrSearchRequest,
    },
    LoadDiscoverFeed {
        request_id: u64,
        feed: SeerrDiscoverFeed,
        page: u32,
    },
    LoadRequests {
        request_id: u64,
    },
    LoadMovies {
        request_id: u64,
    },
    LoadSeries {
        request_id: u64,
    },
    LoadCalendar {
        request_id: u64,
        month: (i32, u32),
    },
    LoadWanted {
        request_id: u64,
    },
    LoadQueue {
        request_id: u64,
    },
    RequestMovie {
        request_id: u64,
        media_id: i64,
    },
    RequestSeries {
        request_id: u64,
        media_id: i64,
        seasons: Vec<u32>,
    },
    ToggleMovieMonitored {
        request_id: u64,
        movie_id: i64,
        monitored: bool,
    },
    SearchMovie {
        request_id: u64,
        movie_id: i64,
    },
    ToggleSeriesMonitored {
        request_id: u64,
        series_id: i64,
        monitored: bool,
    },
    ToggleSeasonMonitored {
        request_id: u64,
        series_id: i64,
        season_number: i64,
        monitored: bool,
    },
    SearchSeason {
        request_id: u64,
        series_id: i64,
        season_number: i64,
    },
    LoadStreams {
        request_id: u64,
        media_type: StreamMediaType,
        imdb_id: String,
        title: String,
        season: Option<u32>,
        episode: Option<u32>,
    },
    LoadMovieReleases {
        request_id: u64,
        movie_id: i64,
        title: String,
    },
    LoadEpisodeReleases {
        request_id: u64,
        episode_id: i64,
        title: String,
    },
}

impl MediaRequestsCommand {
    pub(crate) fn request_id(&self) -> u64 {
        match self {
            Self::LoadDiscover { request_id, .. }
            | Self::LoadDiscoverFeed { request_id, .. }
            | Self::LoadRequests { request_id }
            | Self::LoadMovies { request_id }
            | Self::LoadSeries { request_id }
            | Self::LoadCalendar { request_id, .. }
            | Self::LoadWanted { request_id }
            | Self::LoadQueue { request_id }
            | Self::RequestMovie { request_id, .. }
            | Self::RequestSeries { request_id, .. }
            | Self::ToggleMovieMonitored { request_id, .. }
            | Self::SearchMovie { request_id, .. }
            | Self::ToggleSeriesMonitored { request_id, .. }
            | Self::ToggleSeasonMonitored { request_id, .. }
            | Self::SearchSeason { request_id, .. }
            | Self::LoadStreams { request_id, .. }
            | Self::LoadMovieReleases { request_id, .. }
            | Self::LoadEpisodeReleases { request_id, .. } => *request_id,
        }
    }

    /// Reads can share the scheduler's read lane; mutations stay on the control lane.
    pub(crate) const fn is_read(&self) -> bool {
        matches!(
            self,
            Self::LoadDiscover { .. }
                | Self::LoadDiscoverFeed { .. }
                | Self::LoadRequests { .. }
                | Self::LoadMovies { .. }
                | Self::LoadSeries { .. }
                | Self::LoadCalendar { .. }
                | Self::LoadWanted { .. }
                | Self::LoadQueue { .. }
                | Self::LoadStreams { .. }
                | Self::LoadMovieReleases { .. }
                | Self::LoadEpisodeReleases { .. }
        )
    }

    /// The tab a load refreshes. Mutations return `None`: they do not own list state.
    pub(crate) fn tab(&self) -> Option<RequestsTab> {
        match self {
            Self::LoadDiscover { .. } | Self::LoadDiscoverFeed { .. } => {
                Some(RequestsTab::Discover)
            }
            Self::LoadRequests { .. } => Some(RequestsTab::Requests),
            Self::LoadMovies { .. } => Some(RequestsTab::Movies),
            Self::LoadSeries { .. } => Some(RequestsTab::Series),
            Self::LoadCalendar { .. } => Some(RequestsTab::Calendar),
            Self::LoadWanted { .. } => Some(RequestsTab::Wanted),
            Self::LoadQueue { .. } => Some(RequestsTab::Queue),
            _ => None,
        }
    }
}

/// What the worker reports back for one [`MediaRequestsCommand`].
#[derive(Debug)]
pub(crate) enum MediaRequestsEvent {
    DiscoverLoaded {
        request_id: u64,
        results: Vec<SeerrSearchResult>,
    },
    RequestsLoaded {
        request_id: u64,
        requests: Vec<SeerrRequestResponse>,
        insights: Vec<Option<RequestArrInsight>>,
    },
    MoviesLoaded {
        request_id: u64,
        movies: Vec<RadarrMovie>,
    },
    SeriesLoaded {
        request_id: u64,
        series: Vec<SonarrSeries>,
    },
    CalendarLoaded {
        request_id: u64,
        calendar: ReleaseSnapshot,
    },
    WantedLoaded {
        request_id: u64,
        wanted: ReleaseSnapshot,
    },
    QueueLoaded {
        request_id: u64,
        queue: QueueSnapshot,
    },
    ActionFinished {
        request_id: u64,
        action: MediaRequestsAction,
    },
    StreamsLoaded {
        request_id: u64,
        title: String,
        streams: Vec<StreamAddonStream>,
    },
    ReleasesLoaded {
        request_id: u64,
        title: String,
        releases: Vec<TorrentReleaseRow>,
    },
    Failed {
        request_id: u64,
        tab: Option<RequestsTab>,
        error: MediaRequestsError,
    },
}

impl MediaRequestsEvent {
    /// The command this reply belongs to. The app drops replies it no longer waits for.
    pub(crate) fn request_id(&self) -> u64 {
        match self {
            Self::DiscoverLoaded { request_id, .. }
            | Self::RequestsLoaded { request_id, .. }
            | Self::MoviesLoaded { request_id, .. }
            | Self::SeriesLoaded { request_id, .. }
            | Self::CalendarLoaded { request_id, .. }
            | Self::WantedLoaded { request_id, .. }
            | Self::QueueLoaded { request_id, .. }
            | Self::ActionFinished { request_id, .. }
            | Self::StreamsLoaded { request_id, .. }
            | Self::ReleasesLoaded { request_id, .. }
            | Self::Failed { request_id, .. } => *request_id,
        }
    }

    /// The tab a list reply replaces. Mutations return `None`: they finish an
    /// action, not a list read, and the app tracks their ids separately.
    pub(crate) fn tab(&self) -> Option<RequestsTab> {
        match self {
            Self::DiscoverLoaded { .. } => Some(RequestsTab::Discover),
            Self::RequestsLoaded { .. } => Some(RequestsTab::Requests),
            Self::MoviesLoaded { .. } => Some(RequestsTab::Movies),
            Self::SeriesLoaded { .. } => Some(RequestsTab::Series),
            Self::CalendarLoaded { .. } => Some(RequestsTab::Calendar),
            Self::WantedLoaded { .. } => Some(RequestsTab::Wanted),
            Self::QueueLoaded { .. } => Some(RequestsTab::Queue),
            Self::ActionFinished { .. }
            | Self::StreamsLoaded { .. }
            | Self::ReleasesLoaded { .. } => None,
            Self::Failed { tab, .. } => *tab,
        }
    }
}

/// Fold one worker reply into the page state.
///
/// Returns a short, already-safe notice for the header, or `None` when the
/// event only replaces rows.
pub(crate) fn apply_event(
    state: &mut MediaRequestsState,
    event: MediaRequestsEvent,
) -> Option<String> {
    match event {
        MediaRequestsEvent::DiscoverLoaded { results, .. } => {
            state.set_discover(results);
            None
        }
        MediaRequestsEvent::RequestsLoaded {
            requests, insights, ..
        } => {
            state.set_requests(requests, insights);
            None
        }
        MediaRequestsEvent::MoviesLoaded { movies, .. } => {
            state.set_movies(movies);
            None
        }
        MediaRequestsEvent::SeriesLoaded { series, .. } => {
            state.set_series(series);
            None
        }
        MediaRequestsEvent::CalendarLoaded { calendar, .. } => {
            let notice = calendar.failure_notice();
            state.set_calendar(calendar);
            notice
        }
        MediaRequestsEvent::WantedLoaded { wanted, .. } => {
            let notice = wanted.failure_notice();
            state.set_wanted(wanted);
            notice
        }
        MediaRequestsEvent::QueueLoaded { queue, .. } => {
            // A partial queue stays loaded: one service's failure must not
            // hide the other service's rows. The notice names the failure.
            let notice = queue.failure_notice();
            state.set_queue(queue);
            notice
        }
        MediaRequestsEvent::StreamsLoaded { title, streams, .. } => {
            state.set_stream_results(title, streams);
            None
        }
        MediaRequestsEvent::ReleasesLoaded {
            title, releases, ..
        } => {
            state.set_release_results(title, releases);
            None
        }
        MediaRequestsEvent::ActionFinished { action, .. } => Some(match action {
            MediaRequestsAction::RequestMovie { .. }
            | MediaRequestsAction::RequestSeries { .. } => "Request sent.".to_owned(),
            MediaRequestsAction::SearchMovie { .. } | MediaRequestsAction::SearchSeason { .. } => {
                "Search started.".to_owned()
            }
            MediaRequestsAction::ToggleMovieMonitored { .. }
            | MediaRequestsAction::ToggleSeriesMonitored { .. }
            | MediaRequestsAction::ToggleSeasonMonitored { .. } => "Monitoring updated.".to_owned(),
            MediaRequestsAction::RefreshQueue => "Queue refreshed.".to_owned(),
            MediaRequestsAction::LoadStreams { .. } => "Streams loaded.".to_owned(),
            MediaRequestsAction::FindMovieTorrents { .. }
            | MediaRequestsAction::FindEpisodeTorrents { .. } => "Torrents loaded.".to_owned(),
        }),
        MediaRequestsEvent::Failed { tab, error, .. } => {
            if let Some(tab) = tab {
                state.fail_load(tab);
            }
            Some(error.to_string())
        }
    }
}

/// Map one clicked action to its worker command, refusing an unconfigured service.
pub(crate) fn dispatch(
    request_id: u64,
    action: MediaRequestsAction,
    configured: ConfiguredServices,
) -> Result<MediaRequestsCommand, MediaRequestsError> {
    let command = match action {
        MediaRequestsAction::RequestMovie { media_id } => {
            require(configured, MediaRequestsService::Seerr)?;
            MediaRequestsCommand::RequestMovie {
                request_id,
                media_id,
            }
        }
        MediaRequestsAction::RequestSeries { media_id, seasons } => {
            require(configured, MediaRequestsService::Seerr)?;
            MediaRequestsCommand::RequestSeries {
                request_id,
                media_id,
                seasons,
            }
        }
        MediaRequestsAction::ToggleMovieMonitored {
            movie_id,
            monitored,
        } => {
            require(configured, MediaRequestsService::Radarr)?;
            MediaRequestsCommand::ToggleMovieMonitored {
                request_id,
                movie_id,
                monitored,
            }
        }
        MediaRequestsAction::SearchMovie { movie_id } => {
            require(configured, MediaRequestsService::Radarr)?;
            MediaRequestsCommand::SearchMovie {
                request_id,
                movie_id,
            }
        }
        MediaRequestsAction::ToggleSeriesMonitored {
            series_id,
            monitored,
        } => {
            require(configured, MediaRequestsService::Sonarr)?;
            MediaRequestsCommand::ToggleSeriesMonitored {
                request_id,
                series_id,
                monitored,
            }
        }
        MediaRequestsAction::ToggleSeasonMonitored {
            series_id,
            season_number,
            monitored,
        } => {
            require(configured, MediaRequestsService::Sonarr)?;
            MediaRequestsCommand::ToggleSeasonMonitored {
                request_id,
                series_id,
                season_number,
                monitored,
            }
        }
        MediaRequestsAction::SearchSeason {
            series_id,
            season_number,
        } => {
            require(configured, MediaRequestsService::Sonarr)?;
            MediaRequestsCommand::SearchSeason {
                request_id,
                series_id,
                season_number,
            }
        }
        MediaRequestsAction::RefreshQueue => {
            if !configured.has(MediaRequestsService::Radarr)
                && !configured.has(MediaRequestsService::Sonarr)
            {
                return Err(MediaRequestsError::QueueNotConfigured);
            }
            MediaRequestsCommand::LoadQueue { request_id }
        }
        MediaRequestsAction::LoadStreams {
            media_type,
            imdb_id,
            title,
            season,
            episode,
        } => {
            require(configured, MediaRequestsService::StreamAddon)?;
            MediaRequestsCommand::LoadStreams {
                request_id,
                media_type,
                imdb_id,
                title,
                season,
                episode,
            }
        }
        MediaRequestsAction::FindMovieTorrents { movie_id, title } => {
            require(configured, MediaRequestsService::Radarr)?;
            MediaRequestsCommand::LoadMovieReleases {
                request_id,
                movie_id,
                title,
            }
        }
        MediaRequestsAction::FindEpisodeTorrents { episode_id, title } => {
            require(configured, MediaRequestsService::Sonarr)?;
            MediaRequestsCommand::LoadEpisodeReleases {
                request_id,
                episode_id,
                title,
            }
        }
    };
    Ok(command)
}

/// The load a tab wants, if any. Discover loads the selected feed when search
/// is empty, or runs a search when query text is present.
pub(crate) fn load_for_tab(
    request_id: u64,
    tab: RequestsTab,
    search: Option<SeerrSearchRequest>,
    discover_feed: SeerrDiscoverFeed,
    discover_page: u32,
    calendar_month: Option<(i32, u32)>,
    configured: ConfiguredServices,
) -> Result<Option<MediaRequestsCommand>, MediaRequestsError> {
    let command = match tab {
        RequestsTab::Discover => {
            require(configured, MediaRequestsService::Seerr)?;
            match search {
                Some(search) if !search.query.trim().is_empty() => {
                    Some(MediaRequestsCommand::LoadDiscover { request_id, search })
                }
                _ => Some(MediaRequestsCommand::LoadDiscoverFeed {
                    request_id,
                    feed: discover_feed,
                    page: discover_page.max(1),
                }),
            }
        }
        RequestsTab::Requests => {
            require(configured, MediaRequestsService::Seerr)?;
            Some(MediaRequestsCommand::LoadRequests { request_id })
        }
        RequestsTab::Movies => {
            require(configured, MediaRequestsService::Radarr)?;
            Some(MediaRequestsCommand::LoadMovies { request_id })
        }
        RequestsTab::Series => {
            require(configured, MediaRequestsService::Sonarr)?;
            Some(MediaRequestsCommand::LoadSeries { request_id })
        }
        RequestsTab::Calendar => {
            if !configured.has(MediaRequestsService::Radarr)
                && !configured.has(MediaRequestsService::Sonarr)
            {
                return Err(MediaRequestsError::QueueNotConfigured);
            }
            Some(MediaRequestsCommand::LoadCalendar {
                request_id,
                month: calendar_month.unwrap_or_else(current_calendar_month),
            })
        }
        RequestsTab::Wanted => {
            if !configured.has(MediaRequestsService::Radarr)
                && !configured.has(MediaRequestsService::Sonarr)
            {
                return Err(MediaRequestsError::QueueNotConfigured);
            }
            Some(MediaRequestsCommand::LoadWanted { request_id })
        }
        RequestsTab::Queue => {
            if !configured.has(MediaRequestsService::Radarr)
                && !configured.has(MediaRequestsService::Sonarr)
            {
                return Err(MediaRequestsError::QueueNotConfigured);
            }
            Some(MediaRequestsCommand::LoadQueue { request_id })
        }
    };
    Ok(command)
}

fn require(
    configured: ConfiguredServices,
    service: MediaRequestsService,
) -> Result<(), MediaRequestsError> {
    if configured.has(service) {
        Ok(())
    } else {
        Err(MediaRequestsError::NotConfigured(service))
    }
}

/// One service's address and key, moved into the worker.
///
/// The key is zeroizing, and `Debug` never prints the address or the key.
pub(crate) struct ServiceAccess {
    pub(crate) base_url: String,
    pub(crate) api_key: Zeroizing<String>,
    pub(crate) allow_insecure_remote_http: bool,
}

impl fmt::Debug for ServiceAccess {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ServiceAccess")
            .field("base_url", &"[configured]")
            .field("api_key", &"[REDACTED]")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

impl ServiceAccess {
    fn seerr_client(self) -> Result<SeerrClient, SeerrClientError> {
        let config = if self.allow_insecure_remote_http {
            SeerrConfig::new_with_insecure_remote_http(&self.base_url, self.api_key.as_str())?
        } else {
            SeerrConfig::new(&self.base_url, self.api_key.as_str())?
        };
        SeerrClient::new(config)
    }

    fn radarr_client(self) -> Result<RadarrClient, RadarrError> {
        let mut config = RadarrConfig::new(&self.base_url, self.api_key.as_str())?;
        if self.allow_insecure_remote_http {
            config = config.with_insecure_remote_http();
        }
        RadarrClient::new(config)
    }

    fn sonarr_client(self) -> Result<SonarrClient, SonarrError> {
        let mut config = SonarrConfig::new(&self.base_url, self.api_key.as_str())?;
        if self.allow_insecure_remote_http {
            config = config.with_insecure_remote_http();
        }
        SonarrClient::new(config)
    }
}

/// Redacted manifest URL for a user-configured stream addon.
pub(crate) struct StreamAddonAccess {
    pub(crate) manifest_url: Zeroizing<String>,
    pub(crate) allow_insecure_remote_http: bool,
}

impl fmt::Debug for StreamAddonAccess {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamAddonAccess")
            .field("manifest_url", &"[REDACTED]")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

impl StreamAddonAccess {
    pub(crate) fn stream_addon_client(self) -> Result<StreamAddonClient, StreamAddonError> {
        let config = if self.allow_insecure_remote_http {
            StreamAddonConfig::with_insecure_remote_http(&self.manifest_url)?
        } else {
            StreamAddonConfig::new(&self.manifest_url)?
        };
        StreamAddonClient::new(config)
    }
}

/// Addresses and keys for the three services. The app never keeps this.
#[derive(Debug, Default)]
pub(crate) struct MediaRequestsConfig {
    pub(crate) seerr: Option<ServiceAccess>,
    pub(crate) radarr: Option<ServiceAccess>,
    pub(crate) sonarr: Option<ServiceAccess>,
}

/// The clients owned by the API worker thread.
#[derive(Clone, Default)]
pub(crate) struct MediaRequestsServices {
    seerr: Option<SeerrClient>,
    radarr: Option<RadarrClient>,
    sonarr: Option<SonarrClient>,
    // Keep poster connections within this configuration, separate from authenticated APIs.
    artwork: std::sync::OnceLock<reqwest::Client>,
}

impl MediaRequestsServices {
    /// Replace every client from `config`, returning which ones could be built.
    ///
    /// A bad address or key leaves that service unconfigured instead of
    /// reporting why: the reason could name the URL.
    pub(crate) fn configure(&mut self, config: MediaRequestsConfig) -> ConfiguredServices {
        self.artwork = Default::default();
        self.seerr = config.seerr.and_then(|access| access.seerr_client().ok());
        self.radarr = config.radarr.and_then(|access| access.radarr_client().ok());
        self.sonarr = config.sonarr.and_then(|access| access.sonarr_client().ok());
        self.configured()
    }

    pub(crate) fn configured(&self) -> ConfiguredServices {
        ConfiguredServices::new(
            self.seerr.is_some(),
            self.radarr.is_some(),
            self.sonarr.is_some(),
        )
    }

    /// Install same-origin bridge clients for services allowed by the local
    /// configuration and advertised by the authenticated admin's server.
    ///
    /// Existing clients are never replaced, so a locally configured Radarr or
    /// Sonarr always takes precedence. Bridge clients hold only the Jellyfin
    /// session authorization (never a service API key) and are dropped with
    /// this service set on sign-out, session replacement or reauthentication.
    pub(crate) fn apply_service_bridge(
        &mut self,
        client: &JellyfinClient,
        session: &Session,
        capabilities: &ServiceCapabilities,
        allow_radarr: bool,
        allow_sonarr: bool,
    ) {
        if allow_radarr
            && capabilities.radarr_available()
            && self.radarr.is_none()
            && let Ok(radarr) = client.radarr_service_bridge(session)
        {
            self.radarr = Some(radarr);
        }
        if allow_sonarr
            && capabilities.sonarr_available()
            && self.sonarr.is_none()
            && let Ok(sonarr) = client.sonarr_service_bridge(session)
        {
            self.sonarr = Some(sonarr);
        }
    }

    fn seerr(&self) -> Result<&SeerrClient, MediaRequestsError> {
        self.seerr.as_ref().ok_or(MediaRequestsError::NotConfigured(
            MediaRequestsService::Seerr,
        ))
    }

    fn radarr(&self) -> Result<&RadarrClient, MediaRequestsError> {
        self.radarr
            .as_ref()
            .ok_or(MediaRequestsError::NotConfigured(
                MediaRequestsService::Radarr,
            ))
    }

    fn sonarr(&self) -> Result<&SonarrClient, MediaRequestsError> {
        self.sonarr
            .as_ref()
            .ok_or(MediaRequestsError::NotConfigured(
                MediaRequestsService::Sonarr,
            ))
    }
}

/// Run one command with an optional independently configured stream addon client
/// so updating the addon never resets Seerr, Radarr, or Sonarr.
pub(crate) async fn execute_with_addon(
    command: MediaRequestsCommand,
    services: &MediaRequestsServices,
    stream_addon: Option<&StreamAddonClient>,
) -> MediaRequestsEvent {
    let request_id = command.request_id();
    let tab = command.tab();
    match run(command, services, stream_addon).await {
        Ok(event) => event,
        Err(error) => MediaRequestsEvent::Failed {
            request_id,
            tab,
            error,
        },
    }
}

async fn run(
    command: MediaRequestsCommand,
    services: &MediaRequestsServices,
    stream_addon: Option<&StreamAddonClient>,
) -> Result<MediaRequestsEvent, MediaRequestsError> {
    Ok(match command {
        MediaRequestsCommand::LoadDiscover { request_id, search } => {
            let response = services.seerr()?.search(&search.query, search.page).await?;
            MediaRequestsEvent::DiscoverLoaded {
                request_id,
                results: response.results,
            }
        }
        MediaRequestsCommand::LoadDiscoverFeed {
            request_id,
            feed,
            page,
        } => {
            let response = services.seerr()?.discover(feed, page).await?;
            MediaRequestsEvent::DiscoverLoaded {
                request_id,
                results: response.results,
            }
        }
        MediaRequestsCommand::LoadRequests { request_id } => {
            let requests = services.seerr()?.requests().await?;
            let insights = request_insights(services, &requests).await;
            MediaRequestsEvent::RequestsLoaded {
                request_id,
                requests,
                insights,
            }
        }
        MediaRequestsCommand::LoadMovies { request_id } => {
            let movies = list_movies(services.radarr()?).await?;
            MediaRequestsEvent::MoviesLoaded { request_id, movies }
        }
        MediaRequestsCommand::LoadSeries { request_id } => {
            let series = services.sonarr()?.series().await?;
            MediaRequestsEvent::SeriesLoaded { request_id, series }
        }
        MediaRequestsCommand::LoadCalendar { request_id, month } => {
            let calendar = load_releases(services, Some(month)).await?;
            MediaRequestsEvent::CalendarLoaded {
                request_id,
                calendar,
            }
        }
        MediaRequestsCommand::LoadWanted { request_id } => {
            let wanted = load_releases(services, None).await?;
            MediaRequestsEvent::WantedLoaded { request_id, wanted }
        }
        MediaRequestsCommand::LoadQueue { request_id } => {
            let queue = load_queue(services).await?;
            MediaRequestsEvent::QueueLoaded { request_id, queue }
        }
        MediaRequestsCommand::RequestMovie {
            request_id,
            media_id,
        } => {
            services
                .seerr()?
                .create_request(&SeerrRequestPayload::movie(media_id))
                .await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::RequestMovie { media_id },
            }
        }
        MediaRequestsCommand::RequestSeries {
            request_id,
            media_id,
            seasons,
        } => {
            let requested = if seasons.is_empty() {
                None
            } else {
                Some(seasons.clone())
            };
            services
                .seerr()?
                .create_request(&SeerrRequestPayload::tv(media_id, requested))
                .await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::RequestSeries { media_id, seasons },
            }
        }
        MediaRequestsCommand::ToggleMovieMonitored {
            request_id,
            movie_id,
            monitored,
        } => {
            toggle_movie_monitored(services.radarr()?, movie_id, monitored).await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::ToggleMovieMonitored {
                    movie_id,
                    monitored,
                },
            }
        }
        MediaRequestsCommand::SearchMovie {
            request_id,
            movie_id,
        } => {
            search_movie(services.radarr()?, movie_id).await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::SearchMovie { movie_id },
            }
        }
        MediaRequestsCommand::ToggleSeriesMonitored {
            request_id,
            series_id,
            monitored,
        } => {
            services
                .sonarr()?
                .set_series_monitored(&SonarrSeriesEditorRequest::new([series_id], monitored))
                .await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::ToggleSeriesMonitored {
                    series_id,
                    monitored,
                },
            }
        }
        MediaRequestsCommand::ToggleSeasonMonitored {
            request_id,
            series_id,
            season_number,
            monitored,
        } => {
            services
                .sonarr()?
                .set_seasons_monitored(&SonarrSeasonPassRequest::new(
                    series_id,
                    season_number,
                    monitored,
                ))
                .await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::ToggleSeasonMonitored {
                    series_id,
                    season_number,
                    monitored,
                },
            }
        }
        MediaRequestsCommand::SearchSeason {
            request_id,
            series_id,
            season_number,
        } => {
            services
                .sonarr()?
                .run_command(&SonarrCommand::season_search(series_id, season_number))
                .await?;
            MediaRequestsEvent::ActionFinished {
                request_id,
                action: MediaRequestsAction::SearchSeason {
                    series_id,
                    season_number,
                },
            }
        }
        MediaRequestsCommand::LoadStreams {
            request_id,
            media_type,
            imdb_id,
            title,
            season,
            episode,
        } => {
            let client = stream_addon.ok_or(MediaRequestsError::NotConfigured(
                MediaRequestsService::StreamAddon,
            ))?;
            let streams = match media_type {
                StreamMediaType::Movie => client.fetch_movie_streams(&imdb_id).await?,
                StreamMediaType::Series => {
                    client
                        .fetch_series_streams(&imdb_id, season.unwrap_or(1), episode.unwrap_or(1))
                        .await?
                }
            };
            MediaRequestsEvent::StreamsLoaded {
                request_id,
                title,
                streams,
            }
        }
        MediaRequestsCommand::LoadMovieReleases {
            request_id,
            movie_id,
            title,
        } => {
            let releases = load_radarr_releases(services.radarr()?, movie_id).await?;
            MediaRequestsEvent::ReleasesLoaded {
                request_id,
                title,
                releases,
            }
        }
        MediaRequestsCommand::LoadEpisodeReleases {
            request_id,
            episode_id,
            title,
        } => {
            let raw = services.sonarr()?.releases_for_episode(episode_id).await?;
            let releases = normalize_torrent_releases(raw.into_iter().map(|r| {
                let is_torrent = r.is_torrent();
                let magnet = r.magnet_uri();
                (r.title, r.indexer, r.size, r.seeders, is_torrent, magnet)
            }));
            MediaRequestsEvent::ReleasesLoaded {
                request_id,
                title,
                releases,
            }
        }
    })
}

/// Radarr's queue envelope. Unknown fields are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RadarrQueuePage {
    records: Vec<RadarrQueueItem>,
}

async fn list_movies(radarr: &RadarrClient) -> Result<Vec<RadarrMovie>, MediaRequestsError> {
    let request = radarr.request(reqwest::Method::GET, &["movie"])?;
    Ok(radarr.send_json(request).await?)
}

fn calendar_month(date: impl chrono::Datelike) -> (i32, u32) {
    (date.year(), date.month())
}

pub(crate) fn current_calendar_month() -> (i32, u32) {
    calendar_month(chrono::Local::now())
}

fn calendar_window_iso((year, month): (i32, u32)) -> (String, String) {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    (
        format!("{year:04}-{month:02}-01"),
        format!("{next_year:04}-{next_month:02}-01"),
    )
}

fn service_rows<T>(result: Option<Result<Vec<T>, MediaRequestsError>>) -> (Vec<T>, QueueStatus) {
    match result {
        None => (Vec::new(), QueueStatus::NotConfigured),
        Some(Ok(rows)) => (rows, QueueStatus::Loaded),
        Some(Err(error)) => (Vec::new(), QueueStatus::failed(error.to_string())),
    }
}

async fn load_releases(
    services: &MediaRequestsServices,
    calendar_month: Option<(i32, u32)>,
) -> Result<ReleaseSnapshot, MediaRequestsError> {
    if services.radarr.is_none() && services.sonarr.is_none() {
        return Err(MediaRequestsError::QueueNotConfigured);
    }
    let window = calendar_month.map(calendar_window_iso);
    let (radarr, sonarr) = tokio::join!(
        async {
            let client = services.radarr.as_ref()?;
            Some(match &window {
                Some((start, end)) => load_radarr_calendar(client, start, end).await,
                None => load_radarr_wanted(client).await,
            })
        },
        async {
            let client = services.sonarr.as_ref()?;
            Some(
                match &window {
                    Some((start, end)) => client.calendar(start, end).await,
                    None => client.wanted_missing(50).await,
                }
                .map_err(MediaRequestsError::from),
            )
        }
    );
    let (movies, radarr_status) = service_rows(radarr);
    let (episodes, sonarr_status) = service_rows(sonarr);
    Ok(ReleaseSnapshot {
        movies,
        episodes,
        radarr_status,
        sonarr_status,
    })
}

async fn load_radarr_calendar(
    radarr: &RadarrClient,
    start: &str,
    end: &str,
) -> Result<Vec<RadarrMovie>, MediaRequestsError> {
    let request = radarr
        .request(reqwest::Method::GET, &["calendar"])?
        .query(&[("start", start), ("end", end)]);
    Ok(radarr.send_json(request).await?)
}

async fn load_radarr_wanted(radarr: &RadarrClient) -> Result<Vec<RadarrMovie>, MediaRequestsError> {
    let request = radarr
        .request(reqwest::Method::GET, &["wanted", "missing"])?
        .query(&[("pageSize", "50")]);
    let page: RadarrMoviePage = radarr.send_json(request).await?;
    Ok(page.records)
}

async fn load_radarr_releases(
    radarr: &RadarrClient,
    movie_id: i64,
) -> Result<Vec<TorrentReleaseRow>, MediaRequestsError> {
    let request = radarr
        .request(reqwest::Method::GET, &["release"])?
        .query(&[("movieId", movie_id.to_string())]);
    let raw: Vec<RadarrRelease> = radarr.send_json(request).await?;
    Ok(normalize_torrent_releases(raw.into_iter().map(|r| {
        let is_torrent = r.is_torrent();
        let magnet = r.magnet_uri();
        (r.title, r.indexer, r.size, r.seeders, is_torrent, magnet)
    })))
}

fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.0} MB", bytes as f64 / MIB)
    } else if bytes > 0 {
        format!("{bytes} B")
    } else {
        "?".to_owned()
    }
}

fn normalize_torrent_releases(
    items: impl Iterator<Item = (String, String, u64, Option<u32>, bool, Option<String>)>,
) -> Vec<TorrentReleaseRow> {
    let mut rows: Vec<TorrentReleaseRow> = items
        .filter_map(|(title, indexer, size, seeders, is_torrent, magnet)| {
            if !is_torrent {
                return None;
            }
            let magnet = magnet?;
            Some(TorrentReleaseRow {
                title,
                indexer,
                size_label: format_bytes(size),
                seeders: seeders.unwrap_or(0),
                magnet_or_hash: Zeroizing::new(magnet),
            })
        })
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.seeders));
    rows.truncate(30);
    rows
}

// A stalled queue should not discard another service's completed results.
async fn optional_rows<T, E>(read: Option<impl Future<Output = Result<Vec<T>, E>>>) -> Vec<T> {
    let Some(read) = read else {
        return Vec::new();
    };
    tokio::time::timeout(Duration::from_secs(3), read)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

async fn request_insights(
    services: &MediaRequestsServices,
    requests: &[SeerrRequestResponse],
) -> Vec<Option<RequestArrInsight>> {
    let rows = &requests[..requests.len().min(MAX_ROWS)];
    let movies = services
        .radarr
        .as_ref()
        .filter(|_| rows.iter().any(|r| r.media_kind() == Some("movie")));
    let series = services.sonarr.as_ref().filter(|_| {
        rows.iter()
            .any(|r| matches!(r.media_kind(), Some("tv" | "series")))
    });
    if movies.is_none() && series.is_none() {
        return Vec::new();
    }
    let (movies, series, radarr_queue, sonarr_queue) = tokio::join!(
        optional_rows(movies.map(list_movies)),
        optional_rows(series.map(SonarrClient::series)),
        optional_rows(movies.map(load_radarr_queue)),
        optional_rows(series.map(SonarrClient::queue)),
    );
    rows.iter()
        .map(|request| {
            resolve_request_arr_insight(request, &movies, &radarr_queue, &series, &sonarr_queue)
        })
        .collect()
}

async fn load_queue(services: &MediaRequestsServices) -> Result<QueueSnapshot, MediaRequestsError> {
    if services.radarr.is_none() && services.sonarr.is_none() {
        return Err(MediaRequestsError::QueueNotConfigured);
    }
    // Each service is read independently: a failure marks that service and
    // keeps the other service's rows.
    let (radarr, sonarr) = tokio::join!(
        async { Some(load_radarr_queue(services.radarr.as_ref()?).await) },
        async {
            Some(
                services
                    .sonarr
                    .as_ref()?
                    .queue()
                    .await
                    .map_err(MediaRequestsError::from),
            )
        }
    );
    Ok(merge_queue(radarr, sonarr))
}

async fn load_radarr_queue(
    radarr: &RadarrClient,
) -> Result<Vec<RadarrQueueItem>, MediaRequestsError> {
    let request = radarr.request(reqwest::Method::GET, &["queue"])?;
    let page: RadarrQueuePage = radarr.send_json(request).await?;
    Ok(page.records)
}

/// Fold each service's independent queue read into one snapshot.
///
/// A failure only marks that service: the other service's rows are kept, and
/// the status distinguishes a failed read from an empty queue. The stored
/// reason is the typed error's `Display`, which carries no URL, key, header, or
/// response body.
fn merge_queue(
    radarr: Option<Result<Vec<RadarrQueueItem>, MediaRequestsError>>,
    sonarr: Option<Result<Vec<SonarrQueueItem>, MediaRequestsError>>,
) -> QueueSnapshot {
    let (radarr, radarr_status) = service_rows(radarr);
    let (sonarr, sonarr_status) = service_rows(sonarr);
    QueueSnapshot {
        radarr,
        sonarr,
        radarr_status,
        sonarr_status,
    }
}

async fn toggle_movie_monitored(
    radarr: &RadarrClient,
    movie_id: i64,
    monitored: bool,
) -> Result<(), MediaRequestsError> {
    let payload = ToggleMonitoredRequest::new([movie_id], monitored);
    let request = radarr
        .request(reqwest::Method::PUT, &["movie", "editor"])?
        .json(&payload);
    let response = request.send().await.map_err(radarr_send_error)?;
    check_radarr_status(response.status())
}

async fn search_movie(radarr: &RadarrClient, movie_id: i64) -> Result<(), MediaRequestsError> {
    let payload = MoviesSearchCommand::new([movie_id]);
    let request = radarr
        .request(reqwest::Method::POST, &["command"])?
        .json(&payload);
    let response = request.send().await.map_err(radarr_send_error)?;
    check_radarr_status(response.status())
}

fn radarr_send_error(error: reqwest::Error) -> MediaRequestsError {
    let kind = if error.is_timeout() {
        RadarrError::Timeout
    } else if error.is_connect() {
        RadarrError::Unreachable
    } else {
        RadarrError::Transport
    };
    MediaRequestsError::Radarr(kind)
}

fn check_radarr_status(status: reqwest::StatusCode) -> Result<(), MediaRequestsError> {
    if status.is_success() {
        return Ok(());
    }
    let error = match status {
        reqwest::StatusCode::UNAUTHORIZED => RadarrError::Unauthorized,
        reqwest::StatusCode::FORBIDDEN => RadarrError::Forbidden,
        other => RadarrError::HttpStatus(other.as_u16()),
    };
    Err(MediaRequestsError::Radarr(error))
}

/// Minimal Seerr HTTP client owned by the worker.
///
/// The API crate currently ships Seerr configuration, DTOs, and bounded
/// decoding only. This client adds the few calls the screen needs, with the
/// same header-only key handling as `RadarrClient` and `SonarrClient`. It
/// belongs in the API crate once that crate grows its HTTP slice.
#[derive(Clone)]
struct SeerrClient {
    http: reqwest::Client,
    config: SeerrConfig,
}

impl fmt::Debug for SeerrClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SeerrClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SeerrClient {
    fn new(config: SeerrConfig) -> Result<Self, SeerrClientError> {
        config
            .validate_transport()
            .map_err(SeerrClientError::from)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // A system or environment proxy could receive the API key.
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| SeerrClientError::ClientInitialization)?;
        Ok(Self { http, config })
    }

    fn endpoint(&self, segments: &[&str]) -> Result<reqwest::Url, SeerrClientError> {
        let mut url = self.config.base_url().clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| SeerrClientError::InvalidConfiguration)?;
            path.pop_if_empty();
            path.extend(segments.iter().copied());
        }
        Ok(url)
    }

    async fn search(
        &self,
        query: &str,
        page: u32,
    ) -> Result<SeerrSearchResponse, SeerrClientError> {
        let mut url = self.endpoint(&["api", "v1", "search"])?;
        let page = page.to_string();
        url.query_pairs_mut()
            .append_pair("query", query)
            .append_pair("page", &page);
        self.send(self.http.get(url)).await
    }

    async fn discover(
        &self,
        feed: SeerrDiscoverFeed,
        page: u32,
    ) -> Result<SeerrSearchResponse, SeerrClientError> {
        let segments: Vec<&str> = feed
            .api_path()
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let mut url = self.endpoint(&segments)?;
        let page = page.max(1).to_string();
        url.query_pairs_mut().append_pair("page", &page);
        self.send(self.http.get(url)).await
    }

    async fn create_request(
        &self,
        payload: &SeerrRequestPayload,
    ) -> Result<SeerrRequestResponse, SeerrClientError> {
        let url = self.endpoint(&["api", "v1", "request"])?;
        let response = self
            .http
            .post(url)
            .json(payload)
            .header(SEERR_API_KEY_HEADER, self.config.api_key())
            .send()
            .await
            .map_err(seerr_send_error)?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SeerrClientError::Unauthorized);
        }
        if !status.is_success() {
            return Err(SeerrClientError::HttpStatus(status.as_u16()));
        }
        let body = read_seerr_body(response).await?;
        if body.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(SeerrRequestResponse::default());
        }
        decode_seerr(body.as_slice()).map_err(SeerrClientError::from)
    }

    async fn requests(&self) -> Result<Vec<SeerrRequestResponse>, SeerrClientError> {
        const PAGE_SIZE: usize = 20;
        const MAX_PAGES: u32 = 10;
        const MAX_REQUESTS: usize = 200;

        let mut all = Vec::new();
        let mut page_number: u32 = 1;
        loop {
            let mut url = self.endpoint(&["api", "v1", "request"])?;
            let skip = all.len();
            url.query_pairs_mut()
                .append_pair("take", &PAGE_SIZE.to_string())
                .append_pair("skip", &skip.to_string());
            let page: SeerrRequestPage = self.send(self.http.get(url)).await?;
            let total_pages = page.page_info.pages;
            let got_any = !page.results.is_empty();
            for item in page.results {
                if all.len() >= MAX_REQUESTS {
                    self.enrich_requests(&mut all).await;
                    return Ok(all);
                }
                all.push(item);
            }
            if !got_any || page_number >= MAX_PAGES || page_number >= total_pages {
                break;
            }
            page_number = page_number.saturating_add(1);
        }
        self.enrich_requests(&mut all).await;
        Ok(all)
    }

    async fn enrich_requests(&self, requests: &mut [SeerrRequestResponse]) {
        use std::collections::{HashMap, HashSet};

        const MAX_ENRICHED_REQUESTS: usize = 30;
        const ENRICH_BATCH_SIZE: usize = 6;

        let mut seen = HashSet::new();
        let mut lookups = Vec::new();
        for request in requests.iter().take(MAX_ENRICHED_REQUESTS) {
            if request
                .title
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
            {
                continue;
            }
            let Some(kind) = request.media_kind() else {
                continue;
            };
            let normalized_kind = match kind {
                "movie" => "movie",
                "tv" => "tv",
                _ => continue,
            };
            let Some(tmdb_id) = request.media.as_ref().and_then(|m| m.tmdb_id) else {
                continue;
            };
            if tmdb_id <= 0 {
                continue;
            }
            let key = (normalized_kind, tmdb_id);
            if seen.insert(key) {
                lookups.push(key);
            }
        }
        if lookups.is_empty() {
            return;
        }

        let mut details: HashMap<(&'static str, i64), SeerrMediaDetail> = HashMap::new();
        for chunk in lookups.chunks(ENRICH_BATCH_SIZE) {
            let mut set = tokio::task::JoinSet::new();
            for &(kind, tmdb_id) in chunk {
                let http = self.http.clone();
                let api_key = Zeroizing::new(self.config.api_key().to_owned());
                let url = match self.endpoint(&["api", "v1", kind, &tmdb_id.to_string()]) {
                    Ok(url) => url,
                    Err(_) => continue,
                };
                set.spawn(async move {
                    let response = http
                        .get(url)
                        .header(SEERR_API_KEY_HEADER, api_key.as_str())
                        .send()
                        .await
                        .ok()?;
                    if !response.status().is_success() {
                        return None;
                    }
                    let body = read_seerr_body(response).await.ok()?;
                    let detail: SeerrMediaDetail = decode_seerr(body.as_slice()).ok()?;
                    Some((kind, tmdb_id, detail))
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok(Some((kind, tmdb_id, detail))) = joined {
                    details.insert((kind, tmdb_id), detail);
                }
            }
        }

        for request in requests.iter_mut().take(MAX_ENRICHED_REQUESTS) {
            let Some(kind) = request.media_kind() else {
                continue;
            };
            let normalized_kind = match kind {
                "movie" => "movie",
                "tv" => "tv",
                _ => continue,
            };
            let Some(tmdb_id) = request.media.as_ref().and_then(|m| m.tmdb_id) else {
                continue;
            };
            let Some(detail) = details.get(&(normalized_kind, tmdb_id)) else {
                continue;
            };
            if request.title.is_none() {
                request.title = detail.display_title().map(str::to_owned);
            }
            if request.year.is_none() {
                request.year = detail.year().map(str::to_owned);
            }
            if request.poster_path.is_none() {
                request.poster_path = detail.poster_path.clone();
            }
            if request.backdrop_path.is_none() {
                request.backdrop_path = detail.backdrop_path.clone();
            }
            if request.overview.is_none() {
                request.overview = detail.overview.clone();
            }
        }
    }

    async fn send<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, SeerrClientError> {
        let response = request
            .header(SEERR_API_KEY_HEADER, self.config.api_key())
            .send()
            .await
            .map_err(seerr_send_error)?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SeerrClientError::Unauthorized);
        }
        if !status.is_success() {
            return Err(SeerrClientError::HttpStatus(status.as_u16()));
        }
        decode_seerr_response(response).await
    }
}

/// Seerr's request list envelope. Unknown fields are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SeerrRequestPage {
    page_info: SeerrPageInfo,
    results: Vec<SeerrRequestResponse>,
}

/// Seerr's pagination summary. Defaults to one page when omitted.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SeerrPageInfo {
    pages: u32,
}

async fn read_seerr_body(
    mut response: reqwest::Response,
) -> Result<Zeroizing<Vec<u8>>, SeerrClientError> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_SEERR_RESPONSE_BYTES as u64)
    {
        return Err(SeerrClientError::ResponseTooLarge);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(seerr_send_error)? {
        if chunk.len() > MAX_SEERR_RESPONSE_BYTES.saturating_sub(body.len()) {
            return Err(SeerrClientError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn decode_seerr_response<T: DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, SeerrClientError> {
    let body = read_seerr_body(response).await?;
    decode_seerr(body.as_slice()).map_err(SeerrClientError::from)
}

fn seerr_send_error(error: reqwest::Error) -> SeerrClientError {
    if error.is_timeout() {
        SeerrClientError::Timeout
    } else if error.is_connect() {
        SeerrClientError::Unreachable
    } else {
        SeerrClientError::Transport
    }
}

/// Seerr failures that carry no URL, key, or response text.
#[derive(Debug)]
pub(crate) enum SeerrClientError {
    InvalidConfiguration,
    InsecureRemoteTransport,
    ClientInitialization,
    Transport,
    Unreachable,
    Timeout,
    Unauthorized,
    HttpStatus(u16),
    InvalidResponse,
    ResponseTooLarge,
}

impl fmt::Display for SeerrClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration => formatter.write_str("invalid Seerr client configuration"),
            Self::InsecureRemoteTransport => formatter
                .write_str("unencrypted HTTP to a remote Seerr server requires explicit opt-in"),
            Self::ClientInitialization => {
                formatter.write_str("could not initialize the Seerr HTTP client")
            }
            Self::Transport => formatter.write_str("Seerr request failed"),
            Self::Unreachable => formatter.write_str("could not connect to Seerr"),
            Self::Timeout => formatter.write_str("Seerr request timed out"),
            Self::Unauthorized => formatter.write_str("Seerr rejected the API key (HTTP 401)"),
            Self::HttpStatus(403) => {
                formatter.write_str("Seerr denied the request (check permissions)")
            }
            Self::HttpStatus(409) => formatter.write_str("Already requested in Seerr"),
            Self::HttpStatus(status) => write!(formatter, "Seerr returned HTTP {status}"),
            Self::InvalidResponse => formatter.write_str("Seerr returned an invalid response"),
            Self::ResponseTooLarge => {
                formatter.write_str("Seerr response exceeded the client size limit")
            }
        }
    }
}

impl From<SeerrError> for SeerrClientError {
    fn from(error: SeerrError) -> Self {
        match error {
            SeerrError::InvalidConfiguration => Self::InvalidConfiguration,
            SeerrError::InsecureRemoteTransport => Self::InsecureRemoteTransport,
            SeerrError::InvalidResponse => Self::InvalidResponse,
            SeerrError::ResponseTooLarge => Self::ResponseTooLarge,
        }
    }
}

/// Maximum bytes accepted for a single external poster/backdrop image (6 MiB).
pub(crate) const MAX_EXTERNAL_ARTWORK_BYTES: usize = 6 * 1024 * 1024;
/// Maximum redirect hops followed when fetching external artwork.
const MAX_EXTERNAL_ARTWORK_REDIRECTS: usize = 3;

/// Rewrite oversized TMDB `original` URLs to right-sized thumbnails before fetch.
pub(crate) fn optimize_external_artwork_url(raw_url: &str, is_backdrop: bool) -> String {
    let trimmed = raw_url.trim();
    const TMDB_ORIGINAL_PREFIX: &str = "https://image.tmdb.org/t/p/original/";
    if let Some(rest) = trimmed.strip_prefix(TMDB_ORIGINAL_PREFIX) {
        let size = if is_backdrop { "w1280" } else { "w500" };
        return format!("https://image.tmdb.org/t/p/{size}/{rest}");
    }
    trimmed.to_owned()
}

fn is_allowed_artwork_redirect(
    previous_https: bool,
    next_url: &reqwest::Url,
    hop_count: usize,
) -> bool {
    if hop_count > MAX_EXTERNAL_ARTWORK_REDIRECTS {
        return false;
    }
    if previous_https && next_url.scheme() != "https" {
        return false;
    }
    validate_external_artwork_url(next_url.as_str()).is_ok()
}

/// Validate an external artwork URL before fetching it: absolute `https://`
/// (or loopback/local `http://` for local Radarr/Sonarr media covers and tests),
/// with no userinfo or credentials.
pub(crate) fn validate_external_artwork_url(raw: &str) -> Result<reqwest::Url, ()> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| ())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(());
    }
    let host = url.host_str().ok_or(())?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_local_artwork_host(host) => Ok(url),
        _ => Err(()),
    }
}

fn is_local_artwork_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1" {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        };
    }
    false
}

fn build_artwork_client() -> Result<reqwest::Client, ()> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        let previous_https = attempt
            .previous()
            .iter()
            .any(|prev| prev.scheme() == "https");
        if is_allowed_artwork_redirect(previous_https, attempt.url(), attempt.previous().len()) {
            attempt.follow()
        } else {
            attempt.error("unsafe external artwork redirect refused")
        }
    });
    reqwest::Client::builder()
        .redirect(redirect)
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| ())
}

impl MediaRequestsServices {
    fn artwork_client(&self) -> Result<&reqwest::Client, ()> {
        if let Some(client) = self.artwork.get() {
            return Ok(client);
        }
        let client = build_artwork_client()?;
        Ok(self.artwork.get_or_init(|| client))
    }

    /// Download a bounded image without service credentials or HTTPS downgrades.
    pub(crate) async fn fetch_external_artwork_sized(
        &self,
        raw_url: &str,
        is_backdrop: bool,
    ) -> Result<Vec<u8>, ()> {
        let optimized = optimize_external_artwork_url(raw_url, is_backdrop);
        let url = validate_external_artwork_url(&optimized)?;
        let client = self.artwork_client()?;
        let response = client.get(url).send().await.map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        let bytes = super::body::read_bounded(response, MAX_EXTERNAL_ARTWORK_BYTES)
            .await
            .map_err(|_| ())?;
        if bytes.is_empty() {
            return Err(());
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::media_requests::{
        MediaRequestsAction, MediaRequestsState, QueueSource, ServiceConfig,
    };
    use jellyfin_api::seerr::{SeerrMediaInfo, SeerrMediaStatus};
    use jellyfin_api::sonarr::{SonarrQueueItem, SonarrSeason};

    const SECRET: &str = "super-secret-api-key";
    const SEERR_URL: &str = "http://127.0.0.1:5055";

    fn configured(seerr: bool, radarr: bool, sonarr: bool) -> ConfiguredServices {
        ConfiguredServices::new(seerr, radarr, sonarr)
    }

    fn access() -> ServiceAccess {
        ServiceAccess {
            base_url: SEERR_URL.to_owned(),
            api_key: Zeroizing::new(SECRET.to_owned()),
            allow_insecure_remote_http: false,
        }
    }

    #[test]
    fn unconfigured_service_returns_a_safe_error() {
        let error = dispatch(
            1,
            MediaRequestsAction::RequestMovie { media_id: 550 },
            ConfiguredServices::default(),
        )
        .expect_err("Seerr is not configured");
        assert_eq!(error.to_string(), "Seerr is not configured.");
        let text = format!("{error} {error:?}");
        assert!(!text.contains("127.0.0.1"));
        assert!(!text.contains(SECRET));
        assert!(!text.contains("api_key"));

        let queue = dispatch(
            2,
            MediaRequestsAction::RefreshQueue,
            ConfiguredServices::default(),
        )
        .expect_err("no queue service");
        assert_eq!(queue.to_string(), "Radarr and Sonarr are not configured.");
    }

    #[test]
    fn every_action_maps_to_one_typed_command() {
        let all = configured(true, true, true);
        let cases = [
            (
                MediaRequestsAction::RequestMovie { media_id: 550 },
                MediaRequestsCommand::RequestMovie {
                    request_id: 7,
                    media_id: 550,
                },
            ),
            (
                MediaRequestsAction::RequestSeries {
                    media_id: 1399,
                    seasons: vec![1, 2],
                },
                MediaRequestsCommand::RequestSeries {
                    request_id: 7,
                    media_id: 1399,
                    seasons: vec![1, 2],
                },
            ),
            (
                MediaRequestsAction::ToggleMovieMonitored {
                    movie_id: 3,
                    monitored: true,
                },
                MediaRequestsCommand::ToggleMovieMonitored {
                    request_id: 7,
                    movie_id: 3,
                    monitored: true,
                },
            ),
            (
                MediaRequestsAction::SearchMovie { movie_id: 3 },
                MediaRequestsCommand::SearchMovie {
                    request_id: 7,
                    movie_id: 3,
                },
            ),
            (
                MediaRequestsAction::ToggleSeriesMonitored {
                    series_id: 4,
                    monitored: false,
                },
                MediaRequestsCommand::ToggleSeriesMonitored {
                    request_id: 7,
                    series_id: 4,
                    monitored: false,
                },
            ),
            (
                MediaRequestsAction::ToggleSeasonMonitored {
                    series_id: 4,
                    season_number: 2,
                    monitored: true,
                },
                MediaRequestsCommand::ToggleSeasonMonitored {
                    request_id: 7,
                    series_id: 4,
                    season_number: 2,
                    monitored: true,
                },
            ),
            (
                MediaRequestsAction::SearchSeason {
                    series_id: 4,
                    season_number: 2,
                },
                MediaRequestsCommand::SearchSeason {
                    request_id: 7,
                    series_id: 4,
                    season_number: 2,
                },
            ),
            (
                MediaRequestsAction::RefreshQueue,
                MediaRequestsCommand::LoadQueue { request_id: 7 },
            ),
        ];
        assert_eq!(cases.len(), 8);
        for (action, expected) in cases {
            assert_eq!(
                dispatch(7, action, all).expect("all services configured"),
                expected
            );
        }
    }

    #[test]
    fn tab_loads_validate_the_service_and_auto_load_discover_feed() {
        let none = ConfiguredServices::default();
        assert_eq!(
            load_for_tab(
                1,
                RequestsTab::Movies,
                None,
                SeerrDiscoverFeed::Trending,
                1,
                None,
                none
            )
            .expect_err("Radarr missing")
            .to_string(),
            "Radarr is not configured."
        );
        assert_eq!(
            load_for_tab(
                2,
                RequestsTab::Queue,
                None,
                SeerrDiscoverFeed::Trending,
                1,
                None,
                none
            )
            .expect_err("queue missing")
            .to_string(),
            "Radarr and Sonarr are not configured."
        );
        assert_eq!(
            load_for_tab(
                3,
                RequestsTab::Discover,
                None,
                SeerrDiscoverFeed::PopularMovies,
                2,
                None,
                configured(true, false, false)
            )
            .expect("configured"),
            Some(MediaRequestsCommand::LoadDiscoverFeed {
                request_id: 3,
                feed: SeerrDiscoverFeed::PopularMovies,
                page: 2,
            })
        );
        let search = SeerrSearchRequest {
            query: "Dune".to_owned(),
            page: 1,
        };
        assert_eq!(
            load_for_tab(
                4,
                RequestsTab::Discover,
                Some(search.clone()),
                SeerrDiscoverFeed::Trending,
                1,
                None,
                configured(true, false, false)
            )
            .expect("configured"),
            Some(MediaRequestsCommand::LoadDiscover {
                request_id: 4,
                search,
            })
        );
    }

    #[test]
    fn calendar_request_uses_the_selected_month_and_crosses_year_end() {
        let command = load_for_tab(
            7,
            RequestsTab::Calendar,
            None,
            SeerrDiscoverFeed::Trending,
            1,
            Some((2026, 12)),
            configured(false, true, false),
        );
        assert_eq!(
            command.expect("configured calendar"),
            Some(MediaRequestsCommand::LoadCalendar {
                request_id: 7,
                month: (2026, 12)
            })
        );
        assert_eq!(
            calendar_window_iso((2026, 12)),
            ("2026-12-01".to_owned(), "2027-01-01".to_owned())
        );
        let midnight = chrono::DateTime::parse_from_rfc3339("1970-01-01T00:00:00Z").unwrap();
        assert_eq!(calendar_month(midnight), (1970, 1));
        let west = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        assert_eq!(calendar_month(midnight.with_timezone(&west)), (1969, 12));
    }

    #[test]
    fn artwork_pool_is_reused_until_services_change() {
        let mut services = MediaRequestsServices::default();
        assert!(services.artwork.get().is_none());
        let first = services.artwork_client().unwrap();
        assert!(std::ptr::eq(first, services.artwork_client().unwrap()));
        services.configure(MediaRequestsConfig::default());
        assert!(services.artwork.get().is_none());
    }

    #[test]
    fn external_artwork_url_validation_blocks_remote_http_and_userinfo() {
        assert!(validate_external_artwork_url("https://image.tmdb.org/t/p/w500/abc.jpg").is_ok());
        assert!(
            validate_external_artwork_url("http://127.0.0.1:7878/MediaCover/1/poster.jpg").is_ok()
        );
        assert!(validate_external_artwork_url("http://192.0.2.10:7878/poster.jpg").is_err());
        assert!(validate_external_artwork_url("https://user:pass@image.tmdb.org/a.jpg").is_err());
        assert!(validate_external_artwork_url("file:///etc/passwd").is_err());
    }

    fn seerr_hit(id: i64) -> SeerrSearchResult {
        SeerrSearchResult {
            id,
            media_type: Some("movie".to_owned()),
            title: Some("Example".to_owned()),
            media_info: Some(SeerrMediaInfo {
                id,
                status: SeerrMediaStatus::Unknown,
                ..SeerrMediaInfo::default()
            }),
            ..SeerrSearchResult::default()
        }
    }

    #[test]
    fn load_events_update_discover_movies_series_and_queue() {
        let mut state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));

        state.begin_load(RequestsTab::Discover);
        assert_eq!(
            apply_event(
                &mut state,
                MediaRequestsEvent::DiscoverLoaded {
                    request_id: 1,
                    results: vec![seerr_hit(550)],
                }
            ),
            None
        );
        assert_eq!(state.discover().rows().len(), 1);

        state.begin_load(RequestsTab::Movies);
        assert_eq!(
            apply_event(
                &mut state,
                MediaRequestsEvent::MoviesLoaded {
                    request_id: 2,
                    movies: vec![RadarrMovie {
                        id: 7,
                        title: "The Matrix".to_owned(),
                        ..RadarrMovie::default()
                    }],
                }
            ),
            None
        );
        assert_eq!(state.visible_movies().len(), 1);

        state.begin_load(RequestsTab::Series);
        assert_eq!(
            apply_event(
                &mut state,
                MediaRequestsEvent::SeriesLoaded {
                    request_id: 3,
                    series: vec![SonarrSeries {
                        id: 4,
                        title: "Example".to_owned(),
                        seasons: vec![SonarrSeason::default()],
                        ..SonarrSeries::default()
                    }],
                }
            ),
            None
        );
        let shows = state.series_rows();
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].id, 4);
        assert_eq!(shows[0].seasons.len(), 1);

        state.begin_load(RequestsTab::Queue);
        assert_eq!(
            apply_event(
                &mut state,
                MediaRequestsEvent::QueueLoaded {
                    request_id: 4,
                    queue: QueueSnapshot {
                        radarr: vec![RadarrQueueItem {
                            id: 1,
                            title: "Movie".to_owned(),
                            size: 100.0,
                            size_left: 25.0,
                            ..RadarrQueueItem::default()
                        }],
                        sonarr: vec![SonarrQueueItem {
                            id: 2,
                            title: "Show".to_owned(),
                            size: 100,
                            size_left: 50,
                            ..SonarrQueueItem::default()
                        }],
                        ..QueueSnapshot::default()
                    },
                }
            ),
            None
        );
        assert_eq!(state.queue_rows().len(), 2);
    }

    #[test]
    fn failure_event_marks_the_tab_and_returns_safe_text() {
        let mut state = MediaRequestsState::default();
        state.begin_load(RequestsTab::Movies);
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::Failed {
                request_id: 5,
                tab: Some(RequestsTab::Movies),
                error: MediaRequestsError::NotConfigured(MediaRequestsService::Radarr),
            },
        );
        assert_eq!(notice.as_deref(), Some("Radarr is not configured."));
        assert!(state.movies().is_failed());
    }

    #[test]
    fn action_event_reports_the_outcome() {
        let mut state = MediaRequestsState::default();
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::ActionFinished {
                request_id: 6,
                action: MediaRequestsAction::SearchMovie { movie_id: 3 },
            },
        );
        assert_eq!(notice.as_deref(), Some("Search started."));
    }

    #[test]
    fn service_access_and_config_debug_redact_the_api_key() {
        let access = access();
        let debug = format!("{access:?}");
        assert!(!debug.contains(SECRET));
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(SEERR_URL));

        let config = MediaRequestsConfig {
            seerr: Some(access),
            ..MediaRequestsConfig::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains(SECRET));
        assert!(!debug.contains(SEERR_URL));
    }

    #[test]
    fn app_routes_a_redacted_requests_page_through_the_worker() {
        use crate::app::KattriApp;
        use crate::worker::WorkerCommand;

        let mut app = KattriApp::new_for_test(egui::Context::default());
        app.configure_media_requests(MediaRequestsConfig {
            seerr: Some(access()),
            ..MediaRequestsConfig::default()
        });

        let debug = format!("{:?}", app.requests);
        assert!(!debug.contains(SECRET));
        assert!(!debug.contains(SEERR_URL));

        let commands = app
            .worker
            .as_ref()
            .expect("inert test worker")
            .take_commands_for_test();
        assert!(matches!(
            commands.last(),
            Some(WorkerCommand::ConfigureMediaRequests { .. })
        ));
    }

    #[test]
    fn replies_report_the_tab_they_replace_and_mutations_report_none() {
        assert_eq!(
            MediaRequestsEvent::MoviesLoaded {
                request_id: 1,
                movies: Vec::new(),
            }
            .tab(),
            Some(RequestsTab::Movies)
        );
        assert_eq!(
            MediaRequestsEvent::Failed {
                request_id: 2,
                tab: Some(RequestsTab::Queue),
                error: MediaRequestsError::QueueNotConfigured,
            }
            .tab(),
            Some(RequestsTab::Queue)
        );
        assert_eq!(
            MediaRequestsEvent::ActionFinished {
                request_id: 3,
                action: MediaRequestsAction::RefreshQueue,
            }
            .tab(),
            None
        );
    }

    fn sonarr_queue_item(id: i64, title: &str) -> SonarrQueueItem {
        SonarrQueueItem {
            id,
            title: title.to_owned(),
            size: 100,
            size_left: 50,
            ..SonarrQueueItem::default()
        }
    }

    fn radarr_queue_item(id: i64, title: &str) -> RadarrQueueItem {
        RadarrQueueItem {
            id,
            title: title.to_owned(),
            size: 100.0,
            size_left: 50.0,
            ..RadarrQueueItem::default()
        }
    }

    /// A state on the Queue tab with a read in flight, as after `LoadQueue`.
    fn queue_in_flight() -> MediaRequestsState {
        let mut state = MediaRequestsState::with_services(ServiceConfig::new(false, true, true));
        state.begin_load(RequestsTab::Queue);
        state
    }

    #[test]
    fn radarr_failure_keeps_sonarr_rows_and_shows_a_failure() {
        let snapshot = merge_queue(
            Some(Err(MediaRequestsError::Radarr(RadarrError::Timeout))),
            Some(Ok(vec![sonarr_queue_item(2, "Show")])),
        );
        assert_eq!(
            snapshot.radarr_status,
            QueueStatus::failed("Radarr request timed out")
        );
        assert!(snapshot.sonarr_status.is_loaded());
        assert_eq!(snapshot.sonarr.len(), 1);

        let mut state = queue_in_flight();
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::QueueLoaded {
                request_id: 1,
                queue: snapshot,
            },
        );
        assert_eq!(notice.as_deref(), Some("Radarr request timed out."));
        assert_eq!(state.queue_rows().len(), 1, "Sonarr's row survives");
        assert_eq!(state.queue_rows()[0].source, QueueSource::Sonarr);
        let loaded = state.queue().loaded().expect("the partial queue loads");
        assert!(loaded.radarr_status.is_failed());
        assert!(!loaded.every_attempt_failed());
    }

    #[test]
    fn sonarr_failure_keeps_radarr_rows_and_shows_a_failure() {
        let snapshot = merge_queue(
            Some(Ok(vec![radarr_queue_item(1, "Movie")])),
            Some(Err(MediaRequestsError::Sonarr(SonarrError::Unreachable))),
        );
        assert!(snapshot.radarr_status.is_loaded());
        assert_eq!(
            snapshot.sonarr_status,
            QueueStatus::failed("could not connect to Sonarr")
        );

        let mut state = queue_in_flight();
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::QueueLoaded {
                request_id: 2,
                queue: snapshot,
            },
        );
        assert_eq!(notice.as_deref(), Some("could not connect to Sonarr."));
        assert_eq!(state.queue_rows().len(), 1, "Radarr's row survives");
        assert_eq!(state.queue_rows()[0].source, QueueSource::Radarr);
        let loaded = state.queue().loaded().expect("the partial queue loads");
        assert!(loaded.sonarr_status.is_failed());
        assert!(!loaded.every_attempt_failed());
    }

    #[test]
    fn two_empty_successes_are_an_empty_queue_without_errors() {
        let snapshot = merge_queue(Some(Ok(Vec::new())), Some(Ok(Vec::new())));
        assert!(!snapshot.has_failures());
        assert!(!snapshot.every_attempt_failed());
        assert!(snapshot.failure_notice().is_none());

        let mut state = queue_in_flight();
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::QueueLoaded {
                request_id: 3,
                queue: snapshot,
            },
        );
        assert_eq!(notice, None);
        assert!(state.queue_rows().is_empty());
        let loaded = state.queue().loaded().expect("the empty queue loads");
        assert!(loaded.is_empty());
        assert!(loaded.radarr_status.is_loaded());
        assert!(loaded.sonarr_status.is_loaded());
    }

    #[test]
    fn both_services_failing_is_a_clear_error_state() {
        let snapshot = merge_queue(
            Some(Err(MediaRequestsError::Radarr(RadarrError::Unreachable))),
            Some(Err(MediaRequestsError::Sonarr(SonarrError::Timeout))),
        );
        assert!(snapshot.every_attempt_failed());
        assert_eq!(snapshot.failed_sources().len(), 2);

        let mut state = queue_in_flight();
        let notice = apply_event(
            &mut state,
            MediaRequestsEvent::QueueLoaded {
                request_id: 4,
                queue: snapshot,
            },
        );
        assert_eq!(
            notice.as_deref(),
            Some("could not connect to Radarr; Sonarr request timed out.")
        );
        assert!(state.queue_rows().is_empty());
        let loaded = state.queue().loaded().expect("the failed queue loads");
        assert!(loaded.radarr_status.is_failed());
        assert!(loaded.sonarr_status.is_failed());
        assert!(loaded.every_attempt_failed());
    }

    #[test]
    fn queue_failure_text_stays_redacted() {
        let snapshot = merge_queue(
            Some(Err(MediaRequestsError::Radarr(RadarrError::HttpStatus(
                500,
            )))),
            Some(Err(MediaRequestsError::Sonarr(SonarrError::Unreachable))),
        );
        let text = format!(
            "{} {} {:?} {:?}",
            snapshot.failure_notice().unwrap_or_default(),
            snapshot.indicator(QueueSource::Radarr).unwrap_or_default(),
            snapshot.radarr_status,
            snapshot.sonarr_status
        );
        for forbidden in [SEERR_URL, SECRET, "api_key", "://", "Authorization"] {
            assert!(!text.contains(forbidden), "{forbidden} leaked: {text}");
        }
    }

    #[test]
    fn optimize_external_artwork_url_rewrites_tmdb_original_only() {
        assert_eq!(
            optimize_external_artwork_url("https://image.tmdb.org/t/p/original/abc.jpg", false),
            "https://image.tmdb.org/t/p/w500/abc.jpg"
        );
        assert_eq!(
            optimize_external_artwork_url("https://image.tmdb.org/t/p/original/bg.jpg", true),
            "https://image.tmdb.org/t/p/w1280/bg.jpg"
        );
        assert_eq!(
            optimize_external_artwork_url("https://artworks.thetvdb.com/banners/v4/1.jpg", false),
            "https://artworks.thetvdb.com/banners/v4/1.jpg"
        );
    }

    #[test]
    fn artwork_redirect_policy_bounds_hops_and_blocks_downgrades() {
        let https_next = reqwest::Url::parse("https://cdn.example.org/p.jpg").expect("url");
        let http_local = reqwest::Url::parse("http://127.0.0.1:7878/p.jpg").expect("url");
        let http_public = reqwest::Url::parse("http://example.org/p.jpg").expect("url");
        let userinfo = reqwest::Url::parse("https://user:pw@cdn.example.org/p.jpg").expect("url");

        assert!(is_allowed_artwork_redirect(true, &https_next, 1));
        assert!(is_allowed_artwork_redirect(true, &https_next, 3));
        assert!(!is_allowed_artwork_redirect(true, &https_next, 4));
        assert!(!is_allowed_artwork_redirect(true, &http_local, 1));
        assert!(is_allowed_artwork_redirect(false, &http_local, 1));
        assert!(!is_allowed_artwork_redirect(false, &http_public, 1));
        assert!(!is_allowed_artwork_redirect(true, &userinfo, 1));
    }

    #[test]
    fn seerr_http_errors_use_actionable_messages() {
        assert_eq!(
            SeerrClientError::HttpStatus(409).to_string(),
            "Already requested in Seerr"
        );
        assert_eq!(
            SeerrClientError::HttpStatus(403).to_string(),
            "Seerr denied the request (check permissions)"
        );
        assert_eq!(
            SeerrClientError::HttpStatus(502).to_string(),
            "Seerr returned HTTP 502"
        );
    }

    #[tokio::test]
    async fn movie_badges_do_not_wait_for_or_query_sonarr() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let radarr = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sonarr = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = |listener: &TcpListener| ServiceAccess {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            ..access()
        };
        let services = MediaRequestsServices {
            radarr: Some(service(&radarr).radarr_client().unwrap()),
            sonarr: Some(service(&sonarr).sonarr_client().unwrap()),
            ..Default::default()
        };
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = radarr.accept().await.unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut request = String::new();
                reader.read_line(&mut request).await.unwrap();
                let body = if request.starts_with("GET /api/v3/movie ") {
                    r#"[{"id":7,"tmdbId":123,"title":"Fixture"}]"#
                } else {
                    assert!(request.starts_with("GET /api/v3/queue "));
                    r#"{"records":[{"movieId":7,"status":"downloading","size":100,"sizeleft":25}]}"#
                };
                let mut header = String::new();
                while reader.read_line(&mut header).await.unwrap() > 0 && header != "\r\n" {
                    header.clear();
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let request = serde_json::from_str(
            r#"{"id":1,"type":"movie","status":2,"media":{"id":4,"tmdbId":123,"status":3}}"#,
        )
        .unwrap();
        let rows = tokio::select! {
            _ = sonarr.accept() => panic!("movie-only refresh contacted Sonarr"),
            rows = request_insights(&services, std::slice::from_ref(&request)) => rows,
        };
        assert_eq!(rows[0].as_ref().unwrap().badge_text(), "Downloading 75%");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn seerr_requests_enrich_titles_and_tolerate_missing_details() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.starts_with("GET /api/v1/request") {
                    (
                        "200 OK",
                        r#"{"pageInfo":{"pages":1},"results":[
                            {"id":10,"status":2,"type":"movie","requestedBy":{"displayName":"krishi"},"media":{"id":1,"tmdbId":101,"status":3}},
                            {"id":11,"status":3,"type":"tv","requestedBy":{"username":"alex"},"media":{"id":2,"tmdbId":202,"status":3}}
                        ]}"#,
                    )
                } else if first_line.starts_with("GET /api/v1/movie/101") {
                    (
                        "200 OK",
                        r#"{"title":"Arrival","releaseDate":"2016-11-11","posterPath":"/arrival.jpg","overview":"First contact."}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"message":"not found"}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let cfg = SeerrConfig::new(&format!("http://{addr}"), SECRET).expect("config");
        let client = SeerrClient::new(cfg).expect("client");
        let rows = client.requests().await.expect("requests");
        server.abort();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title.as_deref(), Some("Arrival"));
        assert_eq!(rows[0].year.as_deref(), Some("2016"));
        assert_eq!(
            rows[0].poster_url().as_deref(),
            Some("https://image.tmdb.org/t/p/w500/arrival.jpg")
        );
        assert_eq!(rows[0].overview.as_deref(), Some("First contact."));
        assert_eq!(rows[1].id, 11);
        assert_eq!(rows[1].title, None);
    }
}
