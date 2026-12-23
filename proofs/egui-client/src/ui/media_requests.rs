//! Requests & Manage: one screen for Seerr requests, Radarr movies, Sonarr
//! series, and the combined download queue.
//!
//! The screen is a pure view. It performs no network or disk I/O, keeps no
//! credentials, and stores only a redacted [`ConfigIndicator`] per service: the
//! API keys stay inside the API clients. Every click becomes a
//! [`MediaRequestsAction`] for the app to hand to the API worker, so the UI
//! thread never waits on a server.

// The screen is not routed from the app yet; the view model and its tests are
// the only users until the worker wiring lands.
#![allow(dead_code)]

use egui::{RichText, Ui};
use jellyfin_api::radarr::{RadarrMovie, RadarrQueueItem};
use jellyfin_api::seerr::{SeerrMediaStatus, SeerrRequestResponse, SeerrSearchResult};
use jellyfin_api::sonarr::{SonarrQueueItem, SonarrSeason, SonarrSeasonStats, SonarrSeries};

use crate::theme::{self, Palette};

/// Most rows one tab draws in a frame.
pub(crate) const MAX_ROWS: usize = 200;
/// Longest search text kept in the field, in characters.
pub(crate) const MAX_SEARCH_CHARS: usize = 128;
/// Highest Seerr result page the field asks for.
pub(crate) const MAX_SEARCH_PAGE: u32 = 1000;
/// Longest server-provided title drawn on one row, in characters.
pub(crate) const MAX_TITLE_CHARS: usize = 160;
/// Loading label. The ellipsis is an explicit code point so an encoding
/// round-trip cannot corrupt it again.
const LOADING_TEXT: &str = "Loading\u{2026}";

/// The five pages of Requests & Manage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum RequestsTab {
    /// Seerr search: find a movie or series to request.
    #[default]
    Discover,
    /// Seerr requests already made.
    Requests,
    /// Radarr library.
    Movies,
    /// Sonarr library.
    Series,
    /// Combined Radarr and Sonarr download queue.
    Queue,
}

impl RequestsTab {
    pub(crate) const ALL: [Self; 5] = [
        Self::Discover,
        Self::Requests,
        Self::Movies,
        Self::Series,
        Self::Queue,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Discover => "Discover",
            Self::Requests => "Requests",
            Self::Movies => "Movies",
            Self::Series => "Series",
            Self::Queue => "Queue",
        }
    }

    /// Whether the services this tab reads are configured.
    pub(crate) fn available(self, services: ServiceConfig) -> bool {
        match self {
            Self::Discover | Self::Requests => services.configured(Service::Seerr),
            Self::Movies => services.configured(Service::Radarr),
            Self::Series => services.configured(Service::Sonarr),
            Self::Queue => {
                services.configured(Service::Radarr) || services.configured(Service::Sonarr)
            }
        }
    }

    /// What the empty panel says while the tab's service has no key.
    pub(crate) fn configuration_notice(self) -> &'static str {
        match self {
            Self::Discover | Self::Requests => "Seerr is not configured.",
            Self::Movies => "Radarr is not configured.",
            Self::Series => "Sonarr is not configured.",
            Self::Queue => "Radarr and Sonarr are not configured.",
        }
    }

    /// The tab after this one, wrapping at the end.
    pub(crate) fn next_in_order(self) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    /// The tab before this one, wrapping at the start.
    pub(crate) fn previous_in_order(self) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// One external service behind the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Service {
    Seerr,
    Radarr,
    Sonarr,
}

impl Service {
    pub(crate) const ALL: [Self; 3] = [Self::Seerr, Self::Radarr, Self::Sonarr];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Seerr => "Seerr",
            Self::Radarr => "Radarr",
            Self::Sonarr => "Sonarr",
        }
    }
}

/// Redacted configuration state for one service.
///
/// It records only whether an API key exists. The key itself never enters the
/// UI state, is never formatted, and is never returned by any method here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConfigIndicator {
    #[default]
    NotConfigured,
    Configured,
}

impl ConfigIndicator {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Configured => "Configured",
            Self::NotConfigured => "Not configured",
        }
    }

    pub(crate) fn is_configured(self) -> bool {
        self == Self::Configured
    }
}

impl From<bool> for ConfigIndicator {
    fn from(configured: bool) -> Self {
        if configured {
            Self::Configured
        } else {
            Self::NotConfigured
        }
    }
}

/// Which services have a key, as indicators only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ServiceConfig {
    seerr: ConfigIndicator,
    radarr: ConfigIndicator,
    sonarr: ConfigIndicator,
}

impl ServiceConfig {
    /// `true` means a key is present. The key itself is never passed here.
    pub(crate) fn new(seerr: bool, radarr: bool, sonarr: bool) -> Self {
        Self {
            seerr: seerr.into(),
            radarr: radarr.into(),
            sonarr: sonarr.into(),
        }
    }

    pub(crate) fn indicator(self, service: Service) -> ConfigIndicator {
        match service {
            Service::Seerr => self.seerr,
            Service::Radarr => self.radarr,
            Service::Sonarr => self.sonarr,
        }
    }

    pub(crate) fn configured(self, service: Service) -> bool {
        self.indicator(service).is_configured()
    }

    pub(crate) fn any(self) -> bool {
        Service::ALL
            .into_iter()
            .any(|service| self.configured(service))
    }

    /// One redacted line per service, for the header.
    pub(crate) fn summary(self) -> String {
        Service::ALL
            .into_iter()
            .map(|service| {
                let indicator = self.indicator(service).label();
                format!("{}: {indicator}", service.label())
            })
            .collect::<Vec<_>>()
            .join(" \u{00b7} ")
    }
}

/// A server-backed list and its last load outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum LoadState<T> {
    #[default]
    NotLoaded,
    Loading,
    Loaded(T),
    Failed,
}

impl<T> LoadState<T> {
    pub(crate) fn loaded(&self) -> Option<&T> {
        match self {
            Self::Loaded(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self, Self::Failed)
    }
}

impl<T> LoadState<Vec<T>> {
    /// The rows, or an empty slice while the list is not loaded.
    pub(crate) fn rows(&self) -> &[T] {
        match self {
            Self::Loaded(rows) => rows,
            _ => &[],
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows().is_empty()
    }
}

/// Search text, bounded to [`MAX_SEARCH_CHARS`] characters.
///
/// The lowercased needle is computed once when the text changes, so a frame
/// that filters a large library never lowercases the query per row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchQuery {
    text: String,
    needle: String,
}

impl SearchQuery {
    pub(crate) fn new(input: &str) -> Self {
        let text: String = input.chars().take(MAX_SEARCH_CHARS).collect();
        let needle = text.trim().to_lowercase();
        Self { text, needle }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn trimmed(&self) -> &str {
        self.text.trim()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.needle.is_empty()
    }

    /// The trimmed, lowercased query, ready for cached comparisons.
    pub(crate) fn needle(&self) -> &str {
        &self.needle
    }

    /// Case-insensitive containment; an empty query matches everything.
    pub(crate) fn matches(&self, text: &str) -> bool {
        self.needle.is_empty() || self.matches_lower(&text.to_lowercase())
    }

    /// Case-insensitive containment for text that is already lowercased.
    pub(crate) fn matches_lower(&self, text: &str) -> bool {
        self.needle.is_empty() || text.contains(self.needle.as_str())
    }
}

/// Lowercased title and overview used by the cached Discover filter.
fn discover_search_text(result: &SeerrSearchResult) -> (String, String) {
    let title = result
        .title
        .as_deref()
        .or(result.name.as_deref())
        .unwrap_or_default();
    (
        title.to_lowercase(),
        result
            .overview
            .as_deref()
            .unwrap_or_default()
            .to_lowercase(),
    )
}

/// One bounded Seerr search the worker may run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeerrSearchRequest {
    pub(crate) query: String,
    pub(crate) page: u32,
}

/// Where a download came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum QueueSource {
    Radarr,
    Sonarr,
}

