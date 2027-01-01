//! Typed Sonarr API client foundation.
//!
//! Requests carry the API key in the `X-Api-Key` header only. The key is held in
//! zeroizing memory, and debug output redacts both the key and the server
//! address; the key never appears in a URL, query string, error message, or log
//! field.

use std::{fmt, net::IpAddr, time::Duration};

use reqwest::{
    Client as HttpClient, Method, StatusCode,
    header::{self, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;
use zeroize::Zeroizing;

use crate::service_bridge::ServiceBridgeAuth;

/// Header that carries the Sonarr API key.
pub const SONARR_API_KEY_HEADER: &str = "X-Api-Key";

/// Default maximum JSON response body accepted from Sonarr.
pub const MAX_SONARR_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Authentication used by a Sonarr client. Local and bridge modes are
/// mutually exclusive so bridge requests never carry `X-Api-Key`.
#[derive(Clone)]
enum SonarrAuth {
    ApiKey(Zeroizing<String>),
    ServiceBridge(ServiceBridgeAuth),
}

/// Connection settings for one Sonarr server.
#[derive(Clone)]
pub struct SonarrConfig {
    base_url: Url,
    auth: SonarrAuth,
    allow_insecure_remote_http: bool,
}

impl SonarrConfig {
    /// Create a config from a Sonarr base URL and API key.
    ///
    /// The URL must be absolute HTTP(S), without userinfo, query, or fragment,
    /// so the API key cannot be placed in a URL. Plain HTTP to a public host is
    /// refused by [`SonarrClient::new`] unless
    /// [`SonarrConfig::with_insecure_remote_http`] is used.
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, SonarrError> {
        let base_url = Url::parse(base_url).map_err(|_| SonarrError::InvalidConfiguration)?;
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(SonarrError::InvalidConfiguration);
        }
        let api_key = Zeroizing::new(api_key.into());
        if api_key.is_empty()
            || api_key.chars().any(char::is_control)
            || HeaderValue::from_str(api_key.as_str()).is_err()
        {
            return Err(SonarrError::InvalidConfiguration);
        }
        Ok(Self {
            base_url,
            auth: SonarrAuth::ApiKey(api_key),
            allow_insecure_remote_http: false,
        })
    }

    /// Build a config that routes `/api/v3/...` through the Jetfin companion
    /// plugin on the configured Jellyfin server.
    pub(crate) fn for_service_bridge(
        client: &crate::JellyfinClient,
        session: &crate::Session,
    ) -> Result<Self, SonarrError> {
        let auth = ServiceBridgeAuth::new(client, session);
        let base_url = auth
            .service_base_url("sonarr")
            .map_err(|_| SonarrError::InvalidConfiguration)?;
        Ok(Self {
            base_url,
            auth: SonarrAuth::ServiceBridge(auth),
            // The bridge reuses JellyfinClient's already-validated transport.
            allow_insecure_remote_http: false,
        })
    }

    /// Explicitly allow plain HTTP to a public host. Prefer HTTPS whenever the
    /// server supports it.
    pub fn with_insecure_remote_http(mut self) -> Self {
        self.allow_insecure_remote_http = true;
        self
    }

    /// Configured base URL. It never contains the API key.
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }
}

