//! Requests & Manage: one screen for Seerr requests, Radarr movies, Sonarr
//! series, and the combined download queue.
//!
//! The screen is a pure view. It performs no network or disk I/O, keeps no
//! credentials, and stores only a redacted [`ConfigIndicator`] per service: the
//! API keys stay inside the API clients. Every click becomes a
//! [`MediaRequestsAction`] for the app to hand to the API worker, so the UI
//! thread never waits on a server.

use std::collections::{HashMap, HashSet, VecDeque};

use egui::{Color32, CornerRadius, RichText, Stroke, Ui, Vec2};
use jellyfin_api::radarr::{RadarrMovie, RadarrQueueItem};
use jellyfin_api::seerr::{
    SeerrDiscoverFeed, SeerrMediaStatus, SeerrRequestResponse, SeerrSearchResult,
};
use jellyfin_api::sonarr::{
    SonarrCalendarEpisode, SonarrQueueItem, SonarrSeason, SonarrSeasonStats, SonarrSeries,
};
use jellyfin_api::stream_addon::StreamAddonStream;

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
/// Maximum decoded external artwork textures retained by the Requests screen.
const MAX_ARTWORK_TEXTURES: usize = 160;
/// Maximum external artwork downloads queued in flight at once.
const MAX_CONCURRENT_ARTWORK: usize = 10;
/// Maximum failed fetch attempts per artwork URL before stopping retries.
const MAX_ARTWORK_RETRIES: u8 = 3;
/// Card poster width/height (2:3 ratio).
const CARD_POSTER_W: f32 = 156.0;
const CARD_POSTER_H: f32 = 234.0;
/// Maximum width of hero copy so bright artwork stays visible on the right.
const HERO_TEXT_MAX_W: f32 = 560.0;

/// Bounded texture cache for external TMDB and MediaCover artwork.
#[derive(Default)]
struct ArtworkCache {
    textures: HashMap<String, egui::TextureHandle>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
    failures: HashMap<String, u8>,
    pending: Vec<(String, String)>,
}

impl std::fmt::Debug for ArtworkCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtworkCache")
            .field("textures", &self.textures.len())
            .field("in_flight", &self.in_flight.len())
            .field("failures", &self.failures.len())
            .field("pending", &self.pending.len())
            .finish()
    }
}

impl Clone for ArtworkCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl ArtworkCache {
    fn texture_or_request(
        &mut self,
        key: &str,
        url: Option<&str>,
    ) -> Option<egui::load::SizedTexture> {
        if let Some(handle) = self.textures.get(key) {
            return Some(egui::load::SizedTexture::new(
                handle.id(),
                handle.size_vec2(),
            ));
        }
        let url = url?;
        if self.in_flight.contains(key)
            || self.in_flight.len() >= MAX_CONCURRENT_ARTWORK
            || self
                .failures
                .get(key)
                .is_some_and(|count| *count >= MAX_ARTWORK_RETRIES)
        {
            return None;
        }
        self.in_flight.insert(key.to_owned());
        self.pending.push((key.to_owned(), url.to_owned()));
        None
    }

    fn store(
        &mut self,
        ctx: &egui::Context,
        key: String,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    ) {
        self.in_flight.remove(&key);
        if width == 0 || height == 0 || rgba.len() != width.saturating_mul(height).saturating_mul(4)
        {
            self.record_failure(&key);
            return;
        }
        self.failures.remove(&key);
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        let handle = ctx.load_texture(
            format!("requests-art:{key}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        if !self.textures.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.textures.insert(key, handle);
        while self.textures.len() > MAX_ARTWORK_TEXTURES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.textures.remove(&oldest);
        }
    }

    fn record_failure(&mut self, key: &str) {
        self.in_flight.remove(key);
        // Failed URLs can be unique on every page, even when no texture is ever loaded.
        if self.failures.len() >= MAX_ARTWORK_TEXTURES
            && !self.failures.contains_key(key)
            && let Some(old) = self.failures.keys().next().cloned()
        {
            self.failures.remove(&old);
        }
        let count = self.failures.entry(key.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn take_pending(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending)
    }

    fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
        self.in_flight.clear();
        self.failures.clear();
        self.pending.clear();
    }
}

/// The seven pages of Requests & Manage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum RequestsTab {
    /// Seerr discovery feeds and search: find a movie or series to request.
    #[default]
    Discover,
    /// Seerr requests already made.
    Requests,
    /// Radarr library.
    Movies,
    /// Sonarr library.
    Series,
    /// Upcoming Radarr movies and Sonarr episodes.
    Calendar,
    /// Missing Radarr movies and Sonarr episodes.
    Wanted,
    /// Combined Radarr and Sonarr download queue.
    Queue,
}

impl RequestsTab {
    pub(crate) const ALL: [Self; 7] = [
        Self::Discover,
        Self::Requests,
        Self::Movies,
        Self::Series,
        Self::Calendar,
        Self::Wanted,
        Self::Queue,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Discover => "Discover",
            Self::Requests => "Requests",
            Self::Movies => "Movies",
            Self::Series => "Series",
            Self::Calendar => "Calendar",
            Self::Wanted => "Wanted",
            Self::Queue => "Queue",
        }
    }

    /// Whether the services this tab reads are configured.
    pub(crate) fn available(self, services: ServiceConfig) -> bool {
        match self {
            Self::Discover | Self::Requests => services.configured(Service::Seerr),
            Self::Movies => services.configured(Service::Radarr),
            Self::Series => services.configured(Service::Sonarr),
            Self::Calendar | Self::Wanted | Self::Queue => {
                services.configured(Service::Radarr) || services.configured(Service::Sonarr)
            }
        }
    }

    /// What the empty panel says while the tab's service has no key.
    fn setup_prompt(self) -> (&'static str, &'static str) {
        match self {
            Self::Discover => (
                "Connect Seerr",
                "Discover upcoming releases and request movies and shows.",
            ),
            Self::Requests => (
                "Connect Seerr",
                "Track requests and see when titles become available.",
            ),
            Self::Movies => ("Connect Radarr", "Browse and manage your movies."),
            Self::Series => ("Connect Sonarr", "Browse your series and track episodes."),
            Self::Calendar => (
                "Connect Radarr or Sonarr",
                "See movie releases and upcoming episodes by date.",
            ),
            Self::Wanted => (
                "Connect Radarr or Sonarr",
                "Find movies and episodes missing from your library.",
            ),
            Self::Queue => (
                "Connect Radarr or Sonarr",
                "Follow downloads and check their progress.",
            ),
        }
    }

    /// The tab after this one, wrapping at the end.
    #[cfg(test)]
    pub(crate) fn next_in_order(self) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    /// The tab before this one, wrapping at the start.
    #[cfg(test)]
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
    #[cfg(test)]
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
    stream_addon: ConfigIndicator,
}

impl ServiceConfig {
    /// `true` means a key is present. The key itself is never passed here.
    #[cfg(test)]
    pub(crate) fn new(seerr: bool, radarr: bool, sonarr: bool) -> Self {
        Self {
            seerr: seerr.into(),
            radarr: radarr.into(),
            sonarr: sonarr.into(),
            stream_addon: ConfigIndicator::NotConfigured,
        }
    }

    pub(crate) fn stream_addon_configured(self) -> bool {
        self.stream_addon.is_configured()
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

    #[cfg(test)]
    pub(crate) fn any(self) -> bool {
        Service::ALL
            .into_iter()
            .any(|service| self.configured(service))
    }

    /// One redacted line per service, for the header.
    #[cfg(test)]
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

    #[cfg(test)]
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    #[cfg(test)]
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

    #[cfg(test)]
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

/// Movie and episode results for either the calendar or missing media.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ReleaseSnapshot {
    pub(crate) movies: Vec<RadarrMovie>,
    pub(crate) episodes: Vec<SonarrCalendarEpisode>,
    pub(crate) radarr_status: QueueStatus,
    pub(crate) sonarr_status: QueueStatus,
}

impl ReleaseSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.movies.is_empty() && self.episodes.is_empty()
    }

    pub(crate) fn failure_notice(&self) -> Option<String> {
        let reasons: Vec<&str> = [&self.radarr_status, &self.sonarr_status]
            .into_iter()
            .filter_map(QueueStatus::reason)
            .collect();
        if reasons.is_empty() {
            return None;
        }
        Some(reasons.join("; "))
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
    #[cfg(test)]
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
    #[cfg(test)]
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

/// Live state of the Radarr or Sonarr item matched to a Seerr request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrLiveState {
    Downloading,
    Importing,
    Queued,
    OnDisk,
    Monitored,
    InLibrary,
    Unmonitored,
}

/// Correlated Radarr/Sonarr status for one Seerr request, plus where to jump.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RequestArrInsight {
    pub(crate) source: QueueSource,
    pub(crate) state: ArrLiveState,
    /// Clamped fraction in `0.0..=1.0` when the state reports progress.
    pub(crate) progress: Option<f32>,
    /// Optional download queue ETA label.
    pub(crate) eta: Option<String>,
    /// Optional queue status or tracked-download state label.
    pub(crate) status_label: Option<String>,
    /// Optional `YYYY-MM-DD` release date for a monitored movie.
    pub(crate) release_date: Option<String>,
    /// Sonarr episode counts as `(on disk, total)`.
    pub(crate) episode_stats: Option<(u64, u64)>,
    pub(crate) target_tab: RequestsTab,
    pub(crate) prefill_query: String,
}

impl RequestArrInsight {
    pub(crate) fn jump_label(&self) -> &'static str {
        match self.target_tab {
            RequestsTab::Movies => "Open in Movies",
            RequestsTab::Series => "Open in Series",
            RequestsTab::Queue => "View Queue",
            _ => "Open",
        }
    }

    pub(crate) fn badge_text(&self) -> String {
        match self.state {
            ArrLiveState::Downloading => {
                let mut text = format!(
                    "Downloading {}%",
                    progress_percent(self.progress.unwrap_or(0.0))
                );
                if let Some(eta) = self
                    .eta
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    text.push_str(&format!(" \u{00b7} {eta}"));
                } else if let Some(status) = self
                    .status_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .filter(|value| !value.eq_ignore_ascii_case("downloading"))
                {
                    text.push_str(&format!(" \u{00b7} {status}"));
                }
                text
            }
            ArrLiveState::Importing => "Importing".to_owned(),
            ArrLiveState::Queued => "Queued".to_owned(),
            ArrLiveState::OnDisk => format!("In {} \u{00b7} On Disk", self.source.label()),
            ArrLiveState::Monitored => match self
                .release_date
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                Some(date) => format!("Monitored \u{00b7} Releases {date}"),
                None => format!("Monitored in {}", self.source.label()),
            },
            ArrLiveState::InLibrary => {
                let base = format!("In {}", self.source.label());
                match self.episode_stats {
                    Some((have, total)) if total > 0 => {
                        format!("{base} \u{00b7} {have}/{total} eps")
                    }
                    _ => base,
                }
            }
            ArrLiveState::Unmonitored => {
                format!("In {} \u{00b7} Unmonitored", self.source.label())
            }
        }
    }
}

/// Lowercase alphanumeric title key bounded to the display title limit.
fn normalize_title_key(text: &str) -> String {
    text.chars()
        .take(MAX_TITLE_CHARS)
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_title_year(text: Option<&str>) -> Option<i32> {
    let trimmed = text?.trim();
    let digits: String = trimmed
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .take(4)
        .collect();
    if digits.len() != 4 {
        return None;
    }
    digits.parse::<i32>().ok()
}

fn year_compatible(request_year: Option<i32>, candidate_year: i64) -> bool {
    match (request_year, candidate_year > 0) {
        (Some(year), true) => i64::from(year) == candidate_year,
        _ => true,
    }
}

fn request_title_key(request: &SeerrRequestResponse) -> Option<(String, Option<i32>)> {
    let title = normalize_title_key(request.title.as_deref()?.trim());
    if title.is_empty() {
        return None;
    }
    Some((title, parse_title_year(request.year.as_deref())))
}

fn find_radarr_movie<'a>(
    request: &SeerrRequestResponse,
    movies: &'a [RadarrMovie],
) -> Option<&'a RadarrMovie> {
    let requested_id = request
        .media
        .as_ref()
        .and_then(|media| media.tmdb_id)
        .filter(|id| *id > 0);
    if let Some(tmdb_id) = requested_id
        && let Some(movie) = movies.iter().find(|movie| movie.tmdb_id == tmdb_id)
    {
        return Some(movie);
    }
    let (title, year) = request_title_key(request)?;
    movies.iter().find(|movie| {
        (requested_id.is_none() || movie.tmdb_id <= 0)
            && normalize_title_key(&movie.title) == title
            && year_compatible(year, i64::from(movie.year))
    })
}

fn find_sonarr_series<'a>(
    request: &SeerrRequestResponse,
    series: &'a [SonarrSeries],
) -> Option<&'a SonarrSeries> {
    // Sonarr's API type carries TVDB and IMDb ids, not TMDB; TVDB is the
    // primary id when Seerr provides it.
    let requested_id = request
        .media
        .as_ref()
        .and_then(|media| media.tvdb_id)
        .filter(|id| *id > 0);
    if let Some(tvdb_id) = requested_id
        && let Some(found) = series.iter().find(|series| series.tvdb_id == tvdb_id)
    {
        return Some(found);
    }
    let (title, year) = request_title_key(request)?;
    series.iter().find(|series| {
        (requested_id.is_none() || series.tvdb_id <= 0)
            && normalize_title_key(&series.title) == title
            && year_compatible(year, series.year)
    })
}

fn bounded_label(text: &str, max_chars: usize) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| shorten_chars(trimmed, max_chars))
}

fn prefill_text(preferred: &str, fallback: &str) -> String {
    let chosen = if preferred.trim().is_empty() {
        fallback.trim()
    } else {
        preferred.trim()
    };
    chosen.chars().take(MAX_SEARCH_CHARS).collect()
}

fn radarr_release_date(movie: &RadarrMovie) -> Option<String> {
    [
        &movie.digital_release,
        &movie.physical_release,
        &movie.in_cinemas,
    ]
    .into_iter()
    .map(|value| value.trim())
    .find(|value| valid_iso_date(value))
    .and_then(|value| value.get(..10))
    .map(str::to_owned)
}

fn valid_iso_date(text: &str) -> bool {
    text.len() >= 10
        && text.as_bytes().get(..10).is_some_and(|bytes| {
            bytes.iter().enumerate().all(|(index, byte)| match index {
                4 | 7 => *byte == b'-',
                _ => byte.is_ascii_digit(),
            })
        })
}

fn queue_live_state(status: &str, tracked_state: &str) -> ArrLiveState {
    let status_key = status.trim().to_ascii_lowercase();
    let tracked_key = tracked_state.trim().to_ascii_lowercase();
    if matches!(status_key.as_str(), "queued" | "delay")
        || matches!(tracked_key.as_str(), "queued" | "delay")
        || tracked_key.contains("unavailable")
    {
        return ArrLiveState::Queued;
    }
    if tracked_key.starts_with("import") || status_key == "completed" {
        return ArrLiveState::Importing;
    }
    ArrLiveState::Downloading
}