impl QueueSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Radarr => "Radarr",
            Self::Sonarr => "Sonarr",
        }
    }
}

/// One download in the combined queue, already clamped and labelled.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QueueRow {
    pub(crate) source: QueueSource,
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) status: String,
    /// Always finite and inside `0.0..=1.0`.
    pub(crate) progress: f32,
    pub(crate) time_left: String,
}

impl QueueRow {
    pub(crate) fn percent(&self) -> u8 {
        progress_percent(self.progress)
    }
}

/// Clamp a server-reported fraction into `0.0..=1.0`.
///
/// Non-finite values report no progress, and inconsistent counters (remaining
/// bytes above the total, negative values) stay in range.
pub(crate) fn clamp_progress(value: f64) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, 1.0) as f32
}

/// Whole percent of a clamped fraction, in `0..=100`.
pub(crate) fn progress_percent(progress: f32) -> u8 {
    if !progress.is_finite() {
        return 0;
    }
    (f64::from(progress.clamp(0.0, 1.0)) * 100.0).round() as u8
}

/// Redacted outcome of one service's queue read.
///
/// A failed service is not an empty queue: `Loaded` with no rows means the
/// service answered and has nothing downloading, while `Failed` means the read
/// did not complete. The reason is built from the worker's typed error
/// `Display`, which never carries a URL, host, API key, header, or body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum QueueStatus {
    /// The service has no key, so its queue was not requested.
    #[default]
    NotConfigured,
    /// The service answered; its rows are in the snapshot, possibly none.
    Loaded,
    /// The service did not answer. Its rows are empty.
    Failed(String),
}

impl QueueStatus {
    /// Record a failure with an already-redacted reason.
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::Failed(reason.into())
    }

    pub(crate) fn is_loaded(&self) -> bool {
        matches!(self, Self::Loaded)
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    /// The redacted reason of a failure, if any.
    pub(crate) fn reason(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            _ => None,
        }
    }
}

/// Both download queues as received from the worker, with one status per
/// service so a failed service is not mistaken for an empty queue.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct QueueSnapshot {
    pub(crate) radarr: Vec<RadarrQueueItem>,
    pub(crate) sonarr: Vec<SonarrQueueItem>,
    pub(crate) radarr_status: QueueStatus,
    pub(crate) sonarr_status: QueueStatus,
}

impl QueueSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.radarr.is_empty() && self.sonarr.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.radarr.len() + self.sonarr.len()
    }

    pub(crate) fn status(&self, source: QueueSource) -> &QueueStatus {
        match source {
            QueueSource::Radarr => &self.radarr_status,
            QueueSource::Sonarr => &self.sonarr_status,
        }
    }

    /// Rows held for one service.
    pub(crate) fn rows(&self, source: QueueSource) -> usize {
        match source {
            QueueSource::Radarr => self.radarr.len(),
            QueueSource::Sonarr => self.sonarr.len(),
        }
    }

    /// Services whose read failed, in display order.
    pub(crate) fn failed_sources(&self) -> Vec<QueueSource> {
        [QueueSource::Radarr, QueueSource::Sonarr]
            .into_iter()
            .filter(|source| self.status(*source).is_failed())
            .collect()
    }

    pub(crate) fn has_failures(&self) -> bool {
        self.radarr_status.is_failed() || self.sonarr_status.is_failed()
    }

    /// Every attempted service failed, so the tab is in an error state rather
    /// than showing an empty queue.
    pub(crate) fn every_attempt_failed(&self) -> bool {
        let mut attempted = false;
        for status in [&self.radarr_status, &self.sonarr_status] {
            match status {
                QueueStatus::NotConfigured => {}
                QueueStatus::Loaded => return false,
                QueueStatus::Failed(_) => attempted = true,
            }
        }
        attempted
    }

    /// Short redacted notice for the header, or `None` without failures.
    pub(crate) fn failure_notice(&self) -> Option<String> {
        let reasons: Vec<&str> = [&self.radarr_status, &self.sonarr_status]
            .into_iter()
            .filter_map(QueueStatus::reason)
            .collect();
        if reasons.is_empty() {
            return None;
        }
        let text = reasons.join("; ");
        Some(if text.ends_with('.') {
            text
        } else {
            format!("{text}.")
        })
    }

    /// Redacted one-line indicator for one service, `None` when unconfigured.
    pub(crate) fn indicator(&self, source: QueueSource) -> Option<String> {
        match self.status(source) {
            QueueStatus::NotConfigured => None,
            QueueStatus::Failed(_) => Some(format!("{}: failed to load", source.label())),
            QueueStatus::Loaded => Some(match self.rows(source) {
                0 => format!("{}: queue is empty", source.label()),
                count => format!("{}: {count} downloading", source.label()),
            }),
        }
    }

    /// One list for both services: highest progress first, then source, title,
    /// and id so equal rows keep a stable order. Capped at [`MAX_ROWS`].
    pub(crate) fn combined(&self) -> Vec<QueueRow> {
        enum Origin {
            Radarr(usize),
            Sonarr(usize),
        }

        // Sort lightweight keys first: rows that the cap discards never have
        // their strings cloned, and the sort moves no owned row data.
        let mut entries: Vec<(f32, QueueSource, &str, i64, Origin)> =
            Vec::with_capacity(self.len());
        for (index, item) in self.radarr.iter().enumerate() {
            entries.push((
                clamp_progress(item.progress_fraction()),
                QueueSource::Radarr,
                item.title.as_str(),
                item.id,
                Origin::Radarr(index),
            ));
        }
        for (index, item) in self.sonarr.iter().enumerate() {
            entries.push((
                clamp_progress(item.progress_fraction()),
                QueueSource::Sonarr,
                item.title.as_str(),
                item.id,
                Origin::Sonarr(index),
            ));
        }
        entries.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(right.2))
                .then_with(|| left.3.cmp(&right.3))
        });
        entries.truncate(MAX_ROWS);
        entries
            .into_iter()
            .map(|(progress, source, _, _, origin)| match origin {
                Origin::Radarr(index) => {
                    let item = &self.radarr[index];
                    QueueRow {
                        source,
                        id: item.id,
                        title: item.title.clone(),
                        status: item.tracked_download_state.clone(),
                        progress,
                        time_left: item.timeleft.clone(),
                    }
                }
                Origin::Sonarr(index) => {
                    let item = &self.sonarr[index];
                    QueueRow {
                        source,
                        id: item.id,
                        title: item.title.clone(),
                        status: item.tracked_download_state.clone(),
                        progress,
                        time_left: item.timeleft.clone(),
                    }
                }
            })
            .collect()
    }
}

/// What a Seerr search hit can be requested as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiscoverKind {
    Movie,
    Series,
    Unsupported,
}

pub(crate) fn discover_kind(result: &SeerrSearchResult) -> DiscoverKind {
    match result.media_type.as_deref() {
        Some("movie") => DiscoverKind::Movie,
        Some("tv") => DiscoverKind::Series,
        _ => DiscoverKind::Unsupported,
    }
}

pub(crate) fn media_status_label(status: SeerrMediaStatus) -> &'static str {
    match status {
        SeerrMediaStatus::Unknown => "Not requested",
        SeerrMediaStatus::Pending => "Pending approval",
        SeerrMediaStatus::Processing => "Processing",
        SeerrMediaStatus::PartiallyAvailable => "Partially available",
        SeerrMediaStatus::Available => "Available",
    }
}

/// A movie can be requested until Seerr knows about it.
pub(crate) fn can_request_movie(status: SeerrMediaStatus) -> bool {
    matches!(status, SeerrMediaStatus::Unknown)
}

/// TV can be requested until every season is available; a partial library
/// still accepts the missing seasons.
pub(crate) fn can_request_series(status: SeerrMediaStatus) -> bool {
    !matches!(
        status,
        SeerrMediaStatus::Available | SeerrMediaStatus::Pending
    )
}