impl fmt::Debug for SonarrConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SonarrConfig")
            .field("base_url", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

/// Typed failures from the Sonarr client.
///
/// No variant carries the base URL, the API key, or a response body.
#[derive(Debug, thiserror::Error)]
pub enum SonarrError {
    #[error("invalid Sonarr client configuration")]
    InvalidConfiguration,
    #[error("could not initialize the Sonarr HTTP client")]
    ClientInitialization,
    #[error("unencrypted HTTP to a public Sonarr server requires explicit opt-in")]
    InsecureRemoteTransport,
    #[error("Sonarr request failed")]
    Transport,
    #[error("could not connect to Sonarr")]
    Unreachable,
    #[error("Sonarr request timed out")]
    Timeout,
    #[error("Sonarr returned HTTP {0}")]
    HttpStatus(StatusCode),
    #[error("Sonarr rejected the API key (HTTP 401)")]
    Unauthorized,
    #[error("Sonarr returned an invalid response")]
    InvalidResponse,
    #[error("Sonarr response exceeded the client size limit")]
    ResponseTooLarge,
}

/// A Sonarr API client. Redirects and proxies are disabled so the API key
/// cannot be forwarded to another origin.
#[derive(Clone)]
pub struct SonarrClient {
    http: HttpClient,
    config: SonarrConfig,
}

impl fmt::Debug for SonarrClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SonarrClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SonarrClient {
    /// Build a client. Plain HTTP is accepted only for loopback, private, and
    /// link-local hosts, or when the config explicitly allows remote HTTP.
    pub fn new(config: SonarrConfig) -> Result<Self, SonarrError> {
        let http = match &config.auth {
            SonarrAuth::ApiKey(_) => {
                if config.base_url.scheme() == "http"
                    && !is_local_host(config.base_url.host_str().unwrap_or_default())
                    && !config.allow_insecure_remote_http
                {
                    return Err(SonarrError::InsecureRemoteTransport);
                }
                HttpClient::builder()
                    .redirect(Policy::none())
                    // A system or environment proxy could receive the API key, and a
                    // redirect could forward it to another origin.
                    .no_proxy()
                    .connect_timeout(CONNECT_TIMEOUT)
                    .timeout(REQUEST_TIMEOUT)
                    .build()
                    .map_err(|_| SonarrError::ClientInitialization)?
            }
            SonarrAuth::ServiceBridge(auth) => auth.http_client().clone(),
        };
        Ok(Self { http, config })
    }

    /// All series in the Sonarr library.
    pub async fn series(&self) -> Result<Vec<SonarrSeries>, SonarrError> {
        self.get_json(self.endpoint(&["api", "v3", "series"])).await
    }

    /// All configured quality profiles.
    pub async fn quality_profiles(&self) -> Result<Vec<SonarrQualityProfile>, SonarrError> {
        self.get_json(self.endpoint(&["api", "v3", "qualityprofile"]))
            .await
    }

    /// All configured root folders.
    pub async fn root_folders(&self) -> Result<Vec<SonarrRootFolder>, SonarrError> {
        self.get_json(self.endpoint(&["api", "v3", "rootfolder"]))
            .await
    }

    /// Current download queue records.
    pub async fn queue(&self) -> Result<Vec<SonarrQueueItem>, SonarrError> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct QueueRecords {
            records: Vec<SonarrQueueItem>,
        }

        let page: QueueRecords = self
            .get_json(self.endpoint(&["api", "v3", "queue"]))
            .await?;
        Ok(page.records)
    }

    /// Upcoming episodes between `start` and `end` (ISO dates, e.g. `YYYY-MM-DD`).
    pub async fn calendar(
        &self,
        start: &str,
        end: &str,
    ) -> Result<Vec<SonarrCalendarEpisode>, SonarrError> {
        let mut url = self.endpoint(&["api", "v3", "calendar"]);
        url.query_pairs_mut()
            .append_pair("start", start)
            .append_pair("end", end)
            .append_pair("includeSeries", "true");
        self.get_json(url).await
    }

    /// Missing episodes from `/api/v3/wanted/missing`.
    pub async fn wanted_missing(
        &self,
        page_size: u32,
    ) -> Result<Vec<SonarrCalendarEpisode>, SonarrError> {
        let mut url = self.endpoint(&["api", "v3", "wanted", "missing"]);
        url.query_pairs_mut()
            .append_pair("pageSize", &page_size.clamp(1, 200).to_string())
            .append_pair("includeSeries", "true");
        let page: SonarrEpisodePage = self.get_json(url).await?;
        Ok(page.records)
    }

    /// Interactive torrent/usenet release lookup for a series (`/api/v3/release?seriesId=`).
    pub async fn releases_for_series(
        &self,
        series_id: i64,
    ) -> Result<Vec<SonarrRelease>, SonarrError> {
        let mut url = self.endpoint(&["api", "v3", "release"]);
        url.query_pairs_mut()
            .append_pair("seriesId", &series_id.to_string());
        self.get_json(url).await
    }

    /// Interactive torrent/usenet release lookup for an episode (`/api/v3/release?episodeId=`).
    pub async fn releases_for_episode(
        &self,
        episode_id: i64,
    ) -> Result<Vec<SonarrRelease>, SonarrError> {
        let mut url = self.endpoint(&["api", "v3", "release"]);
        url.query_pairs_mut()
            .append_pair("episodeId", &episode_id.to_string());
        self.get_json(url).await
    }

    /// Add a series to the library.
    pub async fn add_series(
        &self,
        request: &AddSonarrSeriesRequest,
    ) -> Result<SonarrSeries, SonarrError> {
        self.post_json(self.endpoint(&["api", "v3", "series"]), request)
            .await
    }

    /// Run a management command such as a series, season, or episode search.
    pub async fn run_command(
        &self,
        command: &SonarrCommand,
    ) -> Result<SonarrCommandAck, SonarrError> {
        self.post_json(self.endpoint(&["api", "v3", "command"]), command)
            .await
    }

    /// Set series-level monitored flags with `PUT /api/v3/series/editor`.
    ///
    /// Returns the series Sonarr updated, so a caller can read back the new
    /// state instead of assuming the write succeeded.
    pub async fn set_series_monitored(
        &self,
        request: &SonarrSeriesEditorRequest,
    ) -> Result<Vec<SonarrSeries>, SonarrError> {
        self.send(self.series_editor_request(request)).await
    }

    /// Set season monitored flags with `POST /api/v3/seasonpass`.
    ///
    /// Without monitoring options Sonarr changes season flags only and
    /// leaves episode flags unchanged.
    pub async fn set_seasons_monitored(
        &self,
        request: &SonarrSeasonPassRequest,
    ) -> Result<SonarrSeasonPassAck, SonarrError> {
        self.send(self.season_pass_request(request)).await
    }

    fn series_editor_request(
        &self,
        request: &SonarrSeriesEditorRequest,
    ) -> reqwest::RequestBuilder {
        self.authorized_request(
            Method::PUT,
            self.endpoint(&["api", "v3", "series", "editor"]),
        )
        .json(request)
    }

    fn season_pass_request(&self, request: &SonarrSeasonPassRequest) -> reqwest::RequestBuilder {
        self.authorized_request(Method::POST, self.endpoint(&["api", "v3", "seasonpass"]))
            .json(request)
    }

    /// Builds `base` plus `segments` as percent-encoded path segments.
    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.config.base_url.clone();
        // `SonarrConfig::new` accepts only http(s) URLs with a host, and those
        // always take path segments, so the error case is unreachable. It
        // returns the base instead of panicking.
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty();
            path.extend(segments.iter().copied());
        }
        url
    }

    fn authorized_request(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        match &self.config.auth {
            SonarrAuth::ApiKey(api_key) => self
                .http
                .request(method, url)
                .header(SONARR_API_KEY_HEADER, api_key.as_str())
                .header(header::ACCEPT, "application/json"),
            SonarrAuth::ServiceBridge(auth) => auth.authenticate(self.http.request(method, url)),
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, url: Url) -> Result<T, SonarrError> {
        self.send(self.authorized_request(Method::GET, url)).await
    }

    async fn post_json<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        url: Url,
        body: &B,
    ) -> Result<T, SonarrError> {
        self.send(self.authorized_request(Method::POST, url).json(body))
            .await
    }

    async fn send<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, SonarrError> {
        let response = request.send().await.map_err(transport_error)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(SonarrError::Unauthorized);
        }
        if !status.is_success() {
            return Err(SonarrError::HttpStatus(status));
        }
        decode_bounded(response, MAX_SONARR_RESPONSE_BYTES).await
    }
}