fn queue_item_insight(
    source: QueueSource,
    queue_title: &str,
    status: &str,
    tracked_state: &str,
    progress: f32,
    time_left: &str,
    fallback_title: &str,
) -> RequestArrInsight {
    let progress = clamp_progress(f64::from(progress));
    let status_label = [tracked_state.trim(), status.trim()]
        .into_iter()
        .find(|value| !value.is_empty())
        .and_then(|value| bounded_label(value, 40));
    RequestArrInsight {
        source,
        state: queue_live_state(status, tracked_state),
        progress: Some(progress),
        eta: bounded_label(time_left, 24),
        status_label,
        release_date: None,
        episode_stats: None,
        target_tab: RequestsTab::Queue,
        prefill_query: prefill_text(queue_title, fallback_title),
    }
}

fn resolve_radarr_insight(
    request: &SeerrRequestResponse,
    radarr_movies: &[RadarrMovie],
    radarr_queue: &[RadarrQueueItem],
) -> Option<RequestArrInsight> {
    let movie = find_radarr_movie(request, radarr_movies);
    let fallback_title = request.title.as_deref().unwrap_or_default();
    if let Some(movie) = movie.filter(|m| m.id > 0)
        && let Some(item) = radarr_queue.iter().find(|q| q.movie_id == movie.id)
    {
        return Some(queue_item_insight(
            QueueSource::Radarr,
            item.title.as_str(),
            item.status.as_str(),
            item.tracked_download_state.as_str(),
            clamp_progress(item.progress_fraction()),
            item.timeleft.as_str(),
            fallback_title,
        ));
    }
    let movie = movie?;
    let base = RequestArrInsight {
        source: QueueSource::Radarr,
        state: ArrLiveState::InLibrary,
        progress: None,
        eta: None,
        status_label: None,
        release_date: None,
        episode_stats: None,
        target_tab: RequestsTab::Movies,
        prefill_query: prefill_text(&movie.title, fallback_title),
    };
    if movie.has_file {
        return Some(RequestArrInsight {
            state: ArrLiveState::OnDisk,
            ..base
        });
    }
    if !movie.monitored {
        return Some(RequestArrInsight {
            state: ArrLiveState::Unmonitored,
            ..base
        });
    }
    Some(RequestArrInsight {
        state: ArrLiveState::Monitored,
        release_date: radarr_release_date(movie),
        ..base
    })
}

fn resolve_sonarr_insight(
    request: &SeerrRequestResponse,
    sonarr_series: &[SonarrSeries],
    sonarr_queue: &[SonarrQueueItem],
) -> Option<RequestArrInsight> {
    let series = find_sonarr_series(request, sonarr_series);
    let fallback_title = request.title.as_deref().unwrap_or_default();
    if let Some(series) = series.filter(|s| s.id > 0)
        && let Some(item) = sonarr_queue.iter().find(|q| q.series_id == series.id)
    {
        return Some(queue_item_insight(
            QueueSource::Sonarr,
            item.title.as_str(),
            item.status.as_str(),
            item.tracked_download_state.as_str(),
            clamp_progress(item.progress_fraction()),
            item.timeleft.as_str(),
            fallback_title,
        ));
    }
    let series = series?;
    let stats = series.statistics;
    let episode_stats =
        (stats.episode_count > 0).then_some((stats.episode_file_count, stats.episode_count));
    let progress = episode_stats.map(|_| clamp_progress(stats.completion_fraction()));
    Some(RequestArrInsight {
        source: QueueSource::Sonarr,
        state: ArrLiveState::InLibrary,
        progress,
        eta: None,
        status_label: None,
        release_date: None,
        episode_stats,
        target_tab: RequestsTab::Series,
        prefill_query: prefill_text(&series.title, fallback_title),
    })
}

/// Correlate one Seerr request with the already-loaded Radarr/Sonarr lists.
///
/// TMDB ids win for movies and TVDB ids for series when both sides carry one;
/// otherwise titles match after lowercase alphanumeric normalization, with
/// the request year checked when either side has one.
pub(crate) fn resolve_request_arr_insight(
    request: &SeerrRequestResponse,
    radarr_movies: &[RadarrMovie],
    radarr_queue: &[RadarrQueueItem],
    sonarr_series: &[SonarrSeries],
    sonarr_queue: &[SonarrQueueItem],
) -> Option<RequestArrInsight> {
    let kind = request
        .media_kind()
        .map(|kind| kind.trim().to_ascii_lowercase());
    match kind.as_deref() {
        Some("movie") => resolve_radarr_insight(request, radarr_movies, radarr_queue),
        Some("tv" | "series") => resolve_sonarr_insight(request, sonarr_series, sonarr_queue),
        _ => None,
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

/// Media kind for an external stream addon stream lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamMediaType {
    Movie,
    Series,
}

/// Launch payload for a direct HTTP/HTTPS external external stream.
/// Upstream URL is zeroized and redacted in `Debug`.
#[derive(Clone)]
pub(crate) struct ExternalStreamLaunch {
    pub(crate) title: String,
    pub(crate) url: zeroize::Zeroizing<String>,
    pub(crate) headers: Vec<(String, zeroize::Zeroizing<String>)>,
}

impl std::fmt::Debug for ExternalStreamLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalStreamLaunch")
            .field("title", &self.title)
            .field("url", &"<redacted>")
            .field("header_count", &self.headers.len())
            .finish()
    }
}

/// One torrent release ready to stream via the local loopback torrent engine.
/// Magnet URIs / infoHashes are zeroized and redacted in `Debug`.
#[derive(Clone)]
pub(crate) struct TorrentReleaseRow {
    pub(crate) title: String,
    pub(crate) indexer: String,
    pub(crate) size_label: String,
    pub(crate) seeders: u32,
    pub(crate) magnet_or_hash: zeroize::Zeroizing<String>,
}

impl std::fmt::Debug for TorrentReleaseRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TorrentReleaseRow")
            .field("title", &self.title)
            .field("indexer", &self.indexer)
            .field("size_label", &self.size_label)
            .field("seeders", &self.seeders)
            .field("magnet_or_hash", &"[REDACTED]")
            .finish()
    }
}

/// Redacted torrent launch payload preserving explicit file index selection.
#[derive(Clone)]
pub(crate) struct TorrentStreamLaunch {
    pub(crate) title: String,
    pub(crate) magnet_or_hash: zeroize::Zeroizing<String>,
    pub(crate) file_idx: Option<u32>,
}

impl std::fmt::Debug for TorrentStreamLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TorrentStreamLaunch")
            .field("title", &self.title)
            .field("magnet_or_hash", &"[REDACTED]")
            .field("file_idx", &self.file_idx)
            .finish()
    }
}

/// Active stream-picker panel state for a torrent release or addon lookup.
#[derive(Clone, Debug, Default)]
pub(crate) struct StreamPickerState {
    reveal: bool,
    pub(crate) title: String,
    pub(crate) streams: LoadState<Vec<StreamAddonStream>>,
    pub(crate) releases: LoadState<Vec<TorrentReleaseRow>>,
    pub(crate) selected_notice: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) pending_launch: Option<ExternalStreamLaunch>,
    pub(crate) pending_torrent: Option<TorrentStreamLaunch>,
    pub(crate) file_idx_input: String,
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
    LoadStreams {
        media_type: StreamMediaType,
        imdb_id: String,
        title: String,
        season: Option<u32>,
        episode: Option<u32>,
    },
    FindMovieTorrents {
        movie_id: i64,
        title: String,
    },
    FindEpisodeTorrents {
        episode_id: i64,
        title: String,
    },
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
            Self::LoadStreams { .. } => "Stream now",
            Self::FindMovieTorrents { .. } | Self::FindEpisodeTorrents { .. } => "Find Torrents",
        }
    }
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
    discover_feed: SeerrDiscoverFeed,
    selected_discover: Option<usize>,
    artwork: ArtworkCache,
    discover: LoadState<Vec<SeerrSearchResult>>,
    /// Lowercased title and overview, parallel to the loaded rows.
    discover_search: Vec<(String, String)>,
    /// Indices of the rows matching the query, capped at [`MAX_ROWS`].
    discover_visible: Vec<usize>,
    requests: LoadState<Vec<SeerrRequestResponse>>,
    request_insights: Vec<Option<RequestArrInsight>>,
    movies: LoadState<Vec<RadarrMovie>>,
    /// Lowercased titles, parallel to the loaded rows.
    movies_search: Vec<String>,
    movies_visible: Vec<usize>,
    series: LoadState<Vec<SonarrSeries>>,
    /// Lowercased series titles, parallel to the loaded rows.
    series_search: Vec<String>,
    /// Matching shows. Collapsed seasons never consume the card budget.
    series_visible: Vec<usize>,
    /// Sonarr series IDs whose season drawer is currently expanded.
    expanded_series: HashSet<i64>,
    calendar: LoadState<ReleaseSnapshot>,
    calendar_month: Option<(i32, u32)>,
    calendar_selected_day: Option<u32>,
    wanted: LoadState<ReleaseSnapshot>,
    queue: LoadState<QueueSnapshot>,
    /// Sorted, clamped queue rows built once per response.
    queue_rows: Vec<QueueRow>,
    /// Active external stream picker overlay, if open.
    stream_picker: Option<StreamPickerState>,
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
            discover_feed: SeerrDiscoverFeed::Trending,
            selected_discover: None,
            artwork: ArtworkCache::default(),
            discover: LoadState::NotLoaded,
            discover_search: Vec::new(),
            discover_visible: Vec::new(),
            requests: LoadState::NotLoaded,
            request_insights: Vec::new(),
            movies: LoadState::NotLoaded,
            movies_search: Vec::new(),
            movies_visible: Vec::new(),
            series: LoadState::NotLoaded,
            series_search: Vec::new(),
            series_visible: Vec::new(),
            expanded_series: HashSet::new(),
            calendar: LoadState::NotLoaded,
            calendar_month: None,
            calendar_selected_day: None,
            wanted: LoadState::NotLoaded,
            queue: LoadState::NotLoaded,
            queue_rows: Vec::new(),
            stream_picker: None,
            retry: None,
        }
    }
}

impl MediaRequestsState {
    #[cfg(test)]
    pub(crate) fn with_services(services: ServiceConfig) -> Self {
        Self {
            services,
            ..Self::default()
        }
    }

    pub(crate) fn services(&self) -> ServiceConfig {
        self.services
    }

    /// Record whether the optional external stream addon is configured.
    pub(crate) fn set_stream_addon(&mut self, configured: bool) {
        self.services.stream_addon = ConfigIndicator::from(configured);
    }

    pub(crate) fn begin_stream_lookup(&mut self, title: String) {
        self.stream_picker = Some(StreamPickerState {
            title,
            reveal: true,
            streams: LoadState::Loading,
            releases: LoadState::Loading,
            ..Default::default()
        });
    }

    pub(crate) fn set_stream_results(&mut self, title: String, streams: Vec<StreamAddonStream>) {
        self.stream_picker = Some(StreamPickerState {
            title,
            reveal: self
                .stream_picker
                .as_ref()
                .is_none_or(|picker| picker.reveal),
            streams: LoadState::Loaded(streams),
            ..Default::default()
        });
    }

    pub(crate) fn set_release_results(&mut self, title: String, releases: Vec<TorrentReleaseRow>) {
        self.stream_picker = Some(StreamPickerState {
            title,
            reveal: self
                .stream_picker
                .as_ref()
                .is_none_or(|picker| picker.reveal),
            releases: LoadState::Loaded(releases),
            ..Default::default()
        });
    }

    pub(crate) fn fail_stream_lookup(&mut self, message: String) {
        let Some(picker) = self.stream_picker.as_mut() else {
            return;
        };
        picker.streams = LoadState::NotLoaded;
        picker.releases = LoadState::NotLoaded;
        picker.error = Some(message);
    }

    pub(crate) fn has_stream_picker(&self) -> bool {
        self.stream_picker.is_some()
    }

    #[cfg(test)]
    pub(crate) fn stream_picker_release_count(&self) -> Option<usize> {
        self.stream_picker
            .as_ref()
            .and_then(|picker| match &picker.releases {
                LoadState::Loaded(rows) => Some(rows.len()),
                _ => None,
            })
    }

    #[cfg(test)]
    pub(crate) fn stream_picker_error(&self) -> Option<&str> {
        self.stream_picker
            .as_ref()
            .and_then(|picker| picker.error.as_deref())
    }

    pub(crate) fn take_torrent_stream_launch(&mut self) -> Option<TorrentStreamLaunch> {
        self.stream_picker
            .as_mut()
            .and_then(|picker| picker.pending_torrent.take())
    }

    pub(crate) fn take_external_stream_launch(&mut self) -> Option<ExternalStreamLaunch> {
        self.stream_picker
            .as_mut()
            .and_then(|picker| picker.pending_launch.take())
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

    pub(crate) fn calendar_month(&self) -> (i32, u32) {
        self.calendar_month
            .unwrap_or_else(crate::worker::media_requests::current_calendar_month)
    }

    pub(crate) fn tab(&self) -> RequestsTab {
        self.tab
    }

    pub(crate) fn select_tab(&mut self, tab: RequestsTab) {
        if self.tab != tab {
            self.stream_picker = None;
        }
        self.tab = tab;
    }

    #[cfg(test)]
    pub(crate) fn next_tab(&mut self) {
        self.tab = self.tab.next_in_order();
    }

    #[cfg(test)]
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

    /// Switch to a matched Radarr/Sonarr tab and filter to that title.
    pub(crate) fn jump_to_arr(&mut self, tab: RequestsTab, query: &str) {
        self.select_tab(tab);
        self.set_query(query);
    }

    pub(crate) fn discover_feed(&self) -> SeerrDiscoverFeed {
        self.discover_feed
    }

    /// Switch the active curated Seerr feed, clearing any search query and resetting to page 1.
    pub(crate) fn set_discover_feed(&mut self, feed: SeerrDiscoverFeed) {
        self.discover_feed = feed;
        self.query = SearchQuery::default();
        self.page = 1;
        self.selected_discover = None;
    }

    pub(crate) fn take_artwork_requests(&mut self) -> Vec<(String, String)> {
        self.artwork.take_pending()
    }

    #[cfg(test)]
    pub(crate) fn has_artwork_for_test(&self, key: &str) -> bool {
        self.artwork.textures.contains_key(key)
    }

    pub(crate) fn store_artwork(
        &mut self,
        ctx: &egui::Context,
        key: String,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    ) {
        self.artwork.store(ctx, key, width, height, rgba);
    }

    pub(crate) fn record_artwork_failure(&mut self, key: &str) {
        self.artwork.record_failure(key);
    }

    /// Drop Discover rows and search cache so a cleared query never shows stale results.
    pub(crate) fn clear_discover_results(&mut self) {
        self.discover = LoadState::NotLoaded;
        self.discover_search.clear();
        self.discover_visible.clear();
        self.selected_discover = None;
    }

    /// Drop loaded rows across every tab when replacing or disconnecting service clients.
    pub(crate) fn clear_all_rows(&mut self) {
        self.clear_discover_results();
        self.artwork.clear();
        self.requests = LoadState::NotLoaded;
        self.request_insights.clear();
        self.movies = LoadState::NotLoaded;
        self.movies_search.clear();
        self.movies_visible.clear();
        self.series = LoadState::NotLoaded;
        self.series_search.clear();
        self.series_visible.clear();
        self.expanded_series.clear();
        self.calendar = LoadState::NotLoaded;
        self.wanted = LoadState::NotLoaded;
        self.queue = LoadState::NotLoaded;
        self.queue_rows.clear();
        self.stream_picker = None;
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
            RequestsTab::Calendar => self.calendar = LoadState::Loading,
            RequestsTab::Wanted => self.wanted = LoadState::Loading,
            RequestsTab::Queue => self.queue = LoadState::Loading,
        }
    }

