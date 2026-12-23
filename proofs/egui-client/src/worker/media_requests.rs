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
    MoviesSearchCommand, RadarrClient, RadarrConfig, RadarrError, RadarrMovie, RadarrQueueItem,
    ToggleMonitoredRequest,
};
use jellyfin_api::seerr::{
    MAX_SEERR_RESPONSE_BYTES, SeerrConfig, SeerrError, SeerrRequestPayload, SeerrRequestResponse,
    SeerrSearchResponse, SeerrSearchResult, decode as decode_seerr,
};
use jellyfin_api::sonarr::{
    SonarrClient, SonarrCommand, SonarrConfig, SonarrError, SonarrQueueItem,
    SonarrSeasonPassRequest, SonarrSeries, SonarrSeriesEditorRequest,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use crate::ui::media_requests::{
    MediaRequestsAction, MediaRequestsState, QueueSnapshot, QueueStatus, RequestsTab,
    SeerrSearchRequest,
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
}

impl ConfiguredServices {
    pub(crate) const fn new(seerr: bool, radarr: bool, sonarr: bool) -> Self {
        Self {
            seerr,
            radarr,
            sonarr,
        }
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
        }
    }
}

/// One external service an action talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaRequestsService {
    Seerr,
    Radarr,
    Sonarr,
}

impl MediaRequestsService {
    const fn label(self) -> &'static str {
        match self {
            Self::Seerr => "Seerr",
            Self::Radarr => "Radarr",
            Self::Sonarr => "Sonarr",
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
        }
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
    LoadRequests {
        request_id: u64,
    },
    LoadMovies {
        request_id: u64,
    },
    LoadSeries {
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
}

impl MediaRequestsCommand {
    pub(crate) fn request_id(&self) -> u64 {
        match self {
            Self::LoadDiscover { request_id, .. }
            | Self::LoadRequests { request_id }
            | Self::LoadMovies { request_id }
            | Self::LoadSeries { request_id }
            | Self::LoadQueue { request_id }
            | Self::RequestMovie { request_id, .. }
            | Self::RequestSeries { request_id, .. }
            | Self::ToggleMovieMonitored { request_id, .. }
            | Self::SearchMovie { request_id, .. }
            | Self::ToggleSeriesMonitored { request_id, .. }
            | Self::ToggleSeasonMonitored { request_id, .. }
            | Self::SearchSeason { request_id, .. } => *request_id,
        }
    }

    /// Reads can share the scheduler's read lane; mutations stay on the control lane.
    pub(crate) const fn is_read(&self) -> bool {
        matches!(
            self,
            Self::LoadDiscover { .. }
                | Self::LoadRequests { .. }
                | Self::LoadMovies { .. }
                | Self::LoadSeries { .. }
                | Self::LoadQueue { .. }
        )
    }