/// Reject plain HTTP to hosts that are not on the local machine or network.
fn is_local_host(host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    // `.localhost` is reserved by RFC 6761. A `.local` name can be answered by
    // any LAN peer, so it needs the explicit opt-in instead.
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Ok(IpAddr::V6(address)) => {
            if address.is_loopback() || address.is_unicast_link_local() {
                return true;
            }
            address.segments()[0] & 0xfe00 == 0xfc00
        }
        Err(_) => false,
    }
}

/// Decode one successful JSON response without reading more than `limit` bytes.
///
/// The raw body is zeroized after parsing, and deserialization failures do not
/// expose any of its text.
pub async fn decode_bounded<T: DeserializeOwned>(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<T, SonarrError> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(SonarrError::ResponseTooLarge);
    }

    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(SonarrError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| SonarrError::InvalidResponse)
}

/// Map a failed send to a typed error without copying request details.
fn transport_error(error: reqwest::Error) -> SonarrError {
    if error.is_timeout() {
        SonarrError::Timeout
    } else if error.is_connect() {
        SonarrError::Unreachable
    } else {
        SonarrError::Transport
    }
}

/// One artwork entry returned by Sonarr (`MediaCover`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrImage {
    pub cover_type: String,
    pub remote_url: String,
    pub url: String,
}