/// A click in Requests & Manage, ready for the API worker.
///
/// The enum carries ids and desired values only: no URL, header, or key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MediaRequestsAction {
    RequestMovie {
        media_id: i64,
    },
    /// An empty `seasons` list requests every season.
    RequestSeries {
        media_id: i64,
        seasons: Vec<u32>,
    },
    ToggleMovieMonitored {
        movie_id: i64,
        monitored: bool,
    },
    SearchMovie {
        movie_id: i64,
    },
    ToggleSeriesMonitored {
        series_id: i64,
        monitored: bool,
    },
    ToggleSeasonMonitored {
        series_id: i64,
        season_number: i64,
        monitored: bool,
    },
    SearchSeason {
        series_id: i64,
        season_number: i64,
    },
    RefreshQueue,
}

impl MediaRequestsAction {
    /// Text of the button that emits this action.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::RequestMovie { .. } => "Request movie",
            Self::RequestSeries { .. } => "Request series",
            Self::ToggleMovieMonitored { monitored, .. }
            | Self::ToggleSeriesMonitored { monitored, .. }
            | Self::ToggleSeasonMonitored { monitored, .. } => {
                if *monitored {
                    "Monitor"
                } else {
                    "Unmonitor"
                }
            }
            Self::SearchMovie { .. } => "Search",
            Self::SearchSeason { .. } => "Search season",
            Self::RefreshQueue => "Refresh queue",
        }
    }
}

/// A flattened Series row: a series header or one of its seasons.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SeriesRow<'a> {
    Series(&'a SonarrSeries),
    Season(&'a SonarrSeries, &'a SonarrSeason),
}

/// Requests & Manage view state.
///
/// It holds no credentials: [`ServiceConfig`] records only whether each key is
/// present.
#[derive(Clone, Debug)]
pub(crate) struct MediaRequestsState {
    tab: RequestsTab,
    services: ServiceConfig,
    query: SearchQuery,
    page: u32,
    discover: LoadState<Vec<SeerrSearchResult>>,
    /// Lowercased title and overview, parallel to the loaded rows.
    discover_search: Vec<(String, String)>,
    /// Indices of the rows matching the query, capped at [`MAX_ROWS`].
    discover_visible: Vec<usize>,
    requests: LoadState<Vec<SeerrRequestResponse>>,
    movies: LoadState<Vec<RadarrMovie>>,
    /// Lowercased titles, parallel to the loaded rows.
    movies_search: Vec<String>,
    movies_visible: Vec<usize>,
    series: LoadState<Vec<SonarrSeries>>,
    /// Lowercased series titles, parallel to the loaded rows.
    series_search: Vec<String>,
    /// Flattened `(series index, season index)` rows, capped at [`MAX_ROWS`].
    series_visible: Vec<(usize, Option<usize>)>,
    queue: LoadState<QueueSnapshot>,
    /// Sorted, clamped queue rows built once per response.
    queue_rows: Vec<QueueRow>,
    /// A tab whose failed load the viewer asked to retry.
    retry: Option<RequestsTab>,
}

impl Default for MediaRequestsState {
    fn default() -> Self {
        Self {
            tab: RequestsTab::default(),
            services: ServiceConfig::default(),
            query: SearchQuery::default(),
            // Seerr pages start at one.
            page: 1,
            discover: LoadState::NotLoaded,
            discover_search: Vec::new(),
            discover_visible: Vec::new(),
            requests: LoadState::NotLoaded,
            movies: LoadState::NotLoaded,
            movies_search: Vec::new(),
            movies_visible: Vec::new(),
            series: LoadState::NotLoaded,
            series_search: Vec::new(),
            series_visible: Vec::new(),
            queue: LoadState::NotLoaded,
            queue_rows: Vec::new(),
            retry: None,
        }
    }
}