    pub(crate) fn fail_load(&mut self, tab: RequestsTab) {
        match tab {
            RequestsTab::Discover => self.discover = LoadState::Failed,
            RequestsTab::Requests => self.requests = LoadState::Failed,
            RequestsTab::Movies => self.movies = LoadState::Failed,
            RequestsTab::Series => self.series = LoadState::Failed,
            RequestsTab::Calendar => self.calendar = LoadState::Failed,
            RequestsTab::Wanted => self.wanted = LoadState::Failed,
            RequestsTab::Queue => self.queue = LoadState::Failed,
        }
    }

    pub(crate) fn set_discover(&mut self, rows: Vec<SeerrSearchResult>) {
        self.discover_search = rows.iter().map(discover_search_text).collect();
        self.discover = LoadState::Loaded(rows);
        self.rebuild_discover_visible();
    }

    pub(crate) fn set_requests(
        &mut self,
        rows: Vec<SeerrRequestResponse>,
        insights: Vec<Option<RequestArrInsight>>,
    ) {
        self.request_insights = insights;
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
        self.expanded_series
            .retain(|id| rows.iter().any(|row| row.id == *id));
        self.series = LoadState::Loaded(rows);
        self.rebuild_series_visible();
    }

    pub(crate) fn set_calendar(&mut self, calendar: ReleaseSnapshot) {
        self.calendar = LoadState::Loaded(calendar);
    }

    pub(crate) fn set_wanted(&mut self, wanted: ReleaseSnapshot) {
        self.wanted = LoadState::Loaded(wanted);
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
        Self::filter_titles(&self.query, &self.movies_search, &mut self.movies_visible);
    }

    fn rebuild_series_visible(&mut self) {
        Self::filter_titles(&self.query, &self.series_search, &mut self.series_visible);
    }

    fn filter_titles(query: &SearchQuery, titles: &[String], visible: &mut Vec<usize>) {
        visible.clear();
        visible.extend(
            titles
                .iter()
                .enumerate()
                .filter_map(|(index, title)| query.matches_lower(title).then_some(index))
                .take(MAX_ROWS),
        );
    }

    #[cfg(test)]
    pub(crate) fn discover(&self) -> &LoadState<Vec<SeerrSearchResult>> {
        &self.discover
    }

    #[cfg(test)]
    pub(crate) fn movies(&self) -> &LoadState<Vec<RadarrMovie>> {
        &self.movies
    }

    pub(crate) fn queue(&self) -> &LoadState<QueueSnapshot> {
        &self.queue
    }

    /// Seerr hits matching the search text, capped at [`MAX_ROWS`].
    #[cfg(test)]
    pub(crate) fn visible_discover(&self) -> Vec<&SeerrSearchResult> {
        let rows = self.discover.rows();
        self.discover_visible
            .iter()
            .filter_map(|index| rows.get(*index))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn visible_movies(&self) -> Vec<&RadarrMovie> {
        let rows = self.movies.rows();
        self.movies_visible
            .iter()
            .filter_map(|index| rows.get(*index))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn request_rows(&self) -> Vec<&SeerrRequestResponse> {
        self.requests.rows().iter().take(MAX_ROWS).collect()
    }

    #[cfg(test)]
    pub(crate) fn series_rows(&self) -> Vec<&SonarrSeries> {
        let rows = self.series.rows();
        self.series_visible
            .iter()
            .filter_map(|&index| rows.get(index))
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

    pub(crate) fn queue_refresh_action(&self) -> Option<MediaRequestsAction> {
        (self.services.configured(Service::Radarr) || self.services.configured(Service::Sonarr))
            .then_some(MediaRequestsAction::RefreshQueue)
    }
}

impl ServiceConfig {
    /// Actions the Discover row offers. Empty without a Seerr key or a usable
    /// media id, and for hits that are already requested.
    pub(crate) fn discover_actions(&self, result: &SeerrSearchResult) -> Vec<MediaRequestsAction> {
        if !self.configured(Service::Seerr) || result.id <= 0 {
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
        if !self.configured(Service::Radarr) || movie.id <= 0 {
            return Vec::new();
        }
        let mut actions = vec![
            MediaRequestsAction::ToggleMovieMonitored {
                movie_id: movie.id,
                monitored: !movie.monitored,
            },
            MediaRequestsAction::SearchMovie { movie_id: movie.id },
        ];
        if !movie.has_file {
            actions.push(MediaRequestsAction::FindMovieTorrents {
                movie_id: movie.id,
                title: movie.title.clone(),
            });
        }
        if self.stream_addon_configured()
            && !movie.has_file
            && let Some(imdb_id) = movie
                .imdb_id
                .as_deref()
                .map(str::trim)
                .filter(|id| id.starts_with("tt"))
        {
            actions.push(MediaRequestsAction::LoadStreams {
                media_type: StreamMediaType::Movie,
                imdb_id: imdb_id.to_owned(),
                title: movie.title.clone(),
                season: None,
                episode: None,
            });
        }
        actions
    }

    pub(crate) fn series_actions(&self, series: &SonarrSeries) -> Vec<MediaRequestsAction> {
        if !self.configured(Service::Sonarr) || series.id <= 0 {
            return Vec::new();
        }
        let mut actions = vec![MediaRequestsAction::ToggleSeriesMonitored {
            series_id: series.id,
            monitored: !series.monitored,
        }];
        if self.stream_addon_configured()
            && let Some(imdb_id) = series
                .imdb_id
                .as_deref()
                .map(str::trim)
                .filter(|id| id.starts_with("tt"))
        {
            actions.push(MediaRequestsAction::LoadStreams {
                media_type: StreamMediaType::Series,
                imdb_id: imdb_id.to_owned(),
                title: series.title.clone(),
                season: Some(1),
                episode: Some(1),
            });
        }
        actions
    }

    pub(crate) fn season_actions(
        &self,
        series: &SonarrSeries,
        season: &SonarrSeason,
    ) -> Vec<MediaRequestsAction> {
        if !self.configured(Service::Sonarr) || series.id <= 0 || season.season_number < 0 {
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

/// Header actions returned alongside item actions from [`show`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RequestsChrome {
    pub(crate) open_service_connections: bool,
    pub(crate) dismiss_notice: bool,
}

fn status_tone(status: SeerrMediaStatus, colors: Palette) -> Color32 {
    match status {
        SeerrMediaStatus::Available => colors.success,
        SeerrMediaStatus::Processing => colors.warning,
        SeerrMediaStatus::Pending => colors.accent,
        SeerrMediaStatus::PartiallyAvailable => {
            if colors.background.r() > 128 {
                Color32::from_rgb(0x0F, 0x76, 0x6E)
            } else {
                Color32::from_rgb(0x2D, 0xD4, 0xBF)
            }
        }
        SeerrMediaStatus::Unknown => colors.muted,
    }
}

fn compact_status_label(status: SeerrMediaStatus) -> &'static str {
    match status {
        SeerrMediaStatus::Unknown => "Not requested",
        SeerrMediaStatus::Pending => "Pending",
        SeerrMediaStatus::Processing => "Processing",
        SeerrMediaStatus::PartiallyAvailable => "Partial",
        SeerrMediaStatus::Available => "Available",
    }
}

fn pill_badge(ui: &mut Ui, label: &str, tone: Color32, filled: bool) {
    let (bg, fg, stroke) = if filled {
        (tone, theme::readable_on(tone), Stroke::NONE)
    } else {
        (
            tone.gamma_multiply(0.16),
            tone,
            Stroke::new(1.0, tone.gamma_multiply(0.32)),
        )
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).color(fg).strong().size(11.0));
        });
}

fn arr_insight_tone(state: ArrLiveState, colors: Palette) -> Color32 {
    match state {
        ArrLiveState::Downloading | ArrLiveState::Importing | ArrLiveState::Monitored => {
            colors.accent
        }
        ArrLiveState::Queued => colors.warning,
        ArrLiveState::OnDisk | ArrLiveState::InLibrary => colors.success,
        ArrLiveState::Unmonitored => colors.muted,
    }
}

fn request_arr_insight_row(ui: &mut Ui, insight: &RequestArrInsight, colors: Palette) {
    let tone = arr_insight_tone(insight.state, colors);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        pill_badge(ui, &insight.badge_text(), tone, false);
        if insight.state == ArrLiveState::Downloading
            && let Some(progress) = insight.progress
        {
            paint_progress_bar(ui, 84.0, progress, tone, colors);
        }
    });
}

fn jump_pill(ui: &mut Ui, label: &str, colors: Palette) -> bool {
    ui.add(
        egui::Button::new(RichText::new(label).color(colors.text).size(11.5))
            .fill(colors.surface())
            .stroke(colors.rim())
            .corner_radius(CornerRadius::same(12))
            .min_size(Vec2::new(0.0, 24.0)),
    )
    .clicked()
}

fn action_pill(ui: &mut Ui, label: &str, primary: bool, colors: Palette) -> bool {
    let (fill, fg, stroke) = if primary {
        (
            colors.accent,
            theme::readable_on(colors.accent),
            Stroke::NONE,
        )
    } else {
        (colors.panel, colors.text, Stroke::new(1.0, colors.divider))
    };
    ui.add(
        egui::Button::new(RichText::new(label).color(fg).size(12.0))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(14))
            .min_size(Vec2::new(0.0, 28.0)),
    )
    .clicked()
}

fn hero_primary_cta(ui: &mut Ui, label: &str) -> bool {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .color(Color32::from_rgb(0x11, 0x11, 0x14))
                .strong()
                .size(13.5),
        )
        .fill(Color32::WHITE)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(18))
        .min_size(Vec2::new(148.0, 36.0)),
    )
    .clicked()
}

fn paint_progress_bar(ui: &mut Ui, width: f32, fraction: f32, tint: Color32, colors: Palette) {
    let clamped = fraction.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(24.0), 6.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(3),
        colors.divider.gamma_multiply(0.75),
    );
    if clamped > 0.0 {
        let fill_w = (rect.width() * clamped).max(6.0).min(rect.width());
        let fill = egui::Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(fill, CornerRadius::same(3), tint);
    }
}

const CARD_PADDING: i8 = 14;
const CARD_FRAME_WIDTH: f32 = 2.0 * (CARD_PADDING as f32 + 1.0);

fn card_frame(colors: Palette, pad_v: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(CARD_PADDING, pad_v))
}

fn tab_count(state: &MediaRequestsState, tab: RequestsTab) -> Option<usize> {
    match tab {
        RequestsTab::Requests => state.requests.loaded().map(Vec::len).filter(|n| *n > 0),
        RequestsTab::Movies => state.movies.loaded().map(Vec::len).filter(|n| *n > 0),
        RequestsTab::Series => state.series.loaded().map(Vec::len).filter(|n| *n > 0),
        RequestsTab::Queue => (!state.queue_rows.is_empty()).then_some(state.queue_rows.len()),
        _ => None,
    }
}

fn notice_tone(notice: &str, colors: Palette) -> Color32 {
    let lower = notice.to_ascii_lowercase();
    if lower.contains("fail")
        || lower.contains("error")
        || lower.contains("could not")
        || lower.contains("timed out")
        || lower.contains("denied")
        || lower.contains("rejected")
        || lower.contains("http ")
        || lower.contains("not configured")
    {
        colors.danger
    } else if lower.contains("already requested") {
        colors.warning
    } else {
        colors.success
    }
}

/// Draw the screen and return every action clicked this frame.
pub(crate) fn show(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    notice: Option<&str>,
) -> (Vec<MediaRequestsAction>, RequestsChrome) {
    let mut actions = Vec::new();
    let mut chrome = RequestsChrome::default();

    // Clean editorial header row: title + quiet connected-services subtitle on the left,
    // Service Connections button right-aligned on the same baseline.
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Requests & Manage")
                    .color(colors.text)
                    .strong()
                    .size(28.0),
            );
            ui.add_space(2.0);
            let connected: Vec<&str> = Service::ALL
                .into_iter()
                .filter(|s| state.services().configured(*s))
                .map(Service::label)
                .collect();
            if !connected.is_empty() {
                ui.label(
                    RichText::new(connected.join(" \u{00b7} "))
                        .color(colors.muted)
                        .size(12.5),
                );
            }
        });
        if !state.tab().available(state.services()) {
            return;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let btn = egui::Button::new(
                RichText::new("Service Connections")
                    .color(colors.text)
                    .size(12.5),
            )
            .fill(colors.inset())
            .stroke(Stroke::new(1.0, colors.divider))
            .corner_radius(CornerRadius::same(16))
            .min_size(Vec2::new(0.0, 32.0));
            if ui.add(btn).clicked() {
                chrome.open_service_connections = true;
            }
        });
    });

    if let Some(text) = notice {
        ui.add_space(theme::SPACE_SM);
        let tone = notice_tone(text, colors);
        egui::Frame::new()
            .fill(tone.gamma_multiply(0.12))
            .stroke(Stroke::new(1.0, tone.gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("\u{25cf}").color(tone).size(10.0));
                    ui.label(RichText::new(text).color(colors.text).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Dismiss").color(colors.text).size(11.5),
                                )
                                .fill(colors.inset())
                                .stroke(Stroke::new(1.0, colors.divider))
                                .corner_radius(CornerRadius::same(12)),
                            )
                            .clicked()
                        {
                            chrome.dismiss_notice = true;
                        }
                    });
                });
            });
    }

    ui.add_space(theme::SPACE_MD);

    // Tabs wrap independently of the search field, including in a narrow window.
    let tab = state.tab();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for candidate in RequestsTab::ALL {
            let selected = tab == candidate;
            let text = match tab_count(state, candidate) {
                Some(count) => format!("{}  {count}", candidate.label()),
                None => candidate.label().to_owned(),
            };
            let (fill, fg) = if selected {
                (colors.accent, theme::readable_on(colors.accent))
            } else {
                (Color32::TRANSPARENT, colors.muted)
            };
            let button = egui::Button::new(RichText::new(text).color(fg).strong().size(12.5))
                .fill(fill)
                .stroke(if selected {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0, colors.divider.gamma_multiply(0.6))
                })
                .corner_radius(CornerRadius::same(16))
                .min_size(Vec2::new(0.0, 30.0));
            if ui.add(button).clicked() && !selected {
                state.select_tab(candidate);
            }
        }
    });
    let tab = state.tab();
    ui.add_space(theme::SPACE_SM);
    if !tab.available(state.services()) {
        let (title, message) = tab.setup_prompt();
        super::centered_empty_state(ui, colors, title, message);
        ui.add_space(theme::SPACE_MD);
        ui.vertical_centered(|ui| {
            chrome.open_service_connections = action_pill(ui, "Service Connections", true, colors);
        });
        return (actions, chrome);
    }

    if matches!(
        tab,
        RequestsTab::Discover | RequestsTab::Movies | RequestsTab::Series
    ) {
        ui.horizontal(|ui| search_row(ui, state, colors));
        ui.add_space(theme::SPACE_SM);
    }
    if tab == RequestsTab::Discover {
        discover_feed_and_page_row(ui, state, colors);
        ui.add_space(theme::SPACE_SM);
    }

    stream_picker_panel(ui, state, colors);

    let retry = match tab {
        RequestsTab::Discover => discover_body(ui, state, colors, &mut actions),
        RequestsTab::Requests => requests_body(ui, state, colors),
        RequestsTab::Movies => movies_body(ui, state, colors, &mut actions),
        RequestsTab::Series => series_body(ui, state, colors, &mut actions),
        RequestsTab::Calendar => calendar_body(ui, state, colors, &mut actions),
        RequestsTab::Wanted => wanted_body(ui, state, colors, &mut actions),
        RequestsTab::Queue => queue_body(ui, state, colors, &mut actions),
    };
    if let Some(tab) = retry {
        state.request_retry(tab);
    }

    (actions, chrome)
}