/// One series in the Sonarr library.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeries {
    pub id: i64,
    pub tvdb_id: i64,
    pub imdb_id: Option<String>,
    pub title: String,
    pub year: i64,
    pub overview: String,
    pub monitored: bool,
    pub status: String,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
    pub seasons: Vec<SonarrSeason>,
    /// Sonarr returns the same counters for series and season statistics;
    /// series-only fields such as `seasonCount` are ignored.
    pub statistics: SonarrSeasonStats,
    pub images: Vec<SonarrImage>,
}

impl SonarrSeries {
    /// Safe HTTPS remote poster URL when present.
    pub fn poster_url(&self) -> Option<&str> {
        self.image_url("poster")
    }

    /// Safe HTTPS remote fanart URL when present.
    pub fn fanart_url(&self) -> Option<&str> {
        self.image_url("fanart")
    }

    fn image_url(&self, kind: &str) -> Option<&str> {
        self.images
            .iter()
            .find(|img| img.cover_type.eq_ignore_ascii_case(kind))
            .map(|img| img.remote_url.trim())
            .filter(|url| url.starts_with("https://"))
    }
}

/// One upcoming or missing episode from `/api/v3/calendar` or `/api/v3/wanted/missing`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrCalendarEpisode {
    pub id: i64,
    pub series_id: i64,
    pub season_number: i64,
    pub episode_number: i64,
    pub title: String,
    pub air_date_utc: String,
    pub has_file: bool,
    pub monitored: bool,
    pub series: Option<SonarrSeries>,
}

/// Paged episode envelope used by `/api/v3/wanted/missing`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrEpisodePage {
    pub records: Vec<SonarrCalendarEpisode>,
    pub total_records: u64,
}

/// One torrent/usenet release returned by `/api/v3/release`.
///
/// `Debug` redacts `guid`, `download_url`, and `magnet_url` because indexer
/// links often carry private API keys or passkeys.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrRelease {
    pub guid: String,
    pub title: String,
    pub indexer: String,
    pub protocol: String,
    pub size: u64,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub info_hash: Option<String>,
    pub magnet_url: Option<String>,
    pub download_url: Option<String>,
    pub approved: bool,
    pub rejected: bool,
    pub rejections: Vec<String>,
}

impl fmt::Debug for SonarrRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SonarrRelease")
            .field("title", &self.title)
            .field("indexer", &self.indexer)
            .field("protocol", &self.protocol)
            .field("size", &self.size)
            .field("seeders", &self.seeders)
            .field("has_info_hash", &self.info_hash.is_some())
            .field("has_magnet", &self.magnet_url.is_some())
            .field("guid", &"[REDACTED]")
            .field("download_url", &"[REDACTED]")
            .field("magnet_url", &"[REDACTED]")
            .finish()
    }
}

impl SonarrRelease {
    /// Returns `true` when this release uses BitTorrent.
    pub fn is_torrent(&self) -> bool {
        self.protocol.eq_ignore_ascii_case("torrent")
            || self.magnet_url.is_some()
            || self.info_hash.is_some()
    }

    /// Validated `magnet:?` URI or synthesized URI from a valid 40-hex/32-base32 infoHash.
    pub fn magnet_uri(&self) -> Option<String> {
        if let Some(m) = self.magnet_url.as_deref() {
            let trimmed = m.trim();
            if trimmed.starts_with("magnet:?")
                && trimmed.len() <= 2048
                && !trimmed.chars().any(char::is_control)
            {
                return Some(trimmed.to_owned());
            }
        }
        let hash = self.info_hash.as_deref()?.trim();
        if (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            || (hash.len() == 32
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)))
        {
            return Some(format!("magnet:?xt=urn:btih:{hash}"));
        }
        None
    }

    /// Validated lowercase infoHash when present.
    pub fn validated_info_hash(&self) -> Option<String> {
        let hash = self.info_hash.as_deref()?.trim();
        let valid = (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            || (hash.len() == 32
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)));
        valid.then(|| hash.to_ascii_lowercase())
    }
}

/// One season of a series.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeason {
    pub season_number: i64,
    pub monitored: bool,
    pub statistics: SonarrSeasonStats,
}

/// Episode and disk counters for a season.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeasonStats {
    pub episode_file_count: u64,
    pub episode_count: u64,
    pub total_episode_count: u64,
    pub size_on_disk: u64,
}