impl MediaRequestsState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_services(services: ServiceConfig) -> Self {
        Self {
            services,
            ..Self::default()
        }
    }

    pub(crate) fn services(&self) -> ServiceConfig {
        self.services
    }

    /// Record whether one service has a key. The key stays in the API client.
    pub(crate) fn set_service(&mut self, service: Service, configured: bool) {
        let indicator = ConfigIndicator::from(configured);
        match service {
            Service::Seerr => self.services.seerr = indicator,
            Service::Radarr => self.services.radarr = indicator,
            Service::Sonarr => self.services.sonarr = indicator,
        }
    }

    pub(crate) fn tab(&self) -> RequestsTab {
        self.tab
    }

    pub(crate) fn select_tab(&mut self, tab: RequestsTab) {
        self.tab = tab;
    }

    pub(crate) fn next_tab(&mut self) {
        self.tab = self.tab.next_in_order();
    }

    pub(crate) fn previous_tab(&mut self) {
        self.tab = self.tab.previous_in_order();
    }

    pub(crate) fn query(&self) -> &str {
        self.query.as_str()
    }

    /// Replace the search text with its bounded form and restart at page one.
    ///
    /// Only the local filter changes for Movies, Series and Discover rows: the
    /// loaded lists stay untouched, so no caller has to refetch them.
    pub(crate) fn set_query(&mut self, input: &str) {
        self.query = SearchQuery::new(input);
        self.page = 1;
        self.rebuild_discover_visible();
        self.rebuild_movies_visible();
        self.rebuild_series_visible();
    }

    /// Drop Discover rows and search cache so a cleared query never shows stale results.
    pub(crate) fn clear_discover_results(&mut self) {
        self.discover = LoadState::NotLoaded;
        self.discover_search.clear();
        self.discover_visible.clear();
    }

    /// Drop loaded rows across every tab when replacing or disconnecting service clients.
    pub(crate) fn clear_all_rows(&mut self) {
        self.clear_discover_results();
        self.requests = LoadState::NotLoaded;
        self.movies = LoadState::NotLoaded;
        self.movies_search.clear();
        self.movies_visible.clear();
        self.series = LoadState::NotLoaded;
        self.series_search.clear();
        self.series_visible.clear();
        self.queue = LoadState::NotLoaded;
        self.queue_rows.clear();
        self.retry = None;
    }

    pub(crate) fn page(&self) -> u32 {
        self.page
    }

    pub(crate) fn next_page(&mut self) {
        self.page = self.page.saturating_add(1).min(MAX_SEARCH_PAGE);
    }

    pub(crate) fn previous_page(&mut self) {
        self.page = self.page.saturating_sub(1).max(1);
    }

    /// The Seerr search this screen would run, or `None` without a key or text.
    pub(crate) fn search_request(&self) -> Option<SeerrSearchRequest> {
        if !self.services.configured(Service::Seerr) || self.query.is_empty() {
            return None;
        }
        Some(SeerrSearchRequest {
            query: self.query.trimmed().to_owned(),
            page: self.page,
        })
    }

    pub(crate) fn begin_load(&mut self, tab: RequestsTab) {
        match tab {
            RequestsTab::Discover => self.discover = LoadState::Loading,
            RequestsTab::Requests => self.requests = LoadState::Loading,
            RequestsTab::Movies => self.movies = LoadState::Loading,
            RequestsTab::Series => self.series = LoadState::Loading,
            RequestsTab::Queue => self.queue = LoadState::Loading,
        }
    }

    pub(crate) fn fail_load(&mut self, tab: RequestsTab) {
        match tab {
            RequestsTab::Discover => self.discover = LoadState::Failed,
            RequestsTab::Requests => self.requests = LoadState::Failed,
            RequestsTab::Movies => self.movies = LoadState::Failed,
            RequestsTab::Series => self.series = LoadState::Failed,
            RequestsTab::Queue => self.queue = LoadState::Failed,
        }
    }

    pub(crate) fn set_discover(&mut self, rows: Vec<SeerrSearchResult>) {
        self.discover_search = rows.iter().map(discover_search_text).collect();
        self.discover = LoadState::Loaded(rows);
        self.rebuild_discover_visible();
    }

    pub(crate) fn set_requests(&mut self, rows: Vec<SeerrRequestResponse>) {
        self.requests = LoadState::Loaded(rows);
    }

    pub(crate) fn set_movies(&mut self, rows: Vec<RadarrMovie>) {
        self.movies_search = rows
            .iter()
            .map(|movie| movie.title.to_lowercase())
            .collect();
        self.movies = LoadState::Loaded(rows);
        self.rebuild_movies_visible();
    }

    pub(crate) fn set_series(&mut self, rows: Vec<SonarrSeries>) {
        self.series_search = rows
            .iter()
            .map(|series| series.title.to_lowercase())
            .collect();
        self.series = LoadState::Loaded(rows);
        self.rebuild_series_visible();
    }

    pub(crate) fn set_queue(&mut self, queue: QueueSnapshot) {
        // Sort, clamp and truncate once here, not on every frame that draws
        // the Queue tab.
        self.queue_rows = queue.combined();
        self.queue = LoadState::Loaded(queue);
    }

    /// Ask for one retry of a tab whose last load failed. The app clears the
    /// remembered load key before it submits the retry.
    pub(crate) fn request_retry(&mut self, tab: RequestsTab) {
        self.retry = Some(tab);
    }

    pub(crate) fn take_retry(&mut self) -> Option<RequestsTab> {
        self.retry.take()
    }

    fn rebuild_discover_visible(&mut self) {
        let visible: Vec<usize> = self
            .discover
            .rows()
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.discover_search
                    .get(*index)
                    .is_some_and(|(title, overview)| {
                        self.query.matches_lower(title) || self.query.matches_lower(overview)
                    })
            })
            .map(|(index, _)| index)
            .take(MAX_ROWS)
            .collect();
        self.discover_visible = visible;
    }

    fn rebuild_movies_visible(&mut self) {
        let visible: Vec<usize> = self
            .movies
            .rows()
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.movies_search
                    .get(*index)
                    .is_some_and(|title| self.query.matches_lower(title))
            })
            .map(|(index, _)| index)
            .take(MAX_ROWS)
            .collect();
        self.movies_visible = visible;
    }

    fn rebuild_series_visible(&mut self) {
        let mut visible = Vec::new();
        for (index, series) in self.series.rows().iter().enumerate() {
            if visible.len() >= MAX_ROWS {
                break;
            }
            if !self
                .series_search
                .get(index)
                .is_some_and(|title| self.query.matches_lower(title))
            {
                continue;
            }
            visible.push((index, None));
            for season in 0..series.seasons.len() {
                if visible.len() >= MAX_ROWS {
                    break;
                }
                visible.push((index, Some(season)));
            }
        }
        self.series_visible = visible;
    }

    pub(crate) fn discover(&self) -> &LoadState<Vec<SeerrSearchResult>> {
        &self.discover
    }

    pub(crate) fn requests(&self) -> &LoadState<Vec<SeerrRequestResponse>> {
        &self.requests
    }

    pub(crate) fn movies(&self) -> &LoadState<Vec<RadarrMovie>> {
        &self.movies
    }

    pub(crate) fn series(&self) -> &LoadState<Vec<SonarrSeries>> {
        &self.series
    }

    pub(crate) fn queue(&self) -> &LoadState<QueueSnapshot> {
        &self.queue
    }

    /// Seerr hits matching the search text, capped at [`MAX_ROWS`].
    pub(crate) fn visible_discover(&self) -> Vec<&SeerrSearchResult> {
        let rows = self.discover.rows();
        self.discover_visible
            .iter()
            .filter_map(|index| rows.get(*index))
            .collect()
    }

    pub(crate) fn visible_movies(&self) -> Vec<&RadarrMovie> {
        let rows = self.movies.rows();
        self.movies_visible
            .iter()
            .filter_map(|index| rows.get(*index))
            .collect()
    }

    pub(crate) fn request_rows(&self) -> Vec<&SeerrRequestResponse> {
        self.requests.rows().iter().take(MAX_ROWS).collect()
    }

    /// Series headers and seasons flattened in order, capped at [`MAX_ROWS`].
    pub(crate) fn series_rows(&self) -> Vec<SeriesRow<'_>> {
        let rows = self.series.rows();
        self.series_visible
            .iter()
            .filter_map(|(series, season)| {
                let series = rows.get(*series)?;
                match season {
                    None => Some(SeriesRow::Series(series)),
                    Some(season) => series
                        .seasons
                        .get(*season)
                        .map(|season| SeriesRow::Season(series, season)),
                }
            })
            .collect()
    }

    /// The queue rows prepared when the last response arrived.
    pub(crate) fn queue_rows(&self) -> &[QueueRow] {
        if self.queue.loaded().is_some() {
            &self.queue_rows
        } else {
            &[]
        }
    }

    /// Actions the Discover row offers. Empty without a Seerr key or a usable
    /// media id, and for hits that are already requested.
    pub(crate) fn discover_actions(&self, result: &SeerrSearchResult) -> Vec<MediaRequestsAction> {
        if !self.services.configured(Service::Seerr) || result.id <= 0 {
            return Vec::new();
        }
        let status = result
            .media_info
            .as_ref()
            .map(|media| media.status)
            .unwrap_or_default();
        match discover_kind(result) {
            DiscoverKind::Movie if can_request_movie(status) => {
                vec![MediaRequestsAction::RequestMovie {
                    media_id: result.id,
                }]
            }
            DiscoverKind::Series if can_request_series(status) => {
                vec![MediaRequestsAction::RequestSeries {
                    media_id: result.id,
                    seasons: Vec::new(),
                }]
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn movie_actions(&self, movie: &RadarrMovie) -> Vec<MediaRequestsAction> {
        if !self.services.configured(Service::Radarr) || movie.id <= 0 {
            return Vec::new();
        }
        vec![
            MediaRequestsAction::ToggleMovieMonitored {
                movie_id: movie.id,
                monitored: !movie.monitored,
            },
            MediaRequestsAction::SearchMovie { movie_id: movie.id },
        ]
    }

    pub(crate) fn series_actions(&self, series: &SonarrSeries) -> Vec<MediaRequestsAction> {
        if !self.services.configured(Service::Sonarr) || series.id <= 0 {
            return Vec::new();
        }
        vec![MediaRequestsAction::ToggleSeriesMonitored {
            series_id: series.id,
            monitored: !series.monitored,
        }]
    }

    pub(crate) fn season_actions(
        &self,
        series: &SonarrSeries,
        season: &SonarrSeason,
    ) -> Vec<MediaRequestsAction> {
        if !self.services.configured(Service::Sonarr) || series.id <= 0 || season.season_number < 0
        {
            return Vec::new();
        }
        vec![
            MediaRequestsAction::ToggleSeasonMonitored {
                series_id: series.id,
                season_number: season.season_number,
                monitored: !season.monitored,
            },
            MediaRequestsAction::SearchSeason {
                series_id: series.id,
                season_number: season.season_number,
            },
        ]
    }

    pub(crate) fn queue_refresh_action(&self) -> Option<MediaRequestsAction> {
        (self.services.configured(Service::Radarr) || self.services.configured(Service::Sonarr))
            .then_some(MediaRequestsAction::RefreshQueue)
    }
}

/// A server title cut to [`MAX_TITLE_CHARS`] so one row cannot take the page.
pub(crate) fn shorten(text: &str) -> String {
    text.chars().take(MAX_TITLE_CHARS).collect()
}

/// The Seerr hit title, falling back to the name and then the id.
pub(crate) fn result_title(result: &SeerrSearchResult) -> String {
    let title = result
        .title
        .as_deref()
        .or(result.name.as_deref())
        .unwrap_or_default()
        .trim();
    if title.is_empty() {
        format!("#{}", result.id)
    } else {
        shorten(title)
    }
}

/// `Title (year)`, omitting an unknown year.
pub(crate) fn title_with_year(title: &str, year: i64) -> String {
    let title = shorten(title);
    if year > 0 {
        format!("{title} ({year})")
    } else {
        title
    }
}

/// A fraction as a whole percent, clamped and finite.
pub(crate) fn percent(fraction: f64) -> u8 {
    progress_percent(clamp_progress(fraction))
}

/// `8 of 10 episodes` for a season.
pub(crate) fn episode_counts(stats: SonarrSeasonStats) -> String {
    format!(
        "{} of {} episodes",
        stats.episode_file_count, stats.episode_count
    )
}

/// Draw the screen and return every action clicked this frame.
pub(crate) fn show(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
) -> Vec<MediaRequestsAction> {
    let mut actions = Vec::new();

    ui.label(
        RichText::new("Requests & Manage")
            .color(colors.text)
            .strong()
            .size(26.0),
    );
    ui.add_space(theme::SPACE_XS);
    ui.label(
        RichText::new(state.services().summary())
            .color(colors.muted)
            .size(12.5),
    );
    ui.add_space(theme::SPACE_SM);

    ui.horizontal_wrapped(|ui| {
        for tab in RequestsTab::ALL {
            let selected = state.tab() == tab;
            if ui.selectable_label(selected, tab.label()).clicked() && !selected {
                state.select_tab(tab);
            }
        }
    });
    ui.separator();

    let tab = state.tab();
    if matches!(
        tab,
        RequestsTab::Discover | RequestsTab::Movies | RequestsTab::Series
    ) {
        search_row(ui, state);
    }
    if tab == RequestsTab::Discover {
        page_row(ui, state, colors);
    }

    if !tab.available(state.services()) {
        empty_panel(ui, colors, tab.configuration_notice());
        return actions;
    }

    let retry = match tab {
        RequestsTab::Discover => discover_body(ui, state, colors, &mut actions),
        RequestsTab::Requests => requests_body(ui, state, colors),
        RequestsTab::Movies => movies_body(ui, state, colors, &mut actions),
        RequestsTab::Series => series_body(ui, state, colors, &mut actions),
        RequestsTab::Queue => queue_body(ui, state, colors, &mut actions),
    };
    if let Some(tab) = retry {
        state.request_retry(tab);
    }

    actions
}

fn search_row(ui: &mut Ui, state: &mut MediaRequestsState) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Search").size(13.0));
        let mut text = state.query().to_owned();
        let response = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("Title")
                .desired_width(260.0),
        );
        if response.changed() {
            state.set_query(&text);
        }
        if ui.button("Clear").clicked() {
            state.set_query("");
        }
    });
}