fn stream_picker_panel(ui: &mut Ui, state: &mut MediaRequestsState, colors: Palette) {
    let mut close = false;
    let Some(picker) = state.stream_picker.as_mut() else {
        return;
    };
    // The trigger can be many pages below this panel. Reveal exactly once, even if the
    // worker completes before the first loading frame.
    if std::mem::take(&mut picker.reveal) {
        ui.scroll_to_rect(
            egui::Rect::from_min_size(ui.cursor().min, Vec2::splat(1.)),
            Some(egui::Align::Min),
        );
    }
    egui::Frame::new()
        .fill(colors.inset())
        .stroke(Stroke::new(1.0, colors.divider))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Streams \u{00b7} {}", shorten(&picker.title)))
                        .color(colors.text)
                        .strong()
                        .size(15.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if action_pill(ui, "Close", false, colors) {
                        close = true;
                    }
                });
            });
            ui.label(
                RichText::new(
                    "External addon streams never report watch progress to your Jellyfin server.",
                )
                .color(colors.muted)
                .size(11.5),
            );
            if let Some(error) = &picker.error {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(colors.danger).size(12.5));
            }
            ui.add_space(8.0);
            let mut requested_torrent = None;
            let needs_index = matches!(&picker.releases, LoadState::Loaded(rows) if !rows.is_empty())
                || matches!(&picker.streams, LoadState::Loaded(streams)
                    if streams.iter().take(12).any(|stream| stream.is_torrent() && stream.file_idx.is_none()));
            if needs_index {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("File index for season packs (starts at 0)")
                            .color(colors.muted)
                            .size(12.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut picker.file_idx_input)
                            .id(egui::Id::unique("torrent-file-index"))
                            .desired_width(80.0)
                            .hint_text("auto"),
                    );
                });
                ui.add_space(6.0);
            }
            match &picker.releases {
                LoadState::Loaded(releases) if releases.is_empty() => {
                    ui.label(
                        RichText::new("No torrent releases returned by your indexers.")
                            .color(colors.muted)
                            .size(12.5),
                    );
                }
                LoadState::Loaded(releases) => {
                    for release in releases.iter().take(20) {
                        egui::Frame::new()
                            .fill(colors.surface())
                            .stroke(colors.rim())
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(shorten_chars(&release.title, 76))
                                            .color(colors.text)
                                            .size(12.5),
                                    );
                                    pill_badge(ui, &release.size_label, colors.muted, false);
                                    pill_badge(
                                        ui,
                                        &format!("{} seeders", release.seeders),
                                        if release.seeders > 10 {
                                            colors.success
                                        } else {
                                            colors.warning
                                        },
                                        false,
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if action_pill(ui, "Stream", true, colors) {
                                                requested_torrent =
                                                    Some((release.magnet_or_hash.clone(), None));
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                }
                _ => {}
            }
            match &picker.streams {
                LoadState::Loading => {
                    if !matches!(picker.releases, LoadState::Loaded(_)) {
                        loading(ui);
                    }
                }
                LoadState::Failed => {
                    ui.label(
                        RichText::new("Could not load streams from the configured addon.")
                            .color(colors.danger)
                            .size(12.5),
                    );
                }
                LoadState::NotLoaded => {}
                LoadState::Loaded(streams) if streams.is_empty() => {
                    ui.label(
                        RichText::new("The addon returned no streams for this title.")
                            .color(colors.muted)
                            .size(12.5),
                    );
                }
                LoadState::Loaded(streams) => {
                    for stream in streams.iter().take(12) {
                        egui::Frame::new()
                            .fill(colors.surface())
                            .stroke(colors.rim())
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(shorten_chars(&stream.display_label(), 80))
                                            .color(colors.text)
                                            .size(12.5),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if stream.is_direct_http() {
                                                if action_pill(ui, "Play", true, colors)
                                                    && let Some(raw_url) = stream.url.as_deref()
                                                {
                                                    let headers = stream
                                                        .behavior_hints
                                                        .as_ref()
                                                        .and_then(|h| h.proxy_headers.as_ref())
                                                        .map(|p| {
                                                            p.request
                                                                .iter()
                                                                .map(|(k, v)| (k.clone(), v.clone()))
                                                                .collect()
                                                        })
                                                        .unwrap_or_default();
                                                    picker.pending_launch =
                                                        Some(ExternalStreamLaunch {
                                                            title: picker.title.clone(),
                                                            url: zeroize::Zeroizing::new(
                                                                raw_url.trim().to_owned(),
                                                            ),
                                                            headers,
                                                        });
                                                    picker.selected_notice = Some(
                                                        "Starting local playback relay\u{2026}"
                                                            .to_owned(),
                                                    );
                                                }
                                            } else if stream.is_torrent()
                                                && action_pill(ui, "Stream", true, colors)
                                                && let Some(hash) = stream.info_hash.as_ref()
                                            {
                                                requested_torrent =
                                                    Some((hash.clone(), stream.file_idx));
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                }
            }
            if let Some((magnet_or_hash, supplied_index)) = requested_torrent {
                let raw_index = picker.file_idx_input.trim();
                let index = match supplied_index {
                    Some(index) => Ok(Some(index)),
                    None if raw_index.is_empty() => Ok(None),
                    None => raw_index.parse::<u32>().map(Some),
                };
                match index {
                    Ok(file_idx) => {
                        picker.pending_torrent = Some(TorrentStreamLaunch {
                            title: picker.title.clone(),
                            magnet_or_hash,
                            file_idx,
                        });
                        picker.selected_notice =
                            Some("Starting Jetfin torrent stream\u{2026}".to_owned());
                    }
                    Err(_) => {
                        picker.selected_notice = Some(
                            "Enter a non-negative file index or leave it blank.".to_owned(),
                        );
                    }
                }
            }
            if let Some(notice) = &picker.selected_notice {
                ui.add_space(4.0);
                ui.label(RichText::new(notice).color(colors.accent).size(12.0));
            }
        });
    ui.add_space(theme::SPACE_SM);
    if close {
        state.stream_picker = None;
    }
}

fn search_row(ui: &mut Ui, state: &mut MediaRequestsState, colors: Palette) {
    let has_query = !state.query().is_empty();
    if has_query
        && ui
            .add(
                egui::Button::new(RichText::new("\u{00d7}").color(colors.muted).size(13.0))
                    .fill(colors.inset())
                    .stroke(Stroke::new(1.0, colors.divider))
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(26.0, 26.0)),
            )
            .on_hover_text("Clear search")
            .clicked()
    {
        state.set_query("");
    }
    let mut text = state.query().to_owned();
    let width = ui.available_width().clamp(1.0, 320.0);
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(egui::Id::unique("media-requests-search-title"))
            .hint_text("Search titles\u{2026}")
            .desired_width(width),
    );
    if response.changed() {
        state.set_query(&text);
    }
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
    ui.add_space(theme::SPACE_SM);
    ui.vertical_centered(|ui| {
        if action_pill(ui, "Try again", false, colors) {
            *retry = Some(tab);
        }
    });
}

fn discover_feed_and_page_row(ui: &mut Ui, state: &mut MediaRequestsState, colors: Palette) {
    let active_search = !state.query().trim().is_empty();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for feed in SeerrDiscoverFeed::ALL {
            let selected = !active_search && state.discover_feed() == feed;
            let (fill, fg, stroke) = if selected {
                (
                    colors.accent,
                    theme::readable_on(colors.accent),
                    Stroke::NONE,
                )
            } else {
                (colors.raised, colors.text, Stroke::new(1.0, colors.divider))
            };
            let button = egui::Button::new(RichText::new(feed.label()).size(12.0).color(fg))
                .fill(fill)
                .corner_radius(CornerRadius::same(14))
                .stroke(stroke)
                .min_size(Vec2::new(0.0, 28.0));
            if ui.add(button).clicked() {
                state.set_discover_feed(feed);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let next_btn =
                egui::Button::new(RichText::new("\u{203a}").color(colors.text).size(14.0))
                    .fill(colors.inset())
                    .stroke(Stroke::new(1.0, colors.divider))
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(28.0, 28.0));
            if ui
                .add_enabled(state.page() < MAX_SEARCH_PAGE, next_btn)
                .on_hover_text("Next page")
                .clicked()
            {
                state.next_page();
            }
            ui.label(
                RichText::new(format!("Page {}", state.page()))
                    .color(colors.muted)
                    .size(12.0),
            );
            let prev_btn =
                egui::Button::new(RichText::new("\u{2039}").color(colors.text).size(14.0))
                    .fill(colors.inset())
                    .stroke(Stroke::new(1.0, colors.divider))
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(28.0, 28.0));
            if ui
                .add_enabled(state.page() > 1, prev_btn)
                .on_hover_text("Previous page")
                .clicked()
            {
                state.previous_page();
            }
        });
    });
}

fn discover_year(result: &SeerrSearchResult) -> Option<&str> {
    let raw = result
        .release_date
        .as_deref()
        .or(result.first_air_date.as_deref())?;
    let trimmed = raw.trim();
    (trimmed.len() >= 4).then(|| &trimmed[..4])
}

fn discover_rating_label(result: &SeerrSearchResult) -> Option<String> {
    let score = result.vote_average?;
    (score.is_finite() && score > 0.0).then(|| format!("\u{2605} {score:.1}"))
}

fn discover_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match &state.discover {
        LoadState::NotLoaded => {
            empty_panel(ui, colors, "Loading Seerr discovery feed\u{2026}");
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
            let visible_indices = &state.discover_visible;
            if visible_indices.is_empty() {
                empty_panel(ui, colors, "No results match the search.");
                return None;
            }
            let hero_idx = state
                .selected_discover
                .filter(|idx| visible_indices.contains(idx))
                .unwrap_or(visible_indices[0]);
            if let Some(hero) = rows.get(hero_idx) {
                discover_hero_banner(
                    ui,
                    &mut state.artwork,
                    state.services,
                    hero,
                    colors,
                    actions,
                );
                ui.add_space(theme::SPACE_MD);
            }
            let heading = if state.query().trim().is_empty() {
                state.discover_feed().label()
            } else {
                "Search Results"
            };
            let scroll_offset_id = ui.scope_id().with(("discover_row_scroll_x", heading));
            let mut target_offset_x = ui
                .ctx()
                .data_mut(|d| d.get_temp::<f32>(scroll_offset_id))
                .unwrap_or(0.0);
            let step = (CARD_POSTER_W + 14.0) * 3.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(heading)
                        .color(colors.text)
                        .strong()
                        .size(16.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if action_pill(ui, "\u{203a}", false, colors) {
                        target_offset_x += step;
                    }
                    if action_pill(ui, "\u{2039}", false, colors) {
                        target_offset_x = (target_offset_x - step).max(0.0);
                    }
                });
            });
            ui.add_space(theme::SPACE_XS);
            let scroll_out = egui::ScrollArea::horizontal()
                .id_salt(("discover_row_scroll", heading))
                .scroll_offset(Vec2::new(target_offset_x, 0.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        for &idx in visible_indices {
                            let Some(result) = rows.get(idx) else {
                                continue;
                            };
                            let selected = idx == hero_idx;
                            if discover_poster_card(
                                ui,
                                &mut state.artwork,
                                state.services,
                                result,
                                selected,
                                colors,
                                actions,
                            ) {
                                state.selected_discover = Some(idx);
                            }
                        }
                    });
                });
            ui.ctx()
                .data_mut(|d| d.insert_temp(scroll_offset_id, scroll_out.state.clamped_offset().x));
        }
    }
    retry
}

fn discover_hero_banner(
    ui: &mut Ui,
    artwork: &mut ArtworkCache,
    services: ServiceConfig,
    result: &SeerrSearchResult,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) {
    let backdrop_url = result.backdrop_url().or_else(|| result.poster_url());
    let art_key = format!("seerr:hero:{:?}:{}", discover_kind(result), result.id);
    let texture = artwork.texture_or_request(&art_key, backdrop_url.as_deref());
    let status = result
        .media_info
        .as_ref()
        .map(|m| m.status)
        .unwrap_or_default();
    let kind = match discover_kind(result) {
        DiscoverKind::Movie => "Movie",
        DiscoverKind::Series => "Series",
        DiscoverKind::Unsupported => "Media",
    };

    let desired_w = ui.available_width().max(360.0);
    let banner_h = 250.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(desired_w, banner_h), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let radius = CornerRadius::same(14);
    painter.rect_filled(rect, radius, colors.raised);
    if let Some(tex) = texture {
        painter.image(
            tex.id,
            rect,
            super::row::cover_uv(tex.size, rect.size()),
            Color32::WHITE,
        );
    } else {
        let (top, bottom) = super::row::seed_colors(&format!("seerr:{}", result.id));
        super::row::gradient_quad(&painter, rect, [top, top, bottom, bottom]);
    }
    // Directional scrim: dark left side for crisp copy, vivid right side for artwork.
    let left_end = rect.left() + rect.width() * 0.68;
    let left_mid = rect.left() + rect.width() * 0.36;
    let dark_solid = Color32::from_black_alpha(232);
    let dark_mid = Color32::from_black_alpha(158);
    let clear = Color32::TRANSPARENT;
    super::row::gradient_quad(
        &painter,
        egui::Rect::from_min_max(rect.left_top(), egui::Pos2::new(left_mid, rect.bottom())),
        [dark_solid, dark_mid, dark_mid, dark_solid],
    );
    super::row::gradient_quad(
        &painter,
        egui::Rect::from_min_max(
            egui::Pos2::new(left_mid, rect.top()),
            egui::Pos2::new(left_end, rect.bottom()),
        ),
        [dark_mid, clear, clear, dark_mid],
    );
    let bottom_top = rect.top() + rect.height() * 0.55;
    super::row::gradient_quad(
        &painter,
        egui::Rect::from_min_max(
            egui::Pos2::new(rect.left(), bottom_top),
            rect.right_bottom(),
        ),
        [
            clear,
            clear,
            Color32::from_black_alpha(205),
            Color32::from_black_alpha(205),
        ],
    );
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, Color32::WHITE.gamma_multiply(0.08)),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(Vec2::new(26.0, 22.0));
    let content_rect = egui::Rect::from_min_size(
        inner.min,
        Vec2::new(inner.width().min(HERO_TEXT_MAX_W), inner.height()),
    );
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
    child.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.horizontal(|ui| {
            for action in services.discover_actions(result) {
                if hero_primary_cta(ui, action.label()) {
                    actions.push(action);
                }
            }
        });
        if let Some(overview) = result.overview.as_deref() {
            let trimmed = overview.trim();
            if !trimmed.is_empty() {
                ui.add_space(12.0);
                let snippet = shorten_chars(trimmed, 220);
                ui.add(
                    egui::Label::new(
                        RichText::new(snippet)
                            .color(Color32::from_rgb(218, 223, 232))
                            .size(13.5),
                    )
                    .wrap(),
                );
            }
        }
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                RichText::new(shorten_chars(&result_title(result), 72))
                    .color(Color32::WHITE)
                    .strong()
                    .size(28.0),
            )
            .wrap(),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let glass = Color32::from_black_alpha(150);
            for chip in [Some(kind), discover_year(result)].into_iter().flatten() {
                egui::Frame::new()
                    .fill(glass)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(chip)
                                .color(Color32::from_rgb(232, 236, 244))
                                .size(11.5),
                        );
                    });
            }
            if let Some(rating) = discover_rating_label(result) {
                egui::Frame::new()
                    .fill(glass)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(rating)
                                .color(Color32::from_rgb(250, 204, 21))
                                .strong()
                                .size(11.5),
                        );
                    });
            }
            if status == SeerrMediaStatus::Unknown {
                egui::Frame::new()
                    .fill(Color32::from_white_alpha(28))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(media_status_label(status))
                                .color(Color32::WHITE)
                                .size(11.5),
                        );
                    });
            } else {
                // On dark hero scrim, brighten tone slightly if needed via solid fill.
                pill_badge(
                    ui,
                    media_status_label(status),
                    status_tone(status, colors),
                    true,
                );
            }
        });
    });
}