    /// The tab a load refreshes. Mutations return `None`: they do not own list state.
    pub(crate) fn tab(&self) -> Option<RequestsTab> {
        match self {
            Self::LoadDiscover { .. } => Some(RequestsTab::Discover),
            Self::LoadRequests { .. } => Some(RequestsTab::Requests),
            Self::LoadMovies { .. } => Some(RequestsTab::Movies),
            Self::LoadSeries { .. } => Some(RequestsTab::Series),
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
    },
    MoviesLoaded {
        request_id: u64,
        movies: Vec<RadarrMovie>,
    },
    SeriesLoaded {
        request_id: u64,
        series: Vec<SonarrSeries>,
    },
    QueueLoaded {
        request_id: u64,
        queue: QueueSnapshot,
    },
    ActionFinished {
        request_id: u64,
        action: MediaRequestsAction,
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
            | Self::QueueLoaded { request_id, .. }
            | Self::ActionFinished { request_id, .. }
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
            Self::QueueLoaded { .. } => Some(RequestsTab::Queue),
            Self::ActionFinished { .. } => None,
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
        MediaRequestsEvent::RequestsLoaded { requests, .. } => {
            state.set_requests(requests);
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
        MediaRequestsEvent::QueueLoaded { queue, .. } => {
            // A partial queue stays loaded: one service's failure must not
            // hide the other service's rows. The notice names the failure.
            let notice = queue.failure_notice();
            state.set_queue(queue);
            notice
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
    };
    Ok(command)
}

/// The load a tab wants, if any. Discover waits for search text; a tab whose
/// service is missing is refused with the same safe error as an action.
pub(crate) fn load_for_tab(
    request_id: u64,
    tab: RequestsTab,
    search: Option<SeerrSearchRequest>,
    configured: ConfiguredServices,
) -> Result<Option<MediaRequestsCommand>, MediaRequestsError> {
    let command = match tab {
        RequestsTab::Discover => match search {
            Some(search) => {
                require(configured, MediaRequestsService::Seerr)?;
                Some(MediaRequestsCommand::LoadDiscover { request_id, search })
            }
            None => None,
        },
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

/// Addresses and keys for the three services. The app never keeps this.
#[derive(Debug, Default)]
pub(crate) struct MediaRequestsConfig {
    pub(crate) seerr: Option<ServiceAccess>,
    pub(crate) radarr: Option<ServiceAccess>,
    pub(crate) sonarr: Option<ServiceAccess>,
}

/// The clients owned by the API worker thread.
#[derive(Default)]
pub(crate) struct MediaRequestsServices {
    seerr: Option<SeerrClient>,
    radarr: Option<RadarrClient>,
    sonarr: Option<SonarrClient>,
}

impl MediaRequestsServices {
    /// Replace every client from `config`, returning which ones could be built.
    ///
    /// A bad address or key leaves that service unconfigured instead of
    /// reporting why: the reason could name the URL.
    pub(crate) fn configure(&mut self, config: MediaRequestsConfig) -> ConfiguredServices {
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

/// Run one command off the UI thread and turn its outcome into an event.
pub(crate) async fn execute(
    command: MediaRequestsCommand,
    services: &MediaRequestsServices,
) -> MediaRequestsEvent {
    let request_id = command.request_id();
    let tab = command.tab();
    match run(command, services).await {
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
) -> Result<MediaRequestsEvent, MediaRequestsError> {
    Ok(match command {
        MediaRequestsCommand::LoadDiscover { request_id, search } => {
            let response = services.seerr()?.search(&search.query, search.page).await?;
            MediaRequestsEvent::DiscoverLoaded {
                request_id,
                results: response.results,
            }
        }
        MediaRequestsCommand::LoadRequests { request_id } => {
            let requests = services.seerr()?.requests().await?;
            MediaRequestsEvent::RequestsLoaded {
                request_id,
                requests,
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

async fn load_queue(services: &MediaRequestsServices) -> Result<QueueSnapshot, MediaRequestsError> {
    if services.radarr.is_none() && services.sonarr.is_none() {
        return Err(MediaRequestsError::QueueNotConfigured);
    }
    // Each service is read independently: a failure marks that service and
    // keeps the other service's rows.
    let radarr = match &services.radarr {
        Some(radarr) => Some(load_radarr_queue(radarr).await),
        None => None,
    };
    let sonarr = match &services.sonarr {
        Some(sonarr) => Some(sonarr.queue().await.map_err(MediaRequestsError::from)),
        None => None,
    };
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
    let mut queue = QueueSnapshot::default();
    if let Some(result) = radarr {
        match result {
            Ok(rows) => {
                queue.radarr = rows;
                queue.radarr_status = QueueStatus::Loaded;
            }
            Err(error) => queue.radarr_status = QueueStatus::failed(error.to_string()),
        }
    }
    if let Some(result) = sonarr {
        match result {
            Ok(rows) => {
                queue.sonarr = rows;
                queue.sonarr_status = QueueStatus::Loaded;
            }
            Err(error) => queue.sonarr_status = QueueStatus::failed(error.to_string()),
        }
    }
    queue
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

    async fn create_request(
        &self,
        payload: &SeerrRequestPayload,
    ) -> Result<SeerrRequestResponse, SeerrClientError> {
        let url = self.endpoint(&["api", "v1", "request"])?;
        self.send(self.http.post(url).json(payload)).await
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
                    return Ok(all);
                }
                all.push(item);
            }
            if !got_any || page_number >= MAX_PAGES || page_number >= total_pages {
                break;
            }
            page_number = page_number.saturating_add(1);
        }
        Ok(all)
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

async fn decode_seerr_response<T: DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, SeerrClientError> {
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
    fn tab_loads_validate_the_service_and_need_search_text() {
        let none = ConfiguredServices::default();
        assert_eq!(
            load_for_tab(1, RequestsTab::Movies, None, none)
                .expect_err("Radarr missing")
                .to_string(),
            "Radarr is not configured."
        );
        assert_eq!(
            load_for_tab(2, RequestsTab::Queue, None, none)
                .expect_err("queue missing")
                .to_string(),
            "Radarr and Sonarr are not configured."
        );
        assert_eq!(
            load_for_tab(
                3,
                RequestsTab::Discover,
                None,
                configured(true, false, false)
            )
            .expect("configured"),
            None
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
                configured(true, false, false)
            )
            .expect("configured"),
            Some(MediaRequestsCommand::LoadDiscover {
                request_id: 4,
                search,
            })
        );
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
        assert_eq!(state.series_rows().len(), 2);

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
}