fn page_row(ui: &mut Ui, state: &mut MediaRequestsState, colors: Palette) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Page {}", state.page()))
                .color(colors.muted)
                .size(12.5),
        );
        if ui
            .add_enabled(state.page() > 1, egui::Button::new("Previous"))
            .clicked()
        {
            state.previous_page();
        }
        if ui
            .add_enabled(state.page() < MAX_SEARCH_PAGE, egui::Button::new("Next"))
            .clicked()
        {
            state.next_page();
        }
    });
}

fn empty_panel(ui: &mut Ui, colors: Palette, text: &str) {
    ui.add_space(theme::SPACE_XL);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).color(colors.muted).size(15.0));
    });
}

fn loading(ui: &mut Ui) {
    ui.add_space(theme::SPACE_MD);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(LOADING_TEXT);
    });
}

fn failed(
    ui: &mut Ui,
    colors: Palette,
    what: &str,
    retry: &mut Option<RequestsTab>,
    tab: RequestsTab,
) {
    empty_panel(ui, colors, &format!("Could not load {what}. Try again."));
    if ui.button("Try again").clicked() {
        *retry = Some(tab);
    }
}

fn action_button(ui: &mut Ui, action: &MediaRequestsAction) -> bool {
    ui.add(egui::Button::new(action.label())).clicked()
}

fn discover_body(
    ui: &mut Ui,
    state: &MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match state.discover() {
        LoadState::NotLoaded => {
            empty_panel(ui, colors, "Search Seerr to find movies and series.");
        }
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(
            ui,
            colors,
            "Seerr results",
            &mut retry,
            RequestsTab::Discover,
        ),
        LoadState::Loaded(rows) => {
            if rows.is_empty() {
                empty_panel(ui, colors, "Seerr returned no results.");
                return None;
            }
            let visible = state.visible_discover();
            if visible.is_empty() {
                empty_panel(ui, colors, "No results match the search.");
                return None;
            }
            for result in visible {
                let status = result
                    .media_info
                    .as_ref()
                    .map(|media| media.status)
                    .unwrap_or_default();
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(result_title(result))
                                .color(colors.text)
                                .strong()
                                .size(15.0),
                        );
                        let kind = match discover_kind(result) {
                            DiscoverKind::Movie => "Movie",
                            DiscoverKind::Series => "Series",
                            DiscoverKind::Unsupported => "Not requestable",
                        };
                        ui.label(
                            RichText::new(format!(
                                "{kind} \u{00b7} {}",
                                media_status_label(status)
                            ))
                            .color(colors.muted)
                            .size(12.0),
                        );
                    });
                    for action in state.discover_actions(result) {
                        if action_button(ui, &action) {
                            actions.push(action);
                        }
                    }
                });
                ui.separator();
            }
        }
    }
    retry
}

fn requests_body(ui: &mut Ui, state: &MediaRequestsState, colors: Palette) -> Option<RequestsTab> {
    let mut retry = None;
    match state.requests() {
        LoadState::NotLoaded => empty_panel(ui, colors, "No requests loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(
            ui,
            colors,
            "Seerr requests",
            &mut retry,
            RequestsTab::Requests,
        ),
        LoadState::Loaded(rows) if rows.is_empty() => {
            empty_panel(ui, colors, "No requests yet.");
        }
        LoadState::Loaded(_) => {
            for request in state.request_rows() {
                let status = request
                    .media
                    .as_ref()
                    .map(|media| media.status)
                    .unwrap_or_default();
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("Request #{}", request.id))
                            .color(colors.text)
                            .strong()
                            .size(15.0),
                    );
                    ui.label(
                        RichText::new(media_status_label(status))
                            .color(colors.muted)
                            .size(12.0),
                    );
                    if !request.seasons.is_empty() {
                        let seasons = request
                            .seasons
                            .iter()
                            .map(|season| season.season_number.to_string())
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.label(
                            RichText::new(format!("Seasons: {seasons}"))
                                .color(colors.muted)
                                .size(12.0),
                        );
                    }
                });
                ui.separator();
            }
        }
    }
    retry
}

fn movies_body(
    ui: &mut Ui,
    state: &MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match state.movies() {
        LoadState::NotLoaded => empty_panel(ui, colors, "Radarr movies are not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(ui, colors, "Radarr movies", &mut retry, RequestsTab::Movies),
        LoadState::Loaded(_) => {
            let rows = state.visible_movies();
            if rows.is_empty() {
                empty_panel(ui, colors, "No movies match the search.");
                return None;
            }
            for movie in rows {
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(title_with_year(&movie.title, i64::from(movie.year)))
                                .color(colors.text)
                                .strong()
                                .size(15.0),
                        );
                        let mut details = format!(
                            "{} \u{00b7} {}",
                            if movie.monitored {
                                "Monitored"
                            } else {
                                "Unmonitored"
                            },
                            if movie.has_file { "On disk" } else { "Missing" }
                        );
                        let status = movie.status.trim();
                        if !status.is_empty() {
                            details.push_str(" \u{00b7} ");
                            details.push_str(&shorten(status));
                        }
                        ui.label(RichText::new(details).color(colors.muted).size(12.0));
                    });
                    for action in state.movie_actions(movie) {
                        if action_button(ui, &action) {
                            actions.push(action);
                        }
                    }
                });
                ui.separator();
            }
        }
    }
    retry
}