impl SonarrSeasonStats {
    /// Episodes known to Sonarr without a file on disk.
    pub fn missing_episode_count(&self) -> u64 {
        self.episode_count.saturating_sub(self.episode_file_count)
    }

    /// Fraction of known episodes with a file, in `0.0..=1.0`.
    pub fn completion_fraction(&self) -> f64 {
        if self.episode_count == 0 {
            return 0.0;
        }
        (self.episode_file_count as f64 / self.episode_count as f64).clamp(0.0, 1.0)
    }
}

/// A Sonarr quality profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrQualityProfile {
    pub id: i64,
    pub name: String,
    pub upgrade_allowed: bool,
}

/// A Sonarr root folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrRootFolder {
    pub id: i64,
    pub path: String,
    pub accessible: bool,
    pub free_space: u64,
}

/// One item in the Sonarr download queue.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrQueueItem {
    pub id: i64,
    pub series_id: i64,
    pub episode_id: i64,
    pub title: String,
    pub status: String,
    pub tracked_download_state: String,
    pub size: u64,
    pub size_left: u64,
    pub timeleft: String,
}

impl SonarrQueueItem {
    /// Bytes already transferred, never more than `size`.
    pub fn downloaded_bytes(&self) -> u64 {
        self.size.saturating_sub(self.size_left)
    }

    /// Transfer progress in `0.0..=1.0`.
    pub fn progress_fraction(&self) -> f64 {
        if self.size == 0 {
            return 0.0;
        }
        (self.downloaded_bytes() as f64 / self.size as f64).clamp(0.0, 1.0)
    }
}

/// Body for adding a series to the Sonarr library.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AddSonarrSeriesRequest {
    pub tvdb_id: i64,
    pub title: String,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
    pub monitored: bool,
    pub season_folder: bool,
    pub search_for_missing: bool,
}

/// Body for `PUT /api/v3/series/editor`.
///
/// Sonarr's series editor updates every listed series in one call. Only the
/// fields present here are sent, so other series settings stay unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeriesEditorRequest {
    /// Sonarr internal series ids, not TVDB ids.
    pub series_ids: Vec<i64>,
    pub monitored: bool,
}

impl SonarrSeriesEditorRequest {
    /// Set the series-level monitored flag for every listed series.
    pub fn new(series_ids: impl IntoIterator<Item = i64>, monitored: bool) -> Self {
        Self {
            series_ids: series_ids.into_iter().collect(),
            monitored,
        }
    }
}

/// Body for `POST /api/v3/seasonpass`.
///
/// Sonarr applies the listed season flags. Episode monitoring is re-evaluated
/// only when `monitoringOptions` is sent, which this request does not model,
/// so a season toggle leaves episode flags unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeasonPassRequest {
    pub series: Vec<SonarrSeasonPassSeries>,
}

impl SonarrSeasonPassRequest {
    /// Set the monitored flag for one season of one series.
    pub fn new(series_id: i64, season_number: i64, monitored: bool) -> Self {
        Self {
            series: vec![SonarrSeasonPassSeries {
                id: series_id,
                seasons: vec![SonarrSeasonPassSeason {
                    season_number,
                    monitored,
                }],
            }],
        }
    }
}

/// One series in a [`SonarrSeasonPassRequest`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeasonPassSeries {
    /// Sonarr internal series id, not the TVDB id.
    pub id: i64,
    pub seasons: Vec<SonarrSeasonPassSeason>,
}

/// One season in a [`SonarrSeasonPassRequest`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrSeasonPassSeason {
    pub season_number: i64,
    pub monitored: bool,
}

/// Sonarr's empty `202 Accepted` body for a season pass update.
///
/// The endpoint returns `{}`; unknown fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SonarrSeasonPassAck {
    #[serde(skip)]
    _private: (),
}

/// Body for Sonarr's `POST /api/v3/command` management endpoint.
///
/// Search commands use Sonarr's documented names. Sonarr does not register a
/// monitoring command; use [`SonarrSeriesEditorRequest`] with
/// [`SonarrClient::set_series_monitored`], or [`SonarrSeasonPassRequest`] with
/// [`SonarrClient::set_seasons_monitored`], for monitored toggles.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrCommand {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub episode_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitored: Option<bool>,
}

impl SonarrCommand {
    /// Search every episode of one series.
    pub fn series_search(series_id: i64) -> Self {
        Self {
            name: "SeriesSearch".to_owned(),
            series_id: Some(series_id),
            ..Self::default()
        }
    }