fn discover_poster_card(
    ui: &mut Ui,
    artwork: &mut ArtworkCache,
    services: ServiceConfig,
    result: &SeerrSearchResult,
    selected: bool,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> bool {
    let mut clicked = false;
    let poster_url = result.poster_url();

    let status = result
        .media_info
        .as_ref()
        .map(|m| m.status)
        .unwrap_or_default();
    let kind = match discover_kind(result) {
        DiscoverKind::Movie => "Movie",
        DiscoverKind::Series => "Series",
        DiscoverKind::Unsupported => "Media",
    };

    ui.vertical(|ui| {
        ui.set_width(CARD_POSTER_W);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(CARD_POSTER_W, CARD_POSTER_H),
            egui::Sense::click(),
        );
        if response.clicked() {
            clicked = true;
        }
        let painter = ui.painter_at(rect);
        let radius = CornerRadius::same(10);
        let art_key = format!("seerr:poster:{kind}:{}", result.id);
        let texture = ui
            .is_rect_visible(rect)
            .then(|| artwork.texture_or_request(&art_key, poster_url.as_deref()))
            .flatten();
        if let Some(tex) = texture {
            painter.rect_filled(rect, radius, colors.raised);
            painter.image(
                tex.id,
                rect,
                super::row::cover_uv(tex.size, rect.size()),
                Color32::WHITE,
            );
        } else {
            let (top, bottom) = super::row::seed_colors(&art_key);
            super::row::gradient_quad(&painter, rect, [top, top, bottom, bottom]);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                shorten_chars(&result_title(result), 24),
                egui::FontId::proportional(13.0),
                Color32::WHITE.gamma_multiply(0.88),
            );
        }
        if let Some(rating) = discover_rating_label(result) {
            let badge = egui::Rect::from_min_size(
                rect.left_top() + Vec2::new(7.0, 7.0),
                Vec2::new(50.0, 20.0),
            );
            painter.rect_filled(
                badge,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(12, 14, 18, 212),
            );
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                rating,
                egui::FontId::proportional(11.0),
                Color32::from_rgb(250, 204, 21),
            );
        }
        if status != SeerrMediaStatus::Unknown {
            let label = compact_status_label(status);
            let tone = status_tone(status, colors);
            let galley = painter.layout_no_wrap(
                label.to_owned(),
                egui::FontId::proportional(10.5),
                theme::readable_on(tone),
            );
            let bw = galley.size().x + 12.0;
            let badge = egui::Rect::from_min_size(
                egui::Pos2::new(rect.right() - 7.0 - bw, rect.top() + 7.0),
                Vec2::new(bw, 20.0),
            );
            painter.rect_filled(badge, CornerRadius::same(6), tone);
            painter.galley(
                badge.center() - galley.size() * 0.5,
                galley,
                theme::readable_on(tone),
            );
        }
        let border_color = if selected {
            colors.accent
        } else if response.hovered() {
            colors.text
        } else {
            colors.divider.gamma_multiply(0.6)
        };
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(
                if selected {
                    2.0
                } else if response.hovered() {
                    1.5
                } else {
                    1.0
                },
                border_color,
            ),
            egui::StrokeKind::Inside,
        );

        ui.add_space(6.0);
        // Fixed-height single-line footer so every card in a row sits on one rail.
        ui.allocate_ui_with_layout(
            Vec2::new(CARD_POSTER_W, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(result_title(result))
                            .color(colors.text)
                            .strong()
                            .size(13.0),
                    )
                    .truncate(),
                );
            },
        );
        let subtitle = match discover_year(result) {
            Some(year) => format!("{year} \u{00b7} {kind}"),
            None => kind.to_owned(),
        };
        ui.allocate_ui_with_layout(
            Vec2::new(CARD_POSTER_W, 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(RichText::new(subtitle).color(colors.muted).size(11.5))
                        .truncate(),
                );
            },
        );
        ui.add_space(4.0);
        let card_actions = services.discover_actions(result);
        if let Some(action) = card_actions.into_iter().next() {
            if ui
                .add_sized(
                    [CARD_POSTER_W, 28.0],
                    egui::Button::new(RichText::new(action.label()).color(colors.text).size(11.5))
                        .fill(colors.inset())
                        .stroke(Stroke::new(1.0, colors.divider))
                        .corner_radius(CornerRadius::same(14)),
                )
                .clicked()
            {
                actions.push(action);
            }
        } else {
            ui.allocate_exact_size(Vec2::new(CARD_POSTER_W, 28.0), egui::Sense::hover());
        }
    });
    clicked
}

fn shorten_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

fn request_title(request: &SeerrRequestResponse) -> String {
    match request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(title) => match request
            .year
            .as_deref()
            .map(str::trim)
            .filter(|y| !y.is_empty())
        {
            Some(year) => format!("{} ({year})", shorten(title)),
            None => shorten(title),
        },
        None => format!("Request #{}", request.id),
    }
}

/// Fits uniform columns to the viewport and caps card width for sparse results.
fn card_grid<T>(
    ui: &mut Ui,
    items: &[T],
    preferred_width: f32,
    gap: f32,
    mut draw: impl FnMut(&mut Ui, usize, &T, f32),
) {
    let preferred_slot = preferred_width + CARD_FRAME_WIDTH;
    let avail = ui.available_width();
    let cols = ((avail + gap) / (preferred_slot + gap)).floor().max(1.0) as usize;
    let slot_w = ((avail + gap) / cols as f32 - gap).clamp(1.0, preferred_slot * 1.2);
    let card_w = (slot_w - CARD_FRAME_WIDTH).max(1.0);
    let mut index = 0;
    for chunk in items.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for item in chunk {
                ui.vertical(|ui| {
                    ui.set_width(slot_w);
                    draw(ui, index, item, card_w);
                });
                index += 1;
            }
        });
        ui.add_space(gap);
    }
}

fn requests_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
) -> Option<RequestsTab> {
    let mut retry = None;
    let mut pending_jump: Option<(RequestsTab, String)> = None;
    match &state.requests {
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
        LoadState::Loaded(rows) => {
            let limit = rows.len().min(MAX_ROWS);
            let card_w = 188.0;
            card_grid(
                ui,
                &rows[..limit],
                card_w,
                14.0,
                |ui, index, request, card_w| {
                    let status = request
                        .media
                        .as_ref()
                        .map(|media| media.status)
                        .unwrap_or_default();
                    let title = request_title(request);
                    let poster_url = request.poster_url();
                    let poster_key = format!("seerr:req:{}", request.id);
                    let insight = state.request_insights.get(index).and_then(Option::as_ref);
                    card_frame(colors, 10).show(ui, |ui| {
                        ui.set_width(card_w);
                        draw_mini_poster(
                            ui,
                            &mut state.artwork,
                            &poster_key,
                            poster_url.as_deref(),
                            Vec2::new(card_w, card_w * 1.5),
                            &title,
                            colors,
                        );
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&title).color(colors.text).strong().size(13.5),
                            )
                            .truncate(),
                        );
                        let mut meta = Vec::new();
                        if let Some(kind) = request.media_kind() {
                            meta.push(match kind {
                                "movie" => "Movie".to_owned(),
                                "tv" => "Series".to_owned(),
                                other => other.to_owned(),
                            });
                        }
                        if let Some(user) = request.requested_by.as_ref().and_then(|u| u.label()) {
                            meta.push(user.to_owned());
                        }
                        if !meta.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(meta.join(" \u{00b7} "))
                                        .color(colors.muted)
                                        .size(11.0),
                                )
                                .truncate(),
                            );
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            pill_badge(
                                ui,
                                media_status_label(status),
                                status_tone(status, colors),
                                false,
                            );
                            if let Some(insight) = insight
                                && jump_pill(ui, insight.jump_label(), colors)
                            {
                                pending_jump =
                                    Some((insight.target_tab, insight.prefill_query.clone()));
                            }
                        });
                        if let Some(insight) = insight {
                            ui.add_space(3.0);
                            request_arr_insight_row(ui, insight, colors);
                        }
                    });
                },
            );
        }
    }
    if let Some((tab, query)) = pending_jump {
        state.jump_to_arr(tab, &query);
    }
    retry
}

fn draw_mini_poster(
    ui: &mut Ui,
    artwork: &mut ArtworkCache,
    key: &str,
    url: Option<&str>,
    size: Vec2,
    title_hint: &str,
    colors: Palette,
) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let tex = artwork.texture_or_request(key, url);
    let painter = ui.painter_at(rect);
    let radius = CornerRadius::same(7);
    if let Some(tex) = tex {
        painter.add(
            egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
                .with_texture(tex.id, super::row::cover_uv(tex.size, rect.size())),
        );
    } else {
        super::artwork::paint_artwork(&painter, rect, crate::catalog::placeholder_artwork(key));
        let mark =
            egui::Rect::from_center_size(rect.center(), Vec2::splat((size.x * 0.50).min(54.0)));
        painter.circle_filled(
            mark.center(),
            mark.width() * 0.5,
            Color32::from_black_alpha(153),
        );
        let initial = title_hint
            .chars()
            .find(|c| c.is_alphanumeric())
            .unwrap_or('?');
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional((size.x * 0.27).clamp(12.0, 22.0)),
            Color32::WHITE,
        );
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, colors.divider.gamma_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
}

fn movies_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match &state.movies {
        LoadState::NotLoaded => empty_panel(ui, colors, "Radarr movies are not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(ui, colors, "Radarr movies", &mut retry, RequestsTab::Movies),
        LoadState::Loaded(all) => {
            let indices = &state.movies_visible;
            if indices.is_empty() {
                empty_panel(ui, colors, "No movies match the search.");
                return None;
            }
            let card_w = 188.0;
            card_grid(ui, indices, card_w, 14.0, |ui, _, &idx, card_w| {
                let Some(movie) = all.get(idx) else {
                    return;
                };
                let title = title_with_year(&movie.title, i64::from(movie.year));
                let movie_actions_list = state.services.movie_actions(movie);
                card_frame(colors, 10).show(ui, |ui| {
                    ui.set_width(card_w);
                    let poster_key = format!("radarr:poster:{}", movie.id);
                    draw_mini_poster(
                        ui,
                        &mut state.artwork,
                        &poster_key,
                        movie.poster_url(),
                        Vec2::new(card_w, card_w * 1.5),
                        &movie.title,
                        colors,
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&title).color(colors.text).strong().size(13.5),
                        )
                        .truncate(),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        pill_badge(
                            ui,
                            if movie.has_file { "On disk" } else { "Missing" },
                            if movie.has_file {
                                colors.success
                            } else {
                                colors.warning
                            },
                            false,
                        );
                        pill_badge(
                            ui,
                            if movie.monitored {
                                "Monitored"
                            } else {
                                "Unmonitored"
                            },
                            if movie.monitored {
                                colors.accent
                            } else {
                                colors.muted
                            },
                            false,
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        for action in movie_actions_list {
                            let primary = matches!(
                                action,
                                MediaRequestsAction::FindMovieTorrents { .. }
                                    | MediaRequestsAction::LoadStreams { .. }
                            );
                            if action_pill(ui, action.label(), primary, colors) {
                                actions.push(action);
                            }
                        }
                    });
                });
            });
        }
    }
    retry
}

fn series_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match &state.series {
        LoadState::NotLoaded => empty_panel(ui, colors, "Sonarr series are not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(ui, colors, "Sonarr series", &mut retry, RequestsTab::Series),
        LoadState::Loaded(all) => {
            let visible_series = &state.series_visible;
            if visible_series.is_empty() {
                empty_panel(ui, colors, "No series match the search.");
                return None;
            }
            let card_w = 188.0;
            card_grid(ui, visible_series, card_w, 14.0, |ui, _, &idx, card_w| {
                let Some(series) = all.get(idx) else {
                    return;
                };
                let title = title_with_year(&series.title, series.year);
                let pct = percent(series.statistics.completion_fraction());
                let fraction = clamp_progress(series.statistics.completion_fraction());
                let bar_tint = if pct >= 100 {
                    colors.success
                } else {
                    colors.accent
                };
                let expanded = state.expanded_series.contains(&series.id);
                let series_actions_list = state.services.series_actions(series);
                let season_count = series.seasons.len();

                card_frame(colors, 10).show(ui, |ui| {
                    ui.set_width(card_w);
                    let poster_key = format!("sonarr:poster:{}", series.id);
                    draw_mini_poster(
                        ui,
                        &mut state.artwork,
                        &poster_key,
                        series.poster_url(),
                        Vec2::new(card_w, card_w * 1.5),
                        &series.title,
                        colors,
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&title).color(colors.text).strong().size(13.5),
                        )
                        .truncate(),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{pct}% \u{00b7} {}",
                            episode_counts(series.statistics)
                        ))
                        .color(colors.muted)
                        .size(11.0),
                    );
                    ui.add_space(3.0);
                    paint_progress_bar(ui, card_w, fraction, bar_tint, colors);
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        for action in series_actions_list {
                            let primary = matches!(action, MediaRequestsAction::LoadStreams { .. });
                            if action_pill(ui, action.label(), primary, colors) {
                                actions.push(action);
                            }
                        }
                        if season_count > 0 {
                            let arrow = if expanded { "\u{25b4}" } else { "\u{25be}" };
                            let toggle_label = format!("Seasons ({season_count}) {arrow}");
                            if action_pill(ui, &toggle_label, expanded, colors) {
                                if expanded {
                                    state.expanded_series.remove(&series.id);
                                } else {
                                    state.expanded_series.insert(series.id);
                                    // Keep the toggle and the first season in view near the bottom edge.
                                    ui.scroll_to_rect(
                                        egui::Rect::from_min_size(
                                            ui.cursor().min - Vec2::new(0., 32.),
                                            Vec2::new(1., 180.),
                                        ),
                                        None,
                                    );
                                }
                            }
                        }
                    });
                    if expanded && !series.seasons.is_empty() {
                        ui.add_space(6.0);
                        for season in &series.seasons {
                            let s_pct = percent(season.statistics.completion_fraction());
                            let s_frac = clamp_progress(season.statistics.completion_fraction());
                            let s_tint = if s_pct >= 100 {
                                colors.success
                            } else {
                                colors.accent
                            };
                            let season_name = if season.season_number == 0 {
                                "Specials".to_owned()
                            } else {
                                format!("Season {}", season.season_number)
                            };
                            let season_actions_list = state.services.season_actions(series, season);
                            egui::Frame::new()
                                .fill(colors.inset())
                                .stroke(colors.rim())
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(egui::Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.label(
                                            RichText::new(season_name)
                                                .color(colors.text)
                                                .strong()
                                                .size(11.5),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{s_pct}% \u{00b7} {}",
                                                episode_counts(season.statistics)
                                            ))
                                            .color(colors.muted)
                                            .size(10.5),
                                        );
                                    });
                                    ui.add_space(3.0);
                                    paint_progress_bar(
                                        ui,
                                        (card_w - 16.0).max(24.0),
                                        s_frac,
                                        s_tint,
                                        colors,
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                        for action in season_actions_list.into_iter().rev() {
                                            if action_pill(ui, action.label(), false, colors) {
                                                actions.push(action);
                                            }
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                });
            });
        }
    }
    retry
}