fn series_body(
    ui: &mut Ui,
    state: &MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match state.series() {
        LoadState::NotLoaded => empty_panel(ui, colors, "Sonarr series are not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(ui, colors, "Sonarr series", &mut retry, RequestsTab::Series),
        LoadState::Loaded(_) => {
            let rows = state.series_rows();
            if rows.is_empty() {
                empty_panel(ui, colors, "No series match the search.");
                return None;
            }
            for row in rows {
                match row {
                    SeriesRow::Series(series) => {
                        ui.add_space(theme::SPACE_SM);
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(title_with_year(&series.title, series.year))
                                        .color(colors.text)
                                        .strong()
                                        .size(16.0),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} \u{00b7} {}% complete",
                                        if series.monitored {
                                            "Monitored"
                                        } else {
                                            "Unmonitored"
                                        },
                                        percent(series.statistics.completion_fraction())
                                    ))
                                    .color(colors.muted)
                                    .size(12.0),
                                );
                            });
                            for action in state.series_actions(series) {
                                if action_button(ui, &action) {
                                    actions.push(action);
                                }
                            }
                        });
                    }
                    SeriesRow::Season(series, season) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(theme::SPACE_LG);
                            ui.vertical(|ui| {
                                let name = if season.season_number == 0 {
                                    "Specials".to_owned()
                                } else {
                                    format!("Season {}", season.season_number)
                                };
                                ui.label(RichText::new(name).color(colors.text).size(14.0));
                                ui.label(
                                    RichText::new(format!(
                                        "{} \u{00b7} {}% complete",
                                        episode_counts(season.statistics),
                                        percent(season.statistics.completion_fraction())
                                    ))
                                    .color(colors.muted)
                                    .size(12.0),
                                );
                            });
                            for action in state.season_actions(series, season) {
                                if action_button(ui, &action) {
                                    actions.push(action);
                                }
                            }
                        });
                    }
                }
            }
        }
    }
    retry
}

fn queue_body(
    ui: &mut Ui,
    state: &MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    if let Some(action) = state.queue_refresh_action() {
        let clicked = action_button(ui, &action);
        actions.extend(clicked.then_some(action));
    }
    ui.add_space(theme::SPACE_SM);
    match state.queue() {
        LoadState::NotLoaded => empty_panel(ui, colors, "The download queue is not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(
            ui,
            colors,
            "the download queue",
            &mut retry,
            RequestsTab::Queue,
        ),
        LoadState::Loaded(snapshot) => {
            if snapshot.has_failures() {
                queue_status_lines(ui, colors, snapshot);
            }
            if snapshot.every_attempt_failed() {
                empty_panel(ui, colors, "Could not load the download queue.");
                if ui.button("Try again").clicked() {
                    retry = Some(RequestsTab::Queue);
                }
                return retry;
            }
            let rows = state.queue_rows();
            if rows.is_empty() {
                if snapshot.has_failures() {
                    empty_panel(
                        ui,
                        colors,
                        "Nothing is downloading from the service that loaded.",
                    );
                } else {
                    empty_panel(ui, colors, "Nothing is downloading.");
                }
                return retry;
            }
            for row in rows {
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "[{}] {}",
                                row.source.label(),
                                shorten(&row.title)
                            ))
                            .color(colors.text)
                            .strong()
                            .size(15.0),
                        );
                        let mut details = format!("{}%", row.percent());
                        if !row.time_left.trim().is_empty() {
                            details.push_str(" \u{00b7} ");
                            details.push_str(&shorten(row.time_left.trim()));
                        }
                        if !row.status.trim().is_empty() {
                            details.push_str(" \u{00b7} ");
                            details.push_str(&shorten(row.status.trim()));
                        }
                        ui.label(RichText::new(details).color(colors.muted).size(12.0));
                    });
                    ui.add(egui::ProgressBar::new(row.progress).desired_width(180.0));
                });
                ui.separator();
            }
        }
    }
    retry
}