    /// Search every episode of one season.
    pub fn season_search(series_id: i64, season_number: i64) -> Self {
        Self {
            name: "SeasonSearch".to_owned(),
            series_id: Some(series_id),
            season_number: Some(season_number),
            ..Self::default()
        }
    }

    /// Search specific episodes.
    pub fn episode_search(episode_ids: Vec<i64>) -> Self {
        Self {
            name: "EpisodeSearch".to_owned(),
            episode_ids,
            ..Self::default()
        }
    }

    /// Set the monitored flag for one season.
    ///
    /// Sonarr v3 does not register this command. Prefer
    /// [`SonarrClient::set_seasons_monitored`].
    pub fn season_monitor(series_id: i64, season_number: i64, monitored: bool) -> Self {
        Self {
            name: "SeasonMonitor".to_owned(),
            series_id: Some(series_id),
            season_number: Some(season_number),
            monitored: Some(monitored),
            ..Self::default()
        }
    }

    /// Set the monitored flag for one series.
    ///
    /// Sonarr v3 does not register this command. Prefer
    /// [`SonarrClient::set_series_monitored`].
    pub fn series_monitor(series_id: i64, monitored: bool) -> Self {
        Self {
            name: "SeriesMonitor".to_owned(),
            series_id: Some(series_id),
            monitored: Some(monitored),
            ..Self::default()
        }
    }
}