fn section_heading_with_count(ui: &mut Ui, title: &str, count: usize, colors: Palette) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).color(colors.text).strong().size(16.0));
        pill_badge(ui, &count.to_string(), colors.muted, false);
    });
    ui.add_space(6.0);
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

/// Howard Hinnant's days-since-1970-01-01 algorithm (0 = Thu).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Weekday index where 0 = Sunday, 6 = Saturday.
fn first_weekday_sunday(year: i32, month: u32) -> usize {
    (days_from_civil(year, month, 1) + 4).rem_euclid(7) as usize
}

fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let next_year = total.div_euclid(12);
    let next_month = total.rem_euclid(12) as u32 + 1;
    (next_year, next_month)
}

fn month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

fn parse_iso_date(date: &str) -> Option<(i32, u32, u32)> {
    let mut parts = date.get(..10)?.split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<u32>().ok()?;
    let day = parts.next()?.parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some((year, month, day))
}

#[derive(Clone, Copy)]
enum CalendarEntry<'a> {
    Movie(&'a RadarrMovie),
    Episode(&'a SonarrCalendarEpisode),
}

impl CalendarEntry<'_> {
    fn title(&self) -> &str {
        match self {
            Self::Movie(movie) => &movie.title,
            Self::Episode(ep) => ep.series.as_ref().map_or(ep.title.as_str(), |s| &s.title),
        }
    }
}

fn calendar_entries(cal: &ReleaseSnapshot, month: (i32, u32)) -> [Vec<CalendarEntry<'_>>; 31] {
    let mut days: [Vec<_>; 31] = std::array::from_fn(|_| Vec::new());
    let in_month = |value: &str| {
        let (year, month_number, day) = parse_iso_date(value)?;
        ((year, month_number) == month).then_some(day as usize - 1)
    };
    for movie in cal.movies.iter().take(MAX_ROWS) {
        let mut added = [false; 31];
        for date in [
            &movie.in_cinemas,
            &movie.digital_release,
            &movie.physical_release,
        ] {
            if let Some(day) = in_month(date)
                && !added[day]
            {
                days[day].push(CalendarEntry::Movie(movie));
                added[day] = true;
            }
        }
    }
    for episode in cal.episodes.iter().take(MAX_ROWS) {
        if let Some(day) = in_month(&episode.air_date_utc) {
            days[day].push(CalendarEntry::Episode(episode));
        }
    }
    for entries in &mut days {
        entries.sort_by(|left, right| left.title().cmp(right.title()));
    }
    days
}

fn calendar_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let active_month = state.calendar_month();
    let entries = match &state.calendar {
        LoadState::Loaded(cal) => calendar_entries(cal, active_month),
        _ => std::array::from_fn(|_| Vec::new()),
    };
    let stacked = ui.available_width() < 700.0;
    let panel_width = if stacked {
        ui.available_width()
    } else {
        (ui.available_width() * 0.46).clamp(320.0, 560.0)
    };
    let mut month = active_month;
    let mut day = state.calendar_selected_day;
    let mut retry = None;
    let mut agenda = |ui: &mut Ui, month, day: Option<u32>| {
        if month != active_month {
            loading(ui);
            return;
        }
        let (year, number) = month;
        let heading = match day {
            Some(day) => format!("{} {day}, {year}", month_name(number)),
            None => format!("{} releases", month_name(number)),
        };
        let visible = entries.iter().enumerate().filter(|(index, items)| {
            !items.is_empty() && day.is_none_or(|day| day as usize == index + 1)
        });
        section_heading_with_count(
            ui,
            &heading,
            visible.clone().map(|(_, items)| items.len()).sum(),
            colors,
        );

        match &state.calendar {
            LoadState::NotLoaded | LoadState::Loading => loading(ui),
            LoadState::Failed => failed(ui, colors, "calendar", &mut retry, RequestsTab::Calendar),
            LoadState::Loaded(cal) => {
                let failure = cal.failure_notice();
                if let Some(reason) = failure.as_deref() {
                    ui.label(RichText::new(reason).color(colors.warning));
                    if action_pill(ui, "Retry", false, colors) {
                        retry = Some(RequestsTab::Calendar);
                    }
                }
                if visible.clone().next().is_none() {
                    if failure.is_none() {
                        let message = if day.is_some() {
                            "No releases scheduled on this date."
                        } else {
                            "No releases scheduled in this month."
                        };
                        empty_panel(ui, colors, message);
                    }
                    return;
                }
                for (index, items) in visible {
                    if day.is_none() {
                        let date = format!("{} {}", month_name(number), index + 1);
                        section_heading_with_count(ui, &date, items.len(), colors);
                    }
                    for entry in items {
                        calendar_release(
                            ui,
                            *entry,
                            &mut state.artwork,
                            &state.services,
                            colors,
                            actions,
                        );
                    }
                    ui.add_space(theme::SPACE_MD);
                }
            }
        }
    };
    if stacked {
        calendar_grid(ui, colors, panel_width, &entries, &mut month, &mut day);
        ui.add_space(theme::SPACE_MD);
        agenda(ui, month, day);
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.set_width(panel_width);
                calendar_grid(ui, colors, panel_width, &entries, &mut month, &mut day);
            });
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                agenda(ui, month, day);
            });
        });
    }
    if month != active_month {
        state.calendar_month = Some(month);
        state.calendar = LoadState::Loading;
    }
    state.calendar_selected_day = day;
    retry
}

fn calendar_grid(
    ui: &mut Ui,
    colors: Palette,
    width: f32,
    entries: &[Vec<CalendarEntry<'_>>; 31],
    month: &mut (i32, u32),
    selected_day: &mut Option<u32>,
) {
    let (year, number) = *month;
    let today_month = crate::worker::media_requests::current_calendar_month();
    card_frame(colors, 10).show(ui, |ui| {
        let inner_width = (width - CARD_FRAME_WIDTH).max(1.0);
        ui.set_width(inner_width);
        ui.horizontal(|ui| {
            let previous = egui::Button::new("‹").min_size(Vec2::splat(28.0));
            if ui
                .add_enabled(*month > (1, 1), previous)
                .on_hover_text("Previous month")
                .clicked()
            {
                *month = shift_month(year, number, -1);
            }
            let title = format!("{} {year}", month_name(number));
            ui.add(
                egui::Label::new(RichText::new(title).strong().size(16.0).color(colors.text))
                    .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let next = egui::Button::new("›").min_size(Vec2::splat(28.0));
                if ui
                    .add_enabled(*month < (9998, 12), next)
                    .on_hover_text("Next month")
                    .clicked()
                {
                    *month = shift_month(year, number, 1);
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            if *month != today_month && action_pill(ui, "This month", false, colors) {
                *month = today_month;
            }
            if selected_day.is_some() && action_pill(ui, "Show all dates", false, colors) {
                *selected_day = None;
            }
        });
        if *month != (year, number) {
            *selected_day = None;
            ui.ctx().request_repaint();
        }
        ui.add_space(5.0);
        let gap = 4.0;
        let cell_width = ((inner_width - gap * 6.0) / 7.0).max(1.0);
        let cell_height = (cell_width * 0.92).clamp(30.0, 60.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for weekday in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(cell_width, 18.0), egui::Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if cell_width >= 28.0 {
                        weekday
                    } else {
                        &weekday[..1]
                    },
                    egui::FontId::proportional(10.5),
                    colors.muted,
                );
            }
        });
        let first = first_weekday_sunday(year, number);
        let days = days_in_month(year, number) as usize;
        for week in 0..(first + days).div_ceil(7) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for col in 0..7 {
                    let slot = week * 7 + col;
                    let size = Vec2::new(cell_width, cell_height);
                    if !(first..first + days).contains(&slot) {
                        ui.allocate_space(size);
                        continue;
                    }
                    let index = slot - first;
                    let day = index as u32 + 1;
                    let selected = *selected_day == Some(day);
                    let label = format!("{} {day}, {year}", month_name(number));
                    if calendar_day_cell(ui, colors, size, day, &label, selected, &entries[index])
                        && *month == (year, number)
                    {
                        *selected_day = (!selected).then_some(day);
                    }
                }
            });
        }
    });
}

fn calendar_day_cell(
    ui: &mut Ui,
    colors: Palette,
    size: Vec2,
    day: u32,
    label: &str,
    selected: bool,
    entries: &[CalendarEntry<'_>],
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let count = entries.len();
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            true,
            selected,
            format!("{label}, {count} releases"),
        )
    });
    let fill = if selected {
        colors.accent.gamma_multiply(0.24)
    } else if response.hovered() || response.has_focus() {
        colors.hover
    } else if count > 0 {
        colors.surface()
    } else {
        colors.inset()
    };
    let border = if selected || response.has_focus() {
        Stroke::new(1.5, colors.accent)
    } else {
        colors.rim()
    };
    let painter = ui.painter_at(rect);
    painter.rect(rect, 7.0, fill, border, egui::StrokeKind::Inside);
    painter.text(
        rect.left_top() + Vec2::new(4.0, 3.0),
        egui::Align2::LEFT_TOP,
        day,
        egui::FontId::proportional(11.0),
        if selected || count > 0 {
            colors.text
        } else {
            colors.muted
        },
    );
    if count > 0 {
        if size.x >= 46.0 && size.y >= 42.0 {
            painter.text(
                rect.right_top() + Vec2::new(-4.0, 3.0),
                egui::Align2::RIGHT_TOP,
                count,
                egui::FontId::proportional(9.5),
                colors.focus,
            );
            let rows = if size.y >= 54.0 { 2 } else { 1 };
            for (index, entry) in entries.iter().take(rows).enumerate() {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    entry.title().to_owned(),
                    egui::FontId::proportional(9.5),
                    colors.text,
                );
                job.wrap.max_width = size.x - 8.0;
                job.wrap.max_rows = 1;
                painter.galley(
                    rect.left_top() + Vec2::new(4.0, 19.0 + index as f32 * 12.0),
                    painter.layout_job(job),
                    colors.text,
                );
            }
        } else {
            painter.circle_filled(
                egui::pos2(rect.center().x, rect.bottom() - 6.0),
                2.2,
                colors.accent,
            );
        }
    }
    let clicked = response.clicked();
    if count > 0 {
        response.on_hover_ui(|ui| {
            ui.label(RichText::new(label).strong());
            for entry in entries.iter().take(6) {
                ui.label(entry.title());
            }
            if count > 6 {
                ui.label(format!("+{} more", count - 6));
            }
        });
    }
    clicked
}