/// One redacted line per configured service when any queue read failed.
fn queue_status_lines(ui: &mut Ui, colors: Palette, snapshot: &QueueSnapshot) {
    for source in [QueueSource::Radarr, QueueSource::Sonarr] {
        let Some(text) = snapshot.indicator(source) else {
            continue;
        };
        let color = if snapshot.status(source).is_failed() {
            colors.danger
        } else {
            colors.muted
        };
        ui.label(RichText::new(text).color(color).size(12.0));
    }
    ui.add_space(theme::SPACE_XS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::seerr::SeerrMediaInfo;

    fn radarr_queue(id: i64, title: &str, size: f64, size_left: f64) -> RadarrQueueItem {
        RadarrQueueItem {
            id,
            title: title.to_owned(),
            size,
            size_left,
            ..RadarrQueueItem::default()
        }
    }

    fn sonarr_queue(id: i64, title: &str, size: u64, size_left: u64) -> SonarrQueueItem {
        SonarrQueueItem {
            id,
            title: title.to_owned(),
            size,
            size_left,
            ..SonarrQueueItem::default()
        }
    }

    fn seerr_hit(id: i64, media_type: &str, status: SeerrMediaStatus) -> SeerrSearchResult {
        SeerrSearchResult {
            id,
            media_type: Some(media_type.to_owned()),
            title: Some("Example".to_owned()),
            media_info: Some(SeerrMediaInfo {
                id,
                status,
                ..SeerrMediaInfo::default()
            }),
            ..SeerrSearchResult::default()
        }
    }

    #[test]
    fn tabs_cycle_in_order_and_wrap() {
        let mut state = MediaRequestsState::default();
        assert_eq!(state.tab(), RequestsTab::Discover);

        let mut order = vec![state.tab()];
        for _ in 0..RequestsTab::ALL.len() {
            state.next_tab();
            order.push(state.tab());
        }
        assert_eq!(
            order,
            vec![
                RequestsTab::Discover,
                RequestsTab::Requests,
                RequestsTab::Movies,
                RequestsTab::Series,
                RequestsTab::Queue,
                RequestsTab::Discover,
            ]
        );

        state.previous_tab();
        assert_eq!(state.tab(), RequestsTab::Queue);
        state.select_tab(RequestsTab::Movies);
        assert_eq!(state.tab(), RequestsTab::Movies);
    }

    #[test]
    fn availability_follows_the_configured_services() {
        let none = ServiceConfig::default();
        for tab in RequestsTab::ALL {
            assert!(!tab.available(none), "{tab:?}");
        }

        let seerr = ServiceConfig::new(true, false, false);
        assert!(RequestsTab::Discover.available(seerr));
        assert!(RequestsTab::Requests.available(seerr));
        assert!(!RequestsTab::Movies.available(seerr));
        assert!(!RequestsTab::Queue.available(seerr));

        let radarr = ServiceConfig::new(false, true, false);
        assert!(RequestsTab::Movies.available(radarr));
        assert!(RequestsTab::Queue.available(radarr));

        let sonarr = ServiceConfig::new(false, false, true);
        assert!(RequestsTab::Series.available(sonarr));
        assert!(RequestsTab::Queue.available(sonarr));
        assert!(!RequestsTab::Discover.available(sonarr));
    }

    #[test]
    fn search_text_is_bounded_and_pages_stay_in_range() {
        let mut state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));
        assert_eq!(state.page(), 1);

        state.set_query(&"a".repeat(MAX_SEARCH_CHARS + 50));
        assert_eq!(state.query().chars().count(), MAX_SEARCH_CHARS);

        state.set_query(&"\u{00e9}".repeat(MAX_SEARCH_CHARS + 10));
        assert_eq!(state.query().chars().count(), MAX_SEARCH_CHARS);
        let expected = "\u{00e9}".repeat(MAX_SEARCH_CHARS);
        assert_eq!(state.query(), expected.as_str());

        state.set_query("   ");
        assert!(state.search_request().is_none(), "blank text is not sent");

        state.set_query("Dune");
        assert_eq!(
            state.search_request(),
            Some(SeerrSearchRequest {
                query: "Dune".to_owned(),
                page: 1,
            })
        );

        for _ in 0..(MAX_SEARCH_PAGE + 5) {
            state.next_page();
        }
        assert_eq!(state.page(), MAX_SEARCH_PAGE);
        for _ in 0..(MAX_SEARCH_PAGE + 5) {
            state.previous_page();
        }
        assert_eq!(state.page(), 1);
    }

    #[test]
    fn search_filters_loaded_rows_case_insensitively() {
        let mut state = MediaRequestsState::default();
        state.set_movies(vec![
            RadarrMovie {
                id: 1,
                title: "The Matrix".to_owned(),
                ..RadarrMovie::default()
            },
            RadarrMovie {
                id: 2,
                title: "Arrival".to_owned(),
                ..RadarrMovie::default()
            },
        ]);
        state.set_query("matrix");
        let titles: Vec<&str> = state
            .visible_movies()
            .iter()
            .map(|movie| movie.title.as_str())
            .collect();
        assert_eq!(titles, ["The Matrix"]);
        state.set_query("  ");
        assert_eq!(state.visible_movies().len(), 2);
    }

    #[test]
    fn loaded_rows_are_capped_at_the_view_limit() {
        let mut state = MediaRequestsState::default();
        let movies = (0..(MAX_ROWS as i64 + 25))
            .map(|id| RadarrMovie {
                id: id + 1,
                title: format!("Movie {id}"),
                ..RadarrMovie::default()
            })
            .collect();
        state.set_movies(movies);
        assert_eq!(state.visible_movies().len(), MAX_ROWS);

        let series = (0..(MAX_ROWS as i64 + 5))
            .map(|id| SonarrSeries {
                id: id + 1,
                title: format!("Series {id}"),
                seasons: vec![SonarrSeason::default(), SonarrSeason::default()],
                ..SonarrSeries::default()
            })
            .collect();
        state.set_series(series);
        assert_eq!(state.series_rows().len(), MAX_ROWS);
    }

    #[test]
    fn combined_queue_sorts_by_progress_and_clamps() {
        let snapshot = QueueSnapshot {
            radarr: vec![
                radarr_queue(1, "Half movie", 100.0, 50.0),
                radarr_queue(2, "Nearly movie", 100.0, 10.0),
                radarr_queue(3, "Broken movie", f64::NAN, 10.0),
            ],
            sonarr: vec![
                sonarr_queue(4, "Half show", 1000, 500),
                sonarr_queue(5, "Done show", 100, 0),
                sonarr_queue(6, "Overreported show", 100, 400),
            ],
            ..QueueSnapshot::default()
        };
        let rows = snapshot.combined();
        let order: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row.source.label(), row.title.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                ("Sonarr", "Done show"),
                ("Radarr", "Nearly movie"),
                ("Radarr", "Half movie"),
                ("Sonarr", "Half show"),
                ("Radarr", "Broken movie"),
                ("Sonarr", "Overreported show"),
            ]
        );
        assert!(
            rows.iter()
                .all(|row| row.progress.is_finite() && (0.0..=1.0).contains(&row.progress))
        );
        assert_eq!(rows[0].percent(), 100);
        assert_eq!(rows[2].percent(), 50);
    }

    #[test]
    fn progress_clamping_handles_invalid_values() {
        assert_eq!(clamp_progress(0.5), 0.5);
        assert_eq!(clamp_progress(-1.0), 0.0);
        assert_eq!(clamp_progress(2.0), 1.0);
        assert_eq!(clamp_progress(f64::NAN), 0.0);
        assert_eq!(clamp_progress(f64::INFINITY), 0.0);
        assert_eq!(progress_percent(f32::NAN), 0);
        assert_eq!(progress_percent(0.75), 75);
        assert_eq!(progress_percent(1.0), 100);
    }

    #[test]
    fn actions_are_emitted_for_request_monitor_and_search() {
        let state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));

        let movie_hit = seerr_hit(550, "movie", SeerrMediaStatus::Unknown);
        assert_eq!(
            state.discover_actions(&movie_hit),
            vec![MediaRequestsAction::RequestMovie { media_id: 550 }]
        );

        let series_hit = seerr_hit(1399, "tv", SeerrMediaStatus::Unknown);
        assert_eq!(
            state.discover_actions(&series_hit),
            vec![MediaRequestsAction::RequestSeries {
                media_id: 1399,
                seasons: Vec::new(),
            }]
        );

        let available = seerr_hit(603, "movie", SeerrMediaStatus::Available);
        assert!(state.discover_actions(&available).is_empty());

        let person = SeerrSearchResult {
            id: 287,
            media_type: Some("person".to_owned()),
            ..SeerrSearchResult::default()
        };
        assert!(state.discover_actions(&person).is_empty());

        let movie = RadarrMovie {
            id: 7,
            title: "The Matrix".to_owned(),
            monitored: true,
            ..RadarrMovie::default()
        };
        assert_eq!(
            state.movie_actions(&movie),
            vec![
                MediaRequestsAction::ToggleMovieMonitored {
                    movie_id: 7,
                    monitored: false,
                },
                MediaRequestsAction::SearchMovie { movie_id: 7 },
            ]
        );

        let series = SonarrSeries {
            id: 4,
            title: "Example".to_owned(),
            monitored: false,
            ..SonarrSeries::default()
        };
        assert_eq!(
            state.series_actions(&series),
            vec![MediaRequestsAction::ToggleSeriesMonitored {
                series_id: 4,
                monitored: true,
            }]
        );

        let season = SonarrSeason {
            season_number: 2,
            monitored: true,
            ..SonarrSeason::default()
        };
        assert_eq!(
            state.season_actions(&series, &season),
            vec![
                MediaRequestsAction::ToggleSeasonMonitored {
                    series_id: 4,
                    season_number: 2,
                    monitored: false,
                },
                MediaRequestsAction::SearchSeason {
                    series_id: 4,
                    season_number: 2,
                },
            ]
        );

        assert_eq!(
            state.queue_refresh_action(),
            Some(MediaRequestsAction::RefreshQueue)
        );

        let unused_movie = RadarrMovie::default();
        assert!(state.movie_actions(&unused_movie).is_empty());
        let negative_season = SonarrSeason {
            season_number: -1,
            ..SonarrSeason::default()
        };
        assert!(state.season_actions(&series, &negative_season).is_empty());
    }

    #[test]
    fn action_labels_follow_the_monitored_target() {
        let monitor = MediaRequestsAction::ToggleMovieMonitored {
            movie_id: 1,
            monitored: true,
        };
        let unmonitor = MediaRequestsAction::ToggleMovieMonitored {
            movie_id: 1,
            monitored: false,
        };
        assert_eq!(monitor.label(), "Monitor");
        assert_eq!(unmonitor.label(), "Unmonitor");
        assert_eq!(MediaRequestsAction::RefreshQueue.label(), "Refresh queue");
    }

    #[test]
    fn unconfigured_state_is_empty_and_redacted() {
        let state = MediaRequestsState::default();
        assert_eq!(
            state.services().summary(),
            "Seerr: Not configured \u{00b7} Radarr: Not configured \u{00b7} Sonarr: Not configured"
        );
        for service in Service::ALL {
            assert_eq!(
                state.services().indicator(service),
                ConfigIndicator::NotConfigured
            );
            assert!(!state.services().configured(service));
        }
        assert!(!state.services().any());
        assert_eq!(ConfigIndicator::Configured.label(), "Configured");
        assert_eq!(ConfigIndicator::NotConfigured.label(), "Not configured");

        assert!(state.search_request().is_none());
        assert!(state.queue_refresh_action().is_none());
        assert!(state.visible_discover().is_empty());
        assert!(state.visible_movies().is_empty());
        assert!(state.series_rows().is_empty());
        assert!(state.queue_rows().is_empty());
        assert!(state.request_rows().is_empty());

        let mut state = MediaRequestsState::default();
        state.set_discover(vec![seerr_hit(550, "movie", SeerrMediaStatus::Unknown)]);
        state.set_movies(vec![RadarrMovie {
            id: 7,
            ..RadarrMovie::default()
        }]);
        state.set_series(vec![SonarrSeries {
            id: 4,
            seasons: vec![SonarrSeason::default()],
            ..SonarrSeries::default()
        }]);
        state.set_queue(QueueSnapshot {
            radarr: vec![radarr_queue(1, "Half", 100.0, 50.0)],
            sonarr: Vec::new(),
            ..QueueSnapshot::default()
        });
        let hit = seerr_hit(550, "movie", SeerrMediaStatus::Unknown);
        assert!(state.discover_actions(&hit).is_empty());
        let movie = RadarrMovie {
            id: 7,
            ..RadarrMovie::default()
        };
        assert!(state.movie_actions(&movie).is_empty());
        let series = SonarrSeries {
            id: 4,
            ..SonarrSeries::default()
        };
        assert!(state.series_actions(&series).is_empty());
        assert!(state.queue_refresh_action().is_none());
        assert_eq!(state.queue_rows().len(), 1, "the queue still renders");
    }

    #[test]
    fn service_config_debug_is_only_indicators() {
        let services = ServiceConfig::new(true, false, true);
        assert_eq!(
            format!("{services:?}"),
            "ServiceConfig { seerr: Configured, radarr: NotConfigured, sonarr: Configured }"
        );
    }

    #[test]
    fn load_states_expose_rows_only_when_loaded() {
        let mut state = MediaRequestsState::default();
        assert!(state.movies().rows().is_empty());
        state.begin_load(RequestsTab::Movies);
        assert!(state.movies().is_loading());
        state.fail_load(RequestsTab::Movies);
        assert!(state.movies().is_failed());
        state.set_movies(vec![RadarrMovie::default()]);
        assert!(state.movies().loaded().is_some());
        assert_eq!(state.movies().rows().len(), 1);
    }

    #[test]
    fn separators_and_loading_text_use_exact_unicode_code_points() {
        assert_eq!(
            ServiceConfig::new(false, false, false).summary(),
            "Seerr: Not configured \u{00b7} Radarr: Not configured \u{00b7} Sonarr: Not configured"
        );
        assert_eq!(
            ServiceConfig::new(true, true, true).summary(),
            "Seerr: Configured \u{00b7} Radarr: Configured \u{00b7} Sonarr: Configured"
        );
        assert_eq!(LOADING_TEXT, "Loading\u{2026}");
        // The previous encoding round-trip produced CP437-style text.
        for corrupted in ['\u{252c}', '\u{2556}', '\u{0393}', '\u{00c7}', '\u{00aa}'] {
            assert!(!LOADING_TEXT.contains(corrupted));
            assert!(
                !ServiceConfig::new(true, true, true)
                    .summary()
                    .contains(corrupted)
            );
        }
    }

    #[test]
    fn queue_rows_are_prepared_with_the_response_and_replaced() {
        let mut state = MediaRequestsState::default();
        let snapshot = QueueSnapshot {
            radarr: vec![radarr_queue(1, "Half movie", 100.0, 50.0)],
            sonarr: vec![sonarr_queue(2, "Half show", 100, 25)],
            ..QueueSnapshot::default()
        };
        let expected = snapshot.combined();
        state.set_queue(snapshot);
        assert_eq!(state.queue_rows(), expected.as_slice());

        state.set_queue(QueueSnapshot::default());
        assert!(state.queue_rows().is_empty());

        state.begin_load(RequestsTab::Queue);
        state.set_queue(QueueSnapshot {
            radarr: vec![radarr_queue(3, "Later", 100.0, 90.0)],
            sonarr: Vec::new(),
            ..QueueSnapshot::default()
        });
        state.begin_load(RequestsTab::Queue);
        assert!(state.queue_rows().is_empty(), "a loading tab shows no rows");
        state.fail_load(RequestsTab::Queue);
        assert!(state.queue_rows().is_empty());
    }

    #[test]
    fn a_retry_request_is_taken_once() {
        let mut state = MediaRequestsState::default();
        assert_eq!(state.take_retry(), None);
        state.request_retry(RequestsTab::Series);
        assert_eq!(state.take_retry(), Some(RequestsTab::Series));
        assert_eq!(state.take_retry(), None);
    }

    #[test]
    fn discover_filter_matches_cached_title_and_overview() {
        let mut state = MediaRequestsState::default();
        state.set_discover(vec![
            SeerrSearchResult {
                id: 1,
                title: Some("Dune".to_owned()),
                ..SeerrSearchResult::default()
            },
            SeerrSearchResult {
                id: 2,
                title: Some("Arrival".to_owned()),
                overview: Some("A linguist returns to Dune".to_owned()),
                ..SeerrSearchResult::default()
            },
        ]);
        state.set_query("dune");
        let ids: Vec<i64> = state
            .visible_discover()
            .iter()
            .map(|result| result.id)
            .collect();
        assert_eq!(ids, [1, 2]);

        state.set_query("ARRIVAL");
        let ids: Vec<i64> = state
            .visible_discover()
            .iter()
            .map(|result| result.id)
            .collect();
        assert_eq!(ids, [2], "the query is normalized once, case-insensitively");
    }

    #[test]
    fn queue_status_distinguishes_a_failed_service_from_an_empty_one() {
        let mut snapshot = QueueSnapshot::default();
        for source in [QueueSource::Radarr, QueueSource::Sonarr] {
            assert_eq!(snapshot.status(source), &QueueStatus::NotConfigured);
            assert!(snapshot.indicator(source).is_none());
        }
        assert!(!snapshot.has_failures());
        assert!(!snapshot.every_attempt_failed());

        snapshot.radarr_status = QueueStatus::failed("Radarr request timed out");
        snapshot.sonarr_status = QueueStatus::Loaded;
        assert_eq!(snapshot.failed_sources(), vec![QueueSource::Radarr]);
        assert!(snapshot.has_failures());
        assert!(!snapshot.every_attempt_failed());
        assert_eq!(
            snapshot.indicator(QueueSource::Radarr).as_deref(),
            Some("Radarr: failed to load")
        );
        assert_eq!(
            snapshot.indicator(QueueSource::Sonarr).as_deref(),
            Some("Sonarr: queue is empty")
        );
        assert_eq!(
            snapshot.failure_notice().as_deref(),
            Some("Radarr request timed out.")
        );

        snapshot.radarr = vec![radarr_queue(1, "Half", 100.0, 50.0)];
        assert_eq!(snapshot.combined().len(), 1);
    }

    #[test]
    fn a_queue_with_no_failures_is_empty_not_an_error() {
        let snapshot = QueueSnapshot {
            radarr_status: QueueStatus::Loaded,
            sonarr_status: QueueStatus::Loaded,
            ..QueueSnapshot::default()
        };
        assert!(snapshot.is_empty());
        assert!(!snapshot.has_failures());
        assert!(!snapshot.every_attempt_failed());
        assert!(snapshot.failure_notice().is_none());
        for source in [QueueSource::Radarr, QueueSource::Sonarr] {
            let expected = format!("{}: queue is empty", source.label());
            assert_eq!(
                snapshot.indicator(source).as_deref(),
                Some(expected.as_str())
            );
        }
    }

    #[test]
    fn both_queue_services_failed_is_a_clear_error_state() {
        let snapshot = QueueSnapshot {
            radarr_status: QueueStatus::failed("Radarr returned HTTP 500"),
            sonarr_status: QueueStatus::failed("could not connect to Sonarr"),
            ..QueueSnapshot::default()
        };
        assert!(snapshot.has_failures());
        assert!(snapshot.every_attempt_failed());
        assert_eq!(
            snapshot.failed_sources(),
            vec![QueueSource::Radarr, QueueSource::Sonarr]
        );
        assert_eq!(
            snapshot.failure_notice().as_deref(),
            Some("Radarr returned HTTP 500; could not connect to Sonarr.")
        );
        assert!(snapshot.is_empty());

        // One configured service that fails is also an error state.
        let snapshot = QueueSnapshot {
            radarr_status: QueueStatus::failed("Radarr request timed out"),
            ..QueueSnapshot::default()
        };
        assert!(snapshot.every_attempt_failed());
    }
}