/// Sonarr's acknowledgement for an accepted command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SonarrCommandAck {
    pub id: i64,
    pub name: String,
    pub status: String,
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn plain_http_to_a_remote_host_is_refused() {
        let config =
            SonarrConfig::new("http://sonarr.example.com:8989", "key").expect("valid config");
        assert!(matches!(
            SonarrClient::new(config),
            Err(SonarrError::InsecureRemoteTransport)
        ));
    }

    #[test]
    fn plain_http_to_a_remote_host_can_be_explicitly_allowed() {
        let config = SonarrConfig::new("http://sonarr.example.com:8989", "key")
            .expect("valid config")
            .with_insecure_remote_http();
        assert!(SonarrClient::new(config).is_ok());
    }

    #[test]
    fn plain_http_to_loopback_and_private_hosts_is_allowed() {
        for base in [
            "http://127.0.0.1:8989",
            "http://localhost:8989",
            "http://[::1]:8989",
            "http://192.168.1.10:8989",
        ] {
            let config = SonarrConfig::new(base, "key").expect("valid config");
            assert!(SonarrClient::new(config).is_ok(), "{base}");
        }
    }

    #[test]
    fn https_to_a_remote_host_is_allowed() {
        let config = SonarrConfig::new("https://sonarr.example.com", "key").expect("valid config");
        assert!(SonarrClient::new(config).is_ok());
    }

    #[test]
    fn config_rejects_userinfo_query_and_fragment() {
        for base in [
            "https://user:pass@sonarr.example.com",
            "https://sonarr.example.com/?apikey=secret",
            "https://sonarr.example.com/#secret",
        ] {
            assert!(
                matches!(
                    SonarrConfig::new(base, "key"),
                    Err(SonarrError::InvalidConfiguration)
                ),
                "{base}"
            );
        }
    }

    #[test]
    fn config_rejects_empty_or_invalid_api_keys() {
        for key in ["", "bad\r\nkey", "bad\u{7f}key"] {
            assert!(
                matches!(
                    SonarrConfig::new("https://sonarr.example.com", key),
                    Err(SonarrError::InvalidConfiguration)
                ),
                "{key:?}"
            );
        }
    }

    #[test]
    fn api_key_and_base_url_are_redacted_from_debug_output() {
        let secret = "super-secret-api-key";
        let config = SonarrConfig::new("https://sonarr.example.com", secret).expect("valid config");
        let debug = format!("{config:?}");
        assert!(!debug.contains(secret));
        assert!(!debug.contains("sonarr.example.com"));
        assert!(!debug.contains("https://"));
        assert!(debug.contains("[REDACTED]"));

        let client = SonarrClient::new(config).expect("client");
        let debug = format!("{client:?}");
        assert!(!debug.contains(secret));
        assert!(!debug.contains("sonarr.example.com"));
        assert!(debug.contains("[REDACTED]"));
    }

    fn test_client() -> SonarrClient {
        SonarrClient::new(SonarrConfig::new("http://127.0.0.1:8989", "key").expect("config"))
            .expect("client")
    }

    #[test]
    fn series_editor_request_matches_sonarr_v3() {
        let client = test_client();
        let payload = SonarrSeriesEditorRequest::new([7], false);
        assert_eq!(
            serde_json::to_value(&payload).expect("editor body"),
            serde_json::json!({ "seriesIds": [7], "monitored": false })
        );

        let request = client
            .series_editor_request(&payload)
            .build()
            .expect("editor request");
        assert_eq!(request.method(), Method::PUT);
        assert_eq!(request.url().path(), "/api/v3/series/editor");
        assert_eq!(
            request.body().and_then(|body| body.as_bytes()),
            Some(br#"{"seriesIds":[7],"monitored":false}"#.as_slice())
        );
    }

    #[test]
    fn season_pass_request_matches_sonarr_v3() {
        let client = test_client();
        let payload = SonarrSeasonPassRequest::new(7, 2, true);
        assert_eq!(
            serde_json::to_value(&payload).expect("season pass body"),
            serde_json::json!({
                "series": [
                    { "id": 7, "seasons": [{ "seasonNumber": 2, "monitored": true }] }
                ]
            })
        );

        let request = client
            .season_pass_request(&payload)
            .build()
            .expect("season pass request");
        assert_eq!(request.method(), Method::POST);
        assert_eq!(request.url().path(), "/api/v3/seasonpass");
        assert_eq!(
            request.body().and_then(|body| body.as_bytes()),
            Some(
                br#"{"series":[{"id":7,"seasons":[{"seasonNumber":2,"monitored":true}]}]}"#
                    .as_slice()
            )
        );
    }

    #[test]
    fn season_pass_ack_decodes_the_empty_accepted_body() {
        let ack: SonarrSeasonPassAck = serde_json::from_str("{}").expect("empty accepted body");
        assert_eq!(ack, SonarrSeasonPassAck::default());
    }

    #[test]
    fn series_json_ignores_unknown_fields() {
        let json = r#"{
            "id": 7,
            "tvdbId": 1234,
            "title": "Example",
            "year": 2020,
            "monitored": true,
            "status": "continuing",
            "qualityProfileId": 3,
            "rootFolderPath": "/tv",
            "unknownTopLevel": {"nested": true},
            "seasons": [{
                "seasonNumber": 1,
                "monitored": true,
                "unknownSeason": 5,
                "statistics": {
                    "episodeFileCount": 8,
                    "episodeCount": 10,
                    "totalEpisodeCount": 12,
                    "sizeOnDisk": 900,
                    "percentOfEpisodes": 80.0
                }
            }],
            "statistics": {
                "episodeFileCount": 8,
                "episodeCount": 10,
                "totalEpisodeCount": 12,
                "sizeOnDisk": 900,
                "seasonCount": 1
            }
        }"#;

        let series: SonarrSeries = serde_json::from_str(json).expect("series");
        assert_eq!(series.id, 7);
        assert_eq!(series.tvdb_id, 1234);
        assert_eq!(series.title, "Example");
        assert_eq!(series.year, 2020);
        assert!(series.monitored);
        assert_eq!(series.status, "continuing");
        assert_eq!(series.quality_profile_id, 3);
        assert_eq!(series.root_folder_path, "/tv");
        assert_eq!(series.seasons.len(), 1);
        assert_eq!(series.seasons[0].season_number, 1);
        assert_eq!(series.seasons[0].statistics.episode_file_count, 8);
        assert_eq!(series.statistics.missing_episode_count(), 2);
    }

    #[test]
    fn add_series_request_round_trips_through_json() {
        let request = AddSonarrSeriesRequest {
            tvdb_id: 1234,
            title: "Example".to_owned(),
            quality_profile_id: 3,
            root_folder_path: "/tv".to_owned(),
            monitored: true,
            season_folder: true,
            search_for_missing: false,
        };

        let json = serde_json::to_string(&request).expect("serialize");
        assert!(json.contains("\"tvdbId\":1234"));
        assert!(json.contains("\"searchForMissing\":false"));

        let parsed: AddSonarrSeriesRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, request);
    }

    #[test]
    fn command_payloads_omit_unset_fields() {
        let search = SonarrCommand::season_search(4, 2);
        let json = serde_json::to_value(&search).expect("serialize");
        assert_eq!(json["name"], "SeasonSearch");
        assert_eq!(json["seriesId"], 4);
        assert_eq!(json["seasonNumber"], 2);
        assert!(json.get("episodeIds").is_none());
        assert!(json.get("monitored").is_none());

        let monitor = SonarrCommand::series_monitor(4, false);
        let json = serde_json::to_value(&monitor).expect("serialize");
        assert_eq!(json["name"], "SeriesMonitor");
        assert_eq!(json["monitored"], false);
        assert!(json.get("seasonNumber").is_none());
    }

    #[test]
    fn queue_json_ignores_unknown_fields() {
        let json = r#"{
            "id": 1,
            "seriesId": 2,
            "episodeId": 3,
            "title": "Example",
            "status": "downloading",
            "trackedDownloadState": "downloading",
            "size": 1000,
            "sizeLeft": 250,
            "timeleft": "00:01:00",
            "downloadClient": "qBittorrent"
        }"#;

        let item: SonarrQueueItem = serde_json::from_str(json).expect("queue item");
        assert_eq!(item.series_id, 2);
        assert_eq!(item.tracked_download_state, "downloading");
        assert_eq!(item.downloaded_bytes(), 750);
        assert!((item.progress_fraction() - 0.75).abs() < 1e-9);
    }

    #[test]
    fn season_statistics_completion_math_is_bounded() {
        let stats = SonarrSeasonStats {
            episode_file_count: 5,
            episode_count: 10,
            total_episode_count: 12,
            size_on_disk: 1024,
        };
        assert_eq!(stats.missing_episode_count(), 5);
        assert!((stats.completion_fraction() - 0.5).abs() < 1e-9);

        let overfull = SonarrSeasonStats {
            episode_file_count: 20,
            episode_count: 10,
            ..SonarrSeasonStats::default()
        };
        assert_eq!(overfull.missing_episode_count(), 0);
        assert!((overfull.completion_fraction() - 1.0).abs() < 1e-9);

        assert_eq!(SonarrSeasonStats::default().completion_fraction(), 0.0);
    }

    #[test]
    fn queue_progress_math_handles_empty_and_overreported_sizes() {
        let empty = SonarrQueueItem::default();
        assert_eq!(empty.downloaded_bytes(), 0);
        assert_eq!(empty.progress_fraction(), 0.0);

        let remaining_larger = SonarrQueueItem {
            size: 100,
            size_left: 400,
            ..SonarrQueueItem::default()
        };
        assert_eq!(remaining_larger.downloaded_bytes(), 0);
        assert_eq!(remaining_larger.progress_fraction(), 0.0);
    }

    async fn response(bytes: Vec<u8>) -> reqwest::Response {
        let (url, task) = serve_once(bytes).await;
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client")
            .get(url)
            .send()
            .await
            .expect("local response headers");
        task.await.expect("fixture finishes");
        response
    }

    async fn serve_once(bytes: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("local fixture");
        let address = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("fixture request");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let count = socket.read(&mut buffer).await.expect("request headers");
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
                assert!(request.len() <= 16 * 1024);
            }
            socket.write_all(&bytes).await.expect("fixture response");
        });
        (format!("http://{address}"), task)
    }

    #[tokio::test]
    async fn oversized_declared_body_is_refused() {
        let headers = b"HTTP/1.1 200 OK\r\nContent-Length: 65\r\nConnection: close\r\n\r\n";
        let result =
            decode_bounded::<serde_json::Value>(response(headers.to_vec()).await, 64).await;
        assert!(matches!(result, Err(SonarrError::ResponseTooLarge)));
    }

    #[tokio::test]
    async fn oversized_chunked_body_is_refused() {
        let bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\n[123\r\n4\r\n456]\r\n0\r\n\r\n";
        let result = decode_bounded::<serde_json::Value>(response(bytes.to_vec()).await, 7).await;
        assert!(matches!(result, Err(SonarrError::ResponseTooLarge)));
    }

    #[tokio::test]
    async fn invalid_json_does_not_expose_the_body() {
        let sentinel = "not-json-secret-sentinel";
        let bytes = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sentinel.len(),
            sentinel
        )
        .into_bytes();
        let error = decode_bounded::<serde_json::Value>(response(bytes).await, 1024)
            .await
            .expect_err("malformed response");
        assert!(matches!(error, SonarrError::InvalidResponse));
        assert!(!format!("{error} {error:?}").contains(sentinel));
    }
}