fn calendar_release(
    ui: &mut Ui,
    entry: CalendarEntry<'_>,
    artwork: &mut ArtworkCache,
    services: &ServiceConfig,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) {
    let (key, poster, detail, status, tone) = match entry {
        CalendarEntry::Movie(movie) => (
            format!("radarr:cal:{}", movie.id),
            movie.poster_url(),
            title_with_year("Movie", i64::from(movie.year)),
            if movie.has_file {
                "On disk"
            } else {
                "Scheduled"
            },
            if movie.has_file {
                colors.success
            } else {
                colors.muted
            },
        ),
        CalendarEntry::Episode(ep) => (
            format!("sonarr:cal:{}", ep.series_id),
            ep.series.as_ref().and_then(|series| series.poster_url()),
            format!(
                "S{:02}E{:02} · {}",
                ep.season_number,
                ep.episode_number,
                shorten(&ep.title)
            ),
            if ep.has_file { "On disk" } else { "Missing" },
            if ep.has_file {
                colors.success
            } else {
                colors.warning
            },
        ),
    };
    let title = entry.title();
    let width = (ui.available_width() - CARD_FRAME_WIDTH).max(1.0);
    card_frame(colors, 7).show(ui, |ui| {
        ui.set_width(width);
        ui.horizontal_top(|ui| {
            draw_mini_poster(
                ui,
                artwork,
                &key,
                poster,
                Vec2::new(42.0, 63.0),
                title,
                colors,
            );
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(RichText::new(title).color(colors.text).strong()).truncate(),
                )
                .on_hover_text(title);
                ui.add(
                    egui::Label::new(RichText::new(detail).color(colors.muted).size(11.5))
                        .truncate(),
                );
                ui.horizontal_wrapped(|ui| {
                    pill_badge(ui, status, tone, false);
                    if let CalendarEntry::Movie(movie) = entry {
                        for action in services.movie_actions(movie) {
                            if action_pill(ui, action.label(), false, colors) {
                                actions.push(action);
                            }
                        }
                    }
                });
            });
        });
    });
}
fn wanted_body(
    ui: &mut Ui,
    state: &mut MediaRequestsState,
    colors: Palette,
    actions: &mut Vec<MediaRequestsAction>,
) -> Option<RequestsTab> {
    let mut retry = None;
    match &state.wanted {
        LoadState::NotLoaded => empty_panel(ui, colors, "Wanted list is not loaded yet."),
        LoadState::Loading => loading(ui),
        LoadState::Failed => failed(ui, colors, "wanted items", &mut retry, RequestsTab::Wanted),
        LoadState::Loaded(wanted) => {
            if wanted.is_empty() {
                empty_panel(ui, colors, "Nothing missing right now.");
                return None;
            }
            if !wanted.movies.is_empty() {
                section_heading_with_count(ui, "Missing Movies", wanted.movies.len(), colors);
                let m_limit = wanted.movies.len().min(MAX_ROWS);
                let card_w = 188.0;
                card_grid(
                    ui,
                    &wanted.movies[..m_limit],
                    card_w,
                    14.0,
                    |ui, _, movie, card_w| {
                        let title = title_with_year(&movie.title, i64::from(movie.year));
                        card_frame(colors, 10).show(ui, |ui| {
                            ui.set_width(card_w);
                            let key = format!("radarr:want:{}", movie.id);
                            draw_mini_poster(
                                ui,
                                &mut state.artwork,
                                &key,
                                movie.poster_url(),
                                Vec2::new(card_w, card_w * 1.5),
                                &movie.title,
                                colors,
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&title).color(colors.text).strong().size(13.5),
                                )
                                .truncate(),
                            );
                            ui.add_space(4.0);
                            pill_badge(ui, "Missing file", colors.warning, false);
                            ui.add_space(5.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                for action in state.services.movie_actions(movie) {
                                    let primary = matches!(
                                        action,
                                        MediaRequestsAction::FindMovieTorrents { .. }
                                            | MediaRequestsAction::LoadStreams { .. }
                                    );
                                    if action_pill(ui, action.label(), primary, colors) {
                                        actions.push(action);
                                    }
                                }
                            });
                        });
                    },
                );
            }
            if !wanted.episodes.is_empty() {
                ui.add_space(theme::SPACE_MD);
                section_heading_with_count(ui, "Missing Episodes", wanted.episodes.len(), colors);
                let e_limit = wanted.episodes.len().min(MAX_ROWS);
                let card_w = 188.0;
                card_grid(
                    ui,
                    &wanted.episodes[..e_limit],
                    card_w,
                    14.0,
                    |ui, _, ep, card_w| {
                        let series_title = ep
                            .series
                            .as_ref()
                            .map(|s| s.title.as_str())
                            .unwrap_or("Series");
                        let poster = ep.series.as_ref().and_then(|s| s.poster_url());
                        let air = ep.air_date_utc.get(..10).unwrap_or("TBA");
                        card_frame(colors, 10).show(ui, |ui| {
                            ui.set_width(card_w);
                            let key = format!("sonarr:want:{}", ep.series_id);
                            draw_mini_poster(
                                ui,
                                &mut state.artwork,
                                &key,
                                poster,
                                Vec2::new(card_w, card_w * 1.5),
                                series_title,
                                colors,
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(series_title)
                                        .color(colors.text)
                                        .strong()
                                        .size(13.5),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "S{:02}E{:02} \u{00b7} {}",
                                        ep.season_number,
                                        ep.episode_number,
                                        shorten(&ep.title)
                                    ))
                                    .color(colors.muted)
                                    .size(11.5),
                                )
                                .truncate(),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                pill_badge(ui, &format!("Aired {air}"), colors.muted, false);
                                pill_badge(ui, "Missing", colors.warning, false);
                            });
                            if state.services.configured(Service::Sonarr)
                                && ep.series_id > 0
                                && ep.season_number >= 0
                            {
                                ui.add_space(5.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                    if ep.id > 0 {
                                        let torrent = MediaRequestsAction::FindEpisodeTorrents {
                                            episode_id: ep.id,
                                            title: format!(
                                                "{series_title} S{:02}E{:02}",
                                                ep.season_number, ep.episode_number
                                            ),
                                        };
                                        if action_pill(ui, torrent.label(), true, colors) {
                                            actions.push(torrent);
                                        }
                                    }
                                    let search = MediaRequestsAction::SearchSeason {
                                        series_id: ep.series_id,
                                        season_number: ep.season_number,
                                    };
                                    if action_pill(ui, search.label(), false, colors) {
                                        actions.push(search);
                                    }
                                });
                            }
                        });
                    },
                );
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
    ui.horizontal(|ui| {
        let count = state.queue_rows().len();
        ui.label(
            RichText::new("Active Downloads")
                .color(colors.text)
                .strong()
                .size(16.0),
        );
        if state.queue().loaded().is_some() {
            pill_badge(ui, &count.to_string(), colors.muted, false);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(action) = state.queue_refresh_action()
                && action_pill(ui, action.label(), false, colors)
            {
                actions.push(action);
            }
        });
    });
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
                ui.add_space(theme::SPACE_SM);
                ui.vertical_centered(|ui| {
                    if action_pill(ui, "Try again", false, colors) {
                        retry = Some(RequestsTab::Queue);
                    }
                });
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
            let card_w = 290.0;
            card_grid(ui, rows, card_w, 14.0, |ui, _, row, card_w| {
                let source_tone = match row.source {
                    QueueSource::Radarr => colors.warning,
                    QueueSource::Sonarr => colors.accent,
                };
                card_frame(colors, 12).show(ui, |ui| {
                    ui.set_width(card_w);
                    ui.horizontal(|ui| {
                        pill_badge(ui, row.source.label(), source_tone, false);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{}%", row.percent()))
                                    .color(colors.text)
                                    .strong()
                                    .size(13.0),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(shorten(&row.title))
                                .color(colors.text)
                                .strong()
                                .size(14.0),
                        )
                        .truncate(),
                    );
                    ui.add_space(6.0);
                    paint_progress_bar(ui, card_w, row.progress, source_tone, colors);
                    let mut details = Vec::new();
                    if !row.status.trim().is_empty() {
                        details.push(shorten(row.status.trim()));
                    }
                    if !row.time_left.trim().is_empty() {
                        details.push(format!("{} left", shorten(row.time_left.trim())));
                    }
                    if !details.is_empty() {
                        ui.add_space(5.0);
                        ui.label(
                            RichText::new(details.join(" \u{00b7} "))
                                .color(colors.muted)
                                .size(11.5),
                        );
                    }
                });
            });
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
    fn calendar_groups_distinct_release_dates_in_the_selected_month() {
        let snapshot = ReleaseSnapshot {
            movies: vec![RadarrMovie {
                title: "Movie".into(),
                in_cinemas: "2028-02-04T00:00:00Z".into(),
                digital_release: "2028-02-04".into(),
                physical_release: "2028-02-29".into(),
                ..RadarrMovie::default()
            }],
            episodes: vec![SonarrCalendarEpisode {
                air_date_utc: "2028-03-01T00:00:00Z".into(),
                ..SonarrCalendarEpisode::default()
            }],
            ..ReleaseSnapshot::default()
        };
        let days = calendar_entries(&snapshot, (2028, 2));
        assert_eq!(days[3].len(), 1);
        assert_eq!(days[28].len(), 1);
        assert_eq!(days.iter().map(Vec::len).sum::<usize>(), 2);
        assert_eq!(calendar_entries(&snapshot, (2028, 3))[0].len(), 1);
        assert!(parse_iso_date("2027-02-29").is_none());
    }

    #[test]
    fn invalid_images_stop_retrying_and_a_long_failure_history_stays_bounded() {
        let mut cache = ArtworkCache::default();
        let ctx = egui::Context::default();
        for i in 0..MAX_ARTWORK_TEXTURES * 3 {
            let key = format!("bad-{i}");
            for attempt in 0..=MAX_ARTWORK_RETRIES {
                cache.texture_or_request(&key, Some("fixture"));
                let pending = cache.take_pending();
                assert_eq!(pending.is_empty(), attempt == MAX_ARTWORK_RETRIES);
                if !pending.is_empty() {
                    cache.store(&ctx, key.clone(), 1, 2, vec![0; 3]);
                }
                assert!(cache.in_flight.is_empty());
                assert!(cache.failures.len() <= MAX_ARTWORK_TEXTURES);
            }
        }
    }

    #[test]
    fn hidden_seasons_never_displace_a_matching_show() {
        for count in [0, 1, 7, MAX_ROWS, MAX_ROWS + 1] {
            let mut state = MediaRequestsState::default();
            state.set_series(vec![
                SonarrSeries {
                    id: 1,
                    seasons: vec![SonarrSeason::default(); count],
                    ..Default::default()
                },
                SonarrSeries {
                    id: 2,
                    ..Default::default()
                },
            ]);
            assert_eq!(state.series_visible, [0, 1]);
            state.expanded_series.insert(1);
            state.set_series(Vec::new());
            assert!(state.expanded_series.is_empty());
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
                RequestsTab::Calendar,
                RequestsTab::Wanted,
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
            state.services.discover_actions(&movie_hit),
            vec![MediaRequestsAction::RequestMovie { media_id: 550 }]
        );

        let series_hit = seerr_hit(1399, "tv", SeerrMediaStatus::Unknown);
        assert_eq!(
            state.services.discover_actions(&series_hit),
            vec![MediaRequestsAction::RequestSeries {
                media_id: 1399,
                seasons: Vec::new(),
            }]
        );

        let available = seerr_hit(603, "movie", SeerrMediaStatus::Available);
        assert!(state.services.discover_actions(&available).is_empty());

        let person = SeerrSearchResult {
            id: 287,
            media_type: Some("person".to_owned()),
            ..SeerrSearchResult::default()
        };
        assert!(state.services.discover_actions(&person).is_empty());

        let movie = RadarrMovie {
            id: 7,
            title: "The Matrix".to_owned(),
            monitored: true,
            ..RadarrMovie::default()
        };
        assert_eq!(
            state.services.movie_actions(&movie),
            vec![
                MediaRequestsAction::ToggleMovieMonitored {
                    movie_id: 7,
                    monitored: false,
                },
                MediaRequestsAction::SearchMovie { movie_id: 7 },
                MediaRequestsAction::FindMovieTorrents {
                    movie_id: 7,
                    title: "The Matrix".to_owned(),
                },
            ]
        );

        let series = SonarrSeries {
            id: 4,
            title: "Example".to_owned(),
            monitored: false,
            ..SonarrSeries::default()
        };
        assert_eq!(
            state.services.series_actions(&series),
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
            state.services.season_actions(&series, &season),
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
        assert!(state.services.movie_actions(&unused_movie).is_empty());
        let negative_season = SonarrSeason {
            season_number: -1,
            ..SonarrSeason::default()
        };
        assert!(
            state
                .services
                .season_actions(&series, &negative_season)
                .is_empty()
        );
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
        assert!(state.services.discover_actions(&hit).is_empty());
        let movie = RadarrMovie {
            id: 7,
            ..RadarrMovie::default()
        };
        assert!(state.services.movie_actions(&movie).is_empty());
        let series = SonarrSeries {
            id: 4,
            ..SonarrSeries::default()
        };
        assert!(state.services.series_actions(&series).is_empty());
        assert!(state.queue_refresh_action().is_none());
        assert_eq!(state.queue_rows().len(), 1, "the queue still renders");
    }

    #[test]
    fn service_config_debug_is_only_indicators() {
        let services = ServiceConfig::new(true, false, true);
        assert_eq!(
            format!("{services:?}"),
            "ServiceConfig { seerr: Configured, radarr: NotConfigured, sonarr: Configured, stream_addon: NotConfigured }"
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

    fn seerr_request(
        id: i64,
        kind: &str,
        title: &str,
        year: Option<&str>,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> SeerrRequestResponse {
        SeerrRequestResponse {
            id,
            request_type: Some(kind.to_owned()),
            title: Some(title.to_owned()),
            year: year.map(str::to_owned),
            media: Some(SeerrMediaInfo {
                id,
                tmdb_id,
                tvdb_id,
                media_type: Some(kind.to_owned()),
                status: SeerrMediaStatus::Processing,
            }),
            ..SeerrRequestResponse::default()
        }
    }

    #[test]
    fn arr_insight_matches_active_radarr_queue_download() {
        let request = seerr_request(1, "movie", "Dune", Some("2021"), Some(438631), None);
        let movie = RadarrMovie {
            id: 11,
            tmdb_id: 438631,
            title: "Dune".to_owned(),
            year: 2021,
            monitored: true,
            ..RadarrMovie::default()
        };
        let queue_item = RadarrQueueItem {
            id: 77,
            movie_id: 11,
            title: "Dune.2021.2160p".to_owned(),
            status: "downloading".to_owned(),
            tracked_download_state: "downloading".to_owned(),
            size: 100.0,
            size_left: 58.0,
            timeleft: "12m".to_owned(),
        };
        let insight = match resolve_request_arr_insight(&request, &[movie], &[queue_item], &[], &[])
        {
            Some(insight) => insight,
            None => panic!("expected a queue match"),
        };
        assert_eq!(insight.state, ArrLiveState::Downloading);
        assert_eq!(insight.progress.map(progress_percent), Some(42));
        assert_eq!(insight.eta.as_deref(), Some("12m"));
        assert_eq!(insight.status_label.as_deref(), Some("downloading"));
        assert_eq!(
            insight.badge_text(),
            "Downloading 42% \u{00b7} 12m",
            "badge label"
        );
        assert_eq!(insight.target_tab, RequestsTab::Queue);
        assert_eq!(insight.jump_label(), "View Queue");
        assert_eq!(insight.prefill_query, "Dune.2021.2160p");
    }

    #[test]
    fn arr_insight_reports_on_disk_radarr_movie() {
        let request = seerr_request(2, "movie", "Dune", Some("2021"), Some(438631), None);
        let movie = RadarrMovie {
            id: 11,
            tmdb_id: 438631,
            title: "Dune".to_owned(),
            year: 2021,
            monitored: true,
            has_file: true,
            ..RadarrMovie::default()
        };
        let insight = match resolve_request_arr_insight(&request, &[movie], &[], &[], &[]) {
            Some(insight) => insight,
            None => panic!("expected an on-disk match"),
        };
        assert_eq!(insight.state, ArrLiveState::OnDisk);
        assert_eq!(insight.badge_text(), "In Radarr \u{00b7} On Disk");
        assert_eq!(insight.target_tab, RequestsTab::Movies);
        assert_eq!(insight.jump_label(), "Open in Movies");
        assert_eq!(insight.prefill_query, "Dune");
    }

    #[test]
    fn arr_insight_reports_monitoring_with_or_without_a_release_date() {
        let request = seerr_request(
            3,
            "movie",
            "Blade Runner 2049",
            Some("2017"),
            Some(335984),
            None,
        );
        let searching = RadarrMovie {
            id: 13,
            tmdb_id: 335984,
            title: "Blade Runner 2049".to_owned(),
            year: 2017,
            monitored: true,
            ..RadarrMovie::default()
        };
        let insight = match resolve_request_arr_insight(&request, &[searching], &[], &[], &[]) {
            Some(insight) => insight,
            None => panic!("expected a searching match"),
        };
        assert_eq!(insight.state, ArrLiveState::Monitored);
        assert_eq!(insight.badge_text(), "Monitored in Radarr");

        let releasing = RadarrMovie {
            id: 14,
            tmdb_id: 335984,
            title: "Blade Runner 2049".to_owned(),
            year: 2017,
            monitored: true,
            digital_release: "2027-03-01T00:00:00Z".to_owned(),
            ..RadarrMovie::default()
        };
        let insight = match resolve_request_arr_insight(&request, &[releasing], &[], &[], &[]) {
            Some(insight) => insight,
            None => panic!("expected a monitored release match"),
        };
        assert_eq!(insight.state, ArrLiveState::Monitored);
        assert_eq!(
            insight.badge_text(),
            "Monitored \u{00b7} Releases 2027-03-01"
        );
        assert_eq!(insight.release_date.as_deref(), Some("2027-03-01"));
    }

    #[test]
    fn arr_insight_reports_sonarr_episode_stats() {
        let request = seerr_request(
            4,
            "tv",
            "Severance",
            Some("2022"),
            Some(95396),
            Some(371980),
        );
        let series = SonarrSeries {
            id: 21,
            tvdb_id: 371980,
            title: "Severance".to_owned(),
            year: 2022,
            monitored: true,
            statistics: SonarrSeasonStats {
                episode_file_count: 8,
                episode_count: 10,
                ..SonarrSeasonStats::default()
            },
            ..SonarrSeries::default()
        };
        let insight = match resolve_request_arr_insight(&request, &[], &[], &[series], &[]) {
            Some(insight) => insight,
            None => panic!("expected a series match"),
        };
        assert_eq!(insight.state, ArrLiveState::InLibrary);
        assert_eq!(insight.episode_stats, Some((8, 10)));
        assert_eq!(insight.progress.map(progress_percent), Some(80));
        assert_eq!(insight.badge_text(), "In Sonarr \u{00b7} 8/10 eps");
        assert_eq!(insight.target_tab, RequestsTab::Series);
        assert_eq!(insight.jump_label(), "Open in Series");
        assert_eq!(insight.prefill_query, "Severance");
    }

    #[test]
    fn arr_insight_falls_back_to_normalized_title_and_year() {
        let request = seerr_request(
            5,
            "movie",
            "The Matrix: Reloaded!",
            Some("2003"),
            None,
            None,
        );
        let movie = RadarrMovie {
            id: 31,
            tmdb_id: 0,
            title: "The Matrix Reloaded".to_owned(),
            year: 2003,
            has_file: true,
            ..RadarrMovie::default()
        };
        let insight = match resolve_request_arr_insight(&request, &[movie], &[], &[], &[]) {
            Some(insight) => insight,
            None => panic!("expected a normalized title match"),
        };
        assert_eq!(insight.state, ArrLiveState::OnDisk);
        assert_eq!(insight.prefill_query, "The Matrix Reloaded");

        let wrong_year = RadarrMovie {
            id: 32,
            tmdb_id: 0,
            title: "The Matrix Reloaded".to_owned(),
            year: 1999,
            has_file: true,
            ..RadarrMovie::default()
        };
        assert!(resolve_request_arr_insight(&request, &[wrong_year], &[], &[], &[]).is_none());
    }

    #[test]
    fn arr_insight_rejects_colliding_titles_and_unrelated_queue_ids() {
        let request = seerr_request(1, "movie", "Dune", Some("2021"), Some(42), None);
        let mut movie = RadarrMovie {
            id: 7,
            title: "Dune".into(),
            tmdb_id: 99,
            year: 2021,
            has_file: true,
            ..Default::default()
        };
        let queue = [RadarrQueueItem {
            movie_id: 8,
            title: "Dune.2021.1080p".into(),
            ..Default::default()
        }];
        assert!(
            resolve_request_arr_insight(&request, std::slice::from_ref(&movie), &queue, &[], &[])
                .is_none()
        );
        movie.tmdb_id = 42;
        assert_eq!(
            resolve_request_arr_insight(&request, &[movie], &queue, &[], &[])
                .unwrap()
                .state,
            ArrLiveState::OnDisk
        );
        let tv = seerr_request(2, "tv", "Dune", None, None, Some(23));
        let series = SonarrSeries {
            tvdb_id: 24,
            title: "Dune".into(),
            ..Default::default()
        };
        assert!(resolve_request_arr_insight(&tv, &[], &[], &[series], &[]).is_none());
    }

    #[test]
    fn arr_insight_returns_none_when_no_arr_item_matches() {
        let request = seerr_request(
            6,
            "movie",
            "Nonexistent Film",
            Some("2024"),
            Some(999999),
            None,
        );
        let unrelated = RadarrMovie {
            id: 1,
            tmdb_id: 111,
            title: "Other Film".to_owned(),
            year: 2024,
            ..RadarrMovie::default()
        };
        assert!(resolve_request_arr_insight(&request, &[unrelated], &[], &[], &[]).is_none());

        let series_request = seerr_request(7, "tv", "Missing Show", None, None, Some(12345));
        let unrelated_series = SonarrSeries {
            id: 2,
            tvdb_id: 9999,
            title: "Different Show".to_owned(),
            year: 2020,
            ..SonarrSeries::default()
        };
        assert!(
            resolve_request_arr_insight(&series_request, &[], &[], &[unrelated_series], &[])
                .is_none()
        );
    }

    #[test]
    fn arr_insight_jump_switches_tab_and_prefills_query() {
        let mut state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));
        state.set_movies(vec![
            RadarrMovie {
                id: 1,
                title: "Dune".to_owned(),
                year: 2021,
                ..RadarrMovie::default()
            },
            RadarrMovie {
                id: 2,
                title: "Arrival".to_owned(),
                year: 2016,
                ..RadarrMovie::default()
            },
        ]);
        state.set_series(vec![SonarrSeries {
            id: 3,
            title: "Severance".to_owned(),
            year: 2022,
            ..SonarrSeries::default()
        }]);

        state.jump_to_arr(RequestsTab::Movies, "Dune");
        assert_eq!(state.tab(), RequestsTab::Movies);
        assert_eq!(state.query(), "Dune");
        let visible_movies: Vec<&str> = state
            .visible_movies()
            .iter()
            .map(|movie| movie.title.as_str())
            .collect();
        assert_eq!(visible_movies, ["Dune"]);

        state.jump_to_arr(RequestsTab::Series, "Severance");
        assert_eq!(state.tab(), RequestsTab::Series);
        assert_eq!(state.query(), "Severance");
        let visible_series: Vec<&str> = state
            .series_rows()
            .iter()
            .map(|series| series.title.as_str())
            .collect();
        assert_eq!(visible_series, ["Severance"]);
    }

    #[test]
    fn arr_insight_badges_render_cleanly_across_themes() {
        use kattri_settings::ThemePreset;

        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            let colors = crate::theme::palette_for(preset);
            let mut state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));
            let requests = vec![
                seerr_request(1, "movie", "Dune", Some("2021"), Some(438631), None),
                seerr_request(2, "movie", "Arrival", Some("2016"), Some(329865), None),
                seerr_request(
                    3,
                    "movie",
                    "Blade Runner 2049",
                    Some("2017"),
                    Some(335984),
                    None,
                ),
                seerr_request(
                    4,
                    "tv",
                    "Severance",
                    Some("2022"),
                    Some(95396),
                    Some(371980),
                ),
            ];
            state.set_movies(vec![
                RadarrMovie {
                    id: 11,
                    tmdb_id: 438631,
                    title: "Dune".to_owned(),
                    year: 2021,
                    monitored: true,
                    ..RadarrMovie::default()
                },
                RadarrMovie {
                    id: 12,
                    tmdb_id: 329865,
                    title: "Arrival".to_owned(),
                    year: 2016,
                    monitored: true,
                    has_file: true,
                    ..RadarrMovie::default()
                },
                RadarrMovie {
                    id: 13,
                    tmdb_id: 335984,
                    title: "Blade Runner 2049".to_owned(),
                    year: 2017,
                    monitored: true,
                    ..RadarrMovie::default()
                },
            ]);
            state.set_series(vec![SonarrSeries {
                id: 21,
                tvdb_id: 371980,
                title: "Severance".to_owned(),
                year: 2022,
                monitored: true,
                statistics: SonarrSeasonStats {
                    episode_file_count: 8,
                    episode_count: 10,
                    ..SonarrSeasonStats::default()
                },
                ..SonarrSeries::default()
            }]);
            state.set_queue(QueueSnapshot {
                radarr: vec![RadarrQueueItem {
                    id: 77,
                    movie_id: 11,
                    title: "Dune.2021.2160p".to_owned(),
                    status: "downloading".to_owned(),
                    tracked_download_state: "downloading".to_owned(),
                    size: 100.0,
                    size_left: 58.0,
                    timeleft: "12m".to_owned(),
                }],
                sonarr: Vec::new(),
                radarr_status: QueueStatus::Loaded,
                sonarr_status: QueueStatus::Loaded,
            });
            let queue = state.queue.loaded().unwrap();
            let insights: Vec<_> = requests
                .iter()
                .map(|r| {
                    resolve_request_arr_insight(
                        r,
                        state.movies.rows(),
                        &queue.radarr,
                        state.series.rows(),
                        &queue.sonarr,
                    )
                })
                .collect();
            assert!(insights.iter().all(Option::is_some));
            state.set_requests(requests, insights);
            state.select_tab(RequestsTab::Requests);

            let context = egui::Context::default();
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let (_actions, chrome) = show(ui, &mut state, colors, None);
                    assert!(!chrome.open_service_connections);
                },
            );
            output.textures_delta.clear();
            assert_eq!(state.tab(), RequestsTab::Requests);
        }
    }

    #[test]
    fn request_search_stays_near_tabs_and_only_appears_when_connected() {
        use egui::accesskit::Role;
        let colors = crate::theme::palette_for(kattri_settings::ThemePreset::JellyfinDark);
        for tab in [
            RequestsTab::Discover,
            RequestsTab::Movies,
            RequestsTab::Series,
        ] {
            for (width, height, connected) in [
                (1152.0, 900.0, true),
                (720.0, 620.0, true),
                (720.0, 620.0, false),
            ] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut state = MediaRequestsState::with_services(ServiceConfig::new(
                    connected, connected, connected,
                ));
                state.select_tab(tab);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        show(ui, &mut state, colors, None);
                    },
                );
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.unwrap();
                let buttons = |name: &str| {
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| {
                            (n.role() == Role::Button && n.label() == Some(name))
                                .then(|| n.bounds())
                                .flatten()
                        })
                        .collect::<Vec<_>>()
                };
                assert_eq!(buttons("Service Connections").len(), 1);
                let search = tree
                    .nodes
                    .iter()
                    .find_map(|(_, n)| (n.role() == Role::TextInput).then(|| n.bounds()).flatten());
                assert_eq!(search.is_some(), connected);
                if let Some(field) = search {
                    let bottom = buttons("Queue")[0].y1;
                    assert!(
                        (0.0..=32.0).contains(&(field.y0 - bottom)),
                        "{tab:?}: {field:?} after {bottom}"
                    );
                }
            }
        }
    }

    #[test]
    fn redesigned_tabs_render_cleanly_across_themes() {
        use jellyfin_api::seerr::SeerrRequestedBy;
        use kattri_settings::ThemePreset;

        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            let colors = crate::theme::palette_for(preset);
            let mut state = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));
            state.set_discover(vec![
                SeerrSearchResult {
                    id: 1,
                    media_type: Some("movie".to_owned()),
                    title: Some("Dune: Part Three".to_owned()),
                    overview: Some("Return to Arrakis.".to_owned()),
                    release_date: Some("2026-12-18".to_owned()),
                    vote_average: Some(8.2),
                    poster_path: Some("/d3.jpg".to_owned()),
                    backdrop_path: Some("/d3-bg.jpg".to_owned()),
                    media_info: Some(SeerrMediaInfo {
                        id: 10,
                        status: SeerrMediaStatus::Unknown,
                        ..SeerrMediaInfo::default()
                    }),
                    ..SeerrSearchResult::default()
                },
                seerr_hit(2, "tv", SeerrMediaStatus::Processing),
            ]);
            let requests = vec![SeerrRequestResponse {
                id: 332,
                request_type: Some("movie".to_owned()),
                title: Some("Arrival".to_owned()),
                year: Some("2016".to_owned()),
                poster_path: Some("/arr.jpg".to_owned()),
                overview: Some("First contact.".to_owned()),
                requested_by: Some(SeerrRequestedBy {
                    display_name: Some("krishi".to_owned()),
                    ..SeerrRequestedBy::default()
                }),
                created_at: Some("2026-12-26T12:00:00Z".to_owned()),
                media: Some(SeerrMediaInfo {
                    id: 5,
                    status: SeerrMediaStatus::Available,
                    ..SeerrMediaInfo::default()
                }),
                ..SeerrRequestResponse::default()
            }];
            state.set_requests(requests, vec![]);
            state.set_movies(vec![RadarrMovie {
                id: 101,
                title: "Avatar: Fire and Ash".to_owned(),
                year: 2025,
                overview: "Pandora awaits.".to_owned(),
                monitored: true,
                has_file: false,
                status: "inCinemas".to_owned(),
                ..RadarrMovie::default()
            }]);
            state.set_series(vec![SonarrSeries {
                id: 202,
                title: "Cyberpunk: Edgerunners".to_owned(),
                year: 2022,
                overview: "Night City.".to_owned(),
                monitored: true,
                seasons: vec![SonarrSeason {
                    season_number: 1,
                    monitored: true,
                    statistics: SonarrSeasonStats {
                        episode_file_count: 8,
                        episode_count: 10,
                        ..SonarrSeasonStats::default()
                    },
                }],
                statistics: SonarrSeasonStats {
                    episode_file_count: 8,
                    episode_count: 10,
                    ..SonarrSeasonStats::default()
                },
                ..SonarrSeries::default()
            }]);
            state.expanded_series.insert(202);
            state.set_calendar(ReleaseSnapshot {
                movies: vec![RadarrMovie {
                    id: 303,
                    title: "Digger".to_owned(),
                    year: 2026,
                    in_cinemas: "2026-12-29T00:00:00Z".to_owned(),
                    ..RadarrMovie::default()
                }],
                episodes: vec![SonarrCalendarEpisode {
                    id: 404,
                    series_id: 202,
                    season_number: 1,
                    episode_number: 9,
                    title: "Humanity".to_owned(),
                    air_date_utc: "2026-12-30T00:00:00Z".to_owned(),
                    ..SonarrCalendarEpisode::default()
                }],
                radarr_status: QueueStatus::Loaded,
                sonarr_status: QueueStatus::Loaded,
            });
            state.calendar_month = Some((2026, 12));
            state.set_wanted(ReleaseSnapshot {
                movies: vec![RadarrMovie {
                    id: 505,
                    title: "Werwulf".to_owned(),
                    year: 2026,
                    ..RadarrMovie::default()
                }],
                episodes: vec![SonarrCalendarEpisode {
                    id: 606,
                    series_id: 202,
                    season_number: 1,
                    episode_number: 10,
                    title: "My Moon".to_owned(),
                    air_date_utc: "2026-12-20T00:00:00Z".to_owned(),
                    ..SonarrCalendarEpisode::default()
                }],
                radarr_status: QueueStatus::Loaded,
                sonarr_status: QueueStatus::Loaded,
            });
            state.set_queue(QueueSnapshot {
                radarr: vec![radarr_queue(1, "Dune.Part.Three", 100.0, 25.0)],
                sonarr: vec![sonarr_queue(2, "Edgerunners.S01E09", 100, 50)],
                radarr_status: QueueStatus::Loaded,
                sonarr_status: QueueStatus::Loaded,
            });

            for tab in RequestsTab::ALL {
                state.select_tab(tab);
                let context = egui::Context::default();
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let (_actions, chrome) =
                            show(ui, &mut state, colors, Some("Already requested in Seerr"));
                        assert!(!chrome.open_service_connections);
                    },
                );
                output.textures_delta.clear();
            }
        }
    }
}
