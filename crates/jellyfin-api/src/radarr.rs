//! Typed Radarr API foundation.
//!
//! Radarr is a separate REST service from Jellyfin, so this module defines its
//! own client, configuration, DTOs, and error type instead of using the
//! Jellyfin client or its error enum. Requests authenticate with the
//! `X-Api-Key` header only: the key lives in zeroizing memory, never enters a
//! URL, and `Debug` redacts both the key and the server address. Responses are
//! decoded through a byte-bounded reader, and every DTO accepts missing or
//! unknown fields so a Radarr upgrade cannot break parsing.

use std::{fmt, time::Duration};

use reqwest::{Client as HttpClient, Method, Response, StatusCode, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;
use zeroize::Zeroizing;

use crate::is_local_host;
use crate::service_bridge::ServiceBridgeAuth;

/// Default byte budget for one Radarr JSON response.
pub const MAX_RADARR_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Header that carries the Radarr API key. The key is never a query parameter.
pub const RADARR_API_KEY_HEADER: &str = "X-Api-Key";

/// Radarr command name that searches releases for the given movies.
pub const MOVIES_SEARCH_COMMAND: &str = "MoviesSearch";

const API_PREFIX: [&str; 2] = ["api", "v3"];

/// Authentication used by a Radarr client.
///
/// A local Radarr server uses its own `X-Api-Key`; the companion bridge uses
/// the signed-in Jellyfin session through the same-origin proxy. The two modes
/// are mutually exclusive so a bridge request can never carry `X-Api-Key`.
#[derive(Clone)]
enum RadarrAuth {
    ApiKey(Zeroizing<String>),
    ServiceBridge(ServiceBridgeAuth),
}

/// Connection settings for one Radarr server.
#[derive(Clone)]
pub struct RadarrConfig {
    base_url: Url,
    auth: RadarrAuth,
    allow_insecure_remote_http: bool,
}

impl RadarrConfig {
    /// Create a config from a Radarr base URL and API key.
    ///
    /// `base_url` must be an absolute `http` or `https` URL with a host and
    /// without credentials, a query string, or a fragment. The API key must be
    /// non-empty printable ASCII so it is always a valid header value.
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, RadarrError> {
        let api_key = Zeroizing::new(api_key.into());
        let base_url = Url::parse(base_url).map_err(|_| RadarrError::InvalidConfiguration)?;
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(RadarrError::InvalidConfiguration);
        }
        if api_key.is_empty() || !api_key.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
            return Err(RadarrError::InvalidConfiguration);
        }
        Ok(Self {
            base_url,
            auth: RadarrAuth::ApiKey(api_key),
            allow_insecure_remote_http: false,
        })
    }

    /// Build a config that routes `/api/v3/...` through the Jetfin companion
    /// plugin on the configured Jellyfin server.
    pub(crate) fn for_service_bridge(
        client: &crate::JellyfinClient,
        session: &crate::Session,
    ) -> Result<Self, RadarrError> {
        let auth = ServiceBridgeAuth::new(client, session);
        let base_url = auth
            .service_base_url("radarr")
            .map_err(|_| RadarrError::InvalidConfiguration)?;
        Ok(Self {
            base_url,
            auth: RadarrAuth::ServiceBridge(auth),
            // The bridge reuses JellyfinClient's already-validated transport.
            allow_insecure_remote_http: false,
        })
    }

    /// Explicitly allow plain HTTP to a public Radarr host. Prefer HTTPS.
    pub fn with_insecure_remote_http(mut self) -> Self {
        self.allow_insecure_remote_http = true;
        self
    }

    /// The configured base URL. It never contains the API key.
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Build an `/api/v3/...` URL. Path segments are validated and encoded, so
    /// a caller cannot append a query string or escape the API root.
    fn endpoint(&self, path: &[&str]) -> Result<Url, RadarrError> {
        let mut url = self.base_url.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| RadarrError::InvalidConfiguration)?;
            segments.pop_if_empty();
            for segment in API_PREFIX.iter().copied().chain(path.iter().copied()) {
                if segment.is_empty()
                    || matches!(segment, "." | "..")
                    || segment.contains(['/', '\\'])
                {
                    return Err(RadarrError::InvalidConfiguration);
                }
                segments.push(segment);
            }
        }
        Ok(url)
    }
}

impl fmt::Debug for RadarrConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RadarrConfig")
            .field("base_url", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

/// A minimal Radarr HTTP client: header-only authentication, no redirects, and
/// bounded JSON decoding.
#[derive(Clone)]
pub struct RadarrClient {
    http: HttpClient,
    config: RadarrConfig,
}

impl fmt::Debug for RadarrClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RadarrClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl RadarrClient {
    /// Build a client. Plain HTTP to a public host is refused unless the
    /// config opted in with [`RadarrConfig::with_insecure_remote_http`].
    pub fn new(config: RadarrConfig) -> Result<Self, RadarrError> {
        let http = match &config.auth {
            RadarrAuth::ApiKey(_) => {
                if config.base_url.scheme() == "http"
                    && !is_local_host(config.base_url.host_str().unwrap_or_default())
                    && !config.allow_insecure_remote_http
                {
                    return Err(RadarrError::InsecureRemoteTransport);
                }
                HttpClient::builder()
                    .redirect(Policy::none())
                    // The API key must not travel through a system or environment proxy.
                    .no_proxy()
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(Duration::from_secs(60))
                    .build()
                    .map_err(|_| RadarrError::ClientInitialization)?
            }
            // Share the Jellyfin client so base path, TLS/mTLS, extra headers,
            // no-proxy and no-redirect settings stay identical.
            RadarrAuth::ServiceBridge(auth) => auth.http_client().clone(),
        };
        Ok(Self { http, config })
    }

    /// The client configuration, whose `Debug` output redacts the API key.
    pub fn config(&self) -> &RadarrConfig {
        &self.config
    }

    /// Build an authenticated request under `/api/v3`. The API key is sent as
    /// the `X-Api-Key` header only, never as a query parameter.
    pub fn request(
        &self,
        method: Method,
        path: &[&str],
    ) -> Result<reqwest::RequestBuilder, RadarrError> {
        let url = self.config.endpoint(path)?;
        match &self.config.auth {
            RadarrAuth::ApiKey(api_key) => Ok(self
                .http
                .request(method, url)
                .header(RADARR_API_KEY_HEADER, api_key.as_str())),
            RadarrAuth::ServiceBridge(auth) => {
                Ok(auth.authenticate(self.http.request(method, url)))
            }
        }
    }

    /// Send a request and decode a successful JSON response with the default bound.
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, RadarrError> {
        let response = request.send().await.map_err(transport_error)?;
        decode_response(response, MAX_RADARR_RESPONSE_BYTES).await
    }
}

/// Decode a successful response with the default byte bound.
async fn decode_response<T: DeserializeOwned>(
    response: Response,
    limit: usize,
) -> Result<T, RadarrError> {
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(status));
    }
    decode_bounded(response, limit).await
}

/// Decode a JSON body, rejecting it before or during reading when it exceeds
/// `limit` bytes. Covers declared lengths as well as chunked and
/// close-delimited bodies.
pub async fn decode_bounded<T: DeserializeOwned>(
    mut response: Response,
    limit: usize,
) -> Result<T, RadarrError> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(RadarrError::ResponseTooLarge);
    }
    // Keep the raw body in zeroizing, bounded memory like the other API bodies
    // in this crate; it can carry account or download metadata.
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(RadarrError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| RadarrError::InvalidResponse)
}

fn status_error(status: StatusCode) -> RadarrError {
    match status {
        StatusCode::UNAUTHORIZED => RadarrError::Unauthorized,
        StatusCode::FORBIDDEN => RadarrError::Forbidden,
        _ => RadarrError::HttpStatus(status.as_u16()),
    }
}

/// Map a failed send to a typed error without copying the request URL or any
/// header value into the error.
fn transport_error(error: reqwest::Error) -> RadarrError {
    if error.is_timeout() {
        return RadarrError::Timeout;
    }
    // reqwest reports TLS handshake failures as connect-phase errors, so check
    // the source chain for TLS markers before classifying a connect failure.
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let text = cause.to_string().to_ascii_lowercase();
        if ["tls", "ssl", "certificate", "handshake", "rustls"]
            .iter()
            .any(|marker| text.contains(marker))
        {
            return RadarrError::Tls;
        }
        source = cause.source();
    }
    if error.is_connect() {
        RadarrError::Unreachable
    } else {
        RadarrError::Transport
    }
}

/// Errors from Radarr configuration, transport, and response decoding.
///
/// `Display` and `Debug` carry no API key and no URL: reqwest errors are
/// mapped by kind rather than wrapped with `#[from]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RadarrError {
    #[error("invalid Radarr client configuration")]
    InvalidConfiguration,
    #[error("could not initialize the HTTP client")]
    ClientInitialization,
    #[error("unencrypted HTTP to a public Radarr host requires explicit opt-in")]
    InsecureRemoteTransport,
    #[error("Radarr request failed")]
    Transport,
    #[error("could not connect to Radarr")]
    Unreachable,
    #[error("could not establish a verified TLS connection to Radarr")]
    Tls,
    #[error("Radarr request timed out")]
    Timeout,
    #[error("Radarr rejected the API key (HTTP 401)")]
    Unauthorized,
    #[error("Radarr denied authorization (HTTP 403)")]
    Forbidden,
    #[error("Radarr returned HTTP {0}")]
    HttpStatus(u16),
    #[error("Radarr returned an invalid response")]
    InvalidResponse,
    #[error("Radarr response exceeded the client size limit")]
    ResponseTooLarge,
}

/// One artwork entry returned by Radarr (`MediaCover`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrImage {
    pub cover_type: String,
    pub remote_url: String,
    pub url: String,
}

/// One movie in Radarr's library (`MovieResource`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrMovie {
    pub id: i64,
    pub tmdb_id: i64,
    pub imdb_id: Option<String>,
    pub title: String,
    pub year: i32,
    pub overview: String,
    pub monitored: bool,
    pub has_file: bool,
    pub status: String,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
    pub size_on_disk: i64,
    pub in_cinemas: String,
    pub digital_release: String,
    pub physical_release: String,
    pub images: Vec<RadarrImage>,
}

impl RadarrMovie {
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

/// Paged movie envelope used by `/api/v3/wanted/missing`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrMoviePage {
    pub records: Vec<RadarrMovie>,
    pub total_records: u64,
}

/// One torrent/usenet release returned by `/api/v3/release`.
///
/// `Debug` redacts `guid`, `download_url`, and `magnet_url` because indexer
/// links often carry private API keys or passkeys.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrRelease {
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

impl fmt::Debug for RadarrRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RadarrRelease")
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

impl RadarrRelease {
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
        if is_valid_btih(hash) {
            return Some(format!("magnet:?xt=urn:btih:{hash}"));
        }
        None
    }

    /// Validated lowercase infoHash when present.
    pub fn validated_info_hash(&self) -> Option<String> {
        let hash = self.info_hash.as_deref()?.trim();
        is_valid_btih(hash).then(|| hash.to_ascii_lowercase())
    }
}

fn is_valid_btih(hash: &str) -> bool {
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        || (hash.len() == 32
            && hash
                .bytes()
                .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)))
}

/// One quality profile (`QualityProfileResource`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrQualityProfile {
    pub id: i64,
    pub name: String,
    pub upgrade_allowed: bool,
    pub cutoff: i64,
}

/// One root folder (`RootFolderResource`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrRootFolder {
    pub id: i64,
    pub path: String,
    pub accessible: bool,
    pub free_space: i64,
}

/// One queue record (`QueueResource`). `size` and `sizeleft` are bytes, and
/// `timeleft` is Radarr's formatted estimate such as `"00:10:00"`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct RadarrQueueItem {
    pub id: i64,
    pub movie_id: i64,
    pub title: String,
    pub status: String,
    pub tracked_download_state: String,
    pub size: f64,
    #[serde(rename = "sizeleft")]
    pub size_left: f64,
    pub timeleft: String,
}

impl RadarrQueueItem {
    /// Fraction of the download already fetched, clamped to `0.0..=1.0`.
    ///
    /// A non-positive or non-finite size reports no progress instead of
    /// dividing by zero, and inconsistent counters stay in range.
    pub fn progress_fraction(&self) -> f64 {
        if !self.size.is_finite() || self.size <= 0.0 {
            return 0.0;
        }
        let left = if self.size_left.is_finite() {
            self.size_left.max(0.0)
        } else {
            self.size
        };
        ((self.size - left) / self.size).clamp(0.0, 1.0)
    }

    /// Whole percent of the download already fetched.
    pub fn progress_percent(&self) -> u8 {
        (self.progress_fraction() * 100.0).round() as u8
    }
}

/// Request body for `POST /api/v3/movie`.
///
/// Radarr expects the search flag nested as `addOptions.searchForMovie`, so
/// serialization emits that wire shape while this type keeps flat fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddRadarrMovieRequest {
    pub tmdb_id: i64,
    pub title: String,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
    pub monitored: bool,
    pub search_for_movie: bool,
}

impl AddRadarrMovieRequest {
    /// Build a request that adds a monitored movie and searches for a release.
    pub fn new(
        tmdb_id: i64,
        title: impl Into<String>,
        quality_profile_id: i64,
        root_folder_path: impl Into<String>,
    ) -> Self {
        Self {
            tmdb_id,
            title: title.into(),
            quality_profile_id,
            root_folder_path: root_folder_path.into(),
            monitored: true,
            search_for_movie: true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AddRadarrMovieWire {
    tmdb_id: i64,
    title: String,
    quality_profile_id: i64,
    root_folder_path: String,
    monitored: bool,
    add_options: AddMovieOptionsWire,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct AddMovieOptionsWire {
    search_for_movie: bool,
}

impl Serialize for AddRadarrMovieRequest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;

        let mut state = serializer.serialize_struct("AddRadarrMovieRequest", 6)?;
        state.serialize_field("tmdbId", &self.tmdb_id)?;
        state.serialize_field("title", &self.title)?;
        state.serialize_field("qualityProfileId", &self.quality_profile_id)?;
        state.serialize_field("rootFolderPath", &self.root_folder_path)?;
        state.serialize_field("monitored", &self.monitored)?;
        state.serialize_field(
            "addOptions",
            &AddMovieOptionsWire {
                search_for_movie: self.search_for_movie,
            },
        )?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for AddRadarrMovieRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AddRadarrMovieWire::deserialize(deserializer)?;
        Ok(Self {
            tmdb_id: wire.tmdb_id,
            title: wire.title,
            quality_profile_id: wire.quality_profile_id,
            root_folder_path: wire.root_folder_path,
            monitored: wire.monitored,
            search_for_movie: wire.add_options.search_for_movie,
        })
    }
}

/// Body for `PUT /api/v3/movie/editor`, used to change monitored state in bulk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToggleMonitoredRequest {
    /// Radarr internal movie ids, not TMDb ids.
    pub movie_ids: Vec<i64>,
    pub monitored: bool,
}

impl ToggleMonitoredRequest {
    /// Build an editor payload that sets `monitored` for every listed movie.
    pub fn new(movie_ids: impl IntoIterator<Item = i64>, monitored: bool) -> Self {
        Self {
            movie_ids: movie_ids.into_iter().collect(),
            monitored,
        }
    }
}

/// Body for `POST /api/v3/command` that searches releases for movies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MoviesSearchCommand {
    /// Command name; [`MoviesSearchCommand::new`] sets [`MOVIES_SEARCH_COMMAND`].
    pub name: String,
    /// Radarr internal movie ids, not TMDb ids.
    pub movie_ids: Vec<i64>,
}

impl MoviesSearchCommand {
    /// Build a `MoviesSearch` command for the listed movies.
    pub fn new(movie_ids: impl IntoIterator<Item = i64>) -> Self {
        Self {
            name: MOVIES_SEARCH_COMMAND.to_owned(),
            movie_ids: movie_ids.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn config(url: &str) -> RadarrConfig {
        RadarrConfig::new(url, "test-api-key").expect("valid config")
    }

    #[test]
    fn refuses_plain_http_to_remote_hosts() {
        let result = RadarrClient::new(config("http://radarr.example.com:7878"));
        assert!(matches!(result, Err(RadarrError::InsecureRemoteTransport)));
    }

    #[test]
    fn allows_plain_http_on_loopback_and_private_hosts() {
        for url in [
            "http://127.0.0.1:7878",
            "http://localhost:7878",
            "http://192.168.1.10:7878",
            "http://[::1]:7878",
        ] {
            let client = RadarrClient::new(config(url)).expect("local Radarr");
            assert_eq!(client.config().base_url().scheme(), "http", "{url}");
        }
    }

    #[test]
    fn remote_plain_http_can_be_opted_in_and_https_needs_no_opt_in() {
        let opted_in =
            RadarrClient::new(config("http://radarr.example.com").with_insecure_remote_http());
        assert!(opted_in.is_ok());
        assert!(RadarrClient::new(config("https://radarr.example.com")).is_ok());
    }

    #[test]
    fn rejects_invalid_base_urls_and_api_keys() {
        for url in [
            "http://127.0.0.1:7878/?apikey=secret",
            "http://user:pass@127.0.0.1:7878",
            "ftp://127.0.0.1:7878",
            "http://127.0.0.1:7878/#fragment",
            "not a url",
        ] {
            assert!(
                matches!(
                    RadarrConfig::new(url, "key"),
                    Err(RadarrError::InvalidConfiguration)
                ),
                "{url}"
            );
        }
        for key in ["", "line\nbreak", "non-ascii-\u{e9}"] {
            assert!(
                matches!(
                    RadarrConfig::new("http://127.0.0.1:7878", key),
                    Err(RadarrError::InvalidConfiguration)
                ),
                "{key:?}"
            );
        }
    }

    #[test]
    fn debug_redacts_the_api_key_and_base_url() {
        let secret = "super-secret-api-key";
        let config = RadarrConfig::new("https://radarr.example.com", secret).expect("config");
        let debug = format!("{config:?}");
        assert!(!debug.contains(secret));
        assert!(!debug.contains("radarr.example.com"));
        assert!(!debug.contains("https://"));
        assert!(debug.contains("[REDACTED]"));

        let client = RadarrClient::new(config).expect("client");
        let debug = format!("{client:?}");
        assert!(!debug.contains(secret));
        assert!(!debug.contains("radarr.example.com"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn api_key_is_a_header_and_never_in_the_url() {
        let client = RadarrClient::new(config("http://127.0.0.1:7878")).expect("client");
        let request = client
            .request(Method::GET, &["movie"])
            .expect("request")
            .build()
            .expect("built request");
        assert_eq!(request.url().query(), None);
        assert!(!request.url().as_str().contains("test-api-key"));
        assert_eq!(
            request
                .headers()
                .get("x-api-key")
                .and_then(|value| value.to_str().ok()),
            Some("test-api-key")
        );
    }

    #[test]
    fn endpoint_stays_under_the_api_prefix_and_cannot_add_a_query() {
        let client = RadarrClient::new(config("http://127.0.0.1:7878/radarr/")).expect("client");
        let url = client
            .config()
            .endpoint(&["movie", "lookup"])
            .expect("endpoint");
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:7878/radarr/api/v3/movie/lookup"
        );
        assert!(url.query().is_none());
        assert!(client.config().endpoint(&["../Users"]).is_err());
        assert!(client.config().endpoint(&["movie?apikey=secret"]).is_ok());
        let encoded = client
            .config()
            .endpoint(&["movie?apikey=secret"])
            .expect("encoded");
        assert!(encoded.query().is_none());
        assert!(encoded.as_str().contains("movie%3Fapikey=secret"));
    }

    #[test]
    fn movie_json_ignores_unknown_fields_and_defaults_missing_ones() {
        let movie: RadarrMovie = serde_json::from_str(
            r#"{
                "id": 7,
                "tmdbId": 603,
                "title": "The Matrix",
                "year": 1999,
                "monitored": true,
                "hasFile": true,
                "status": "released",
                "qualityProfileId": 4,
                "rootFolderPath": "/movies",
                "sizeOnDisk": 123456,
                "images": [{"coverType": "poster"}],
                "added": "2026-01-01T00:00:00Z"
            }"#,
        )
        .expect("movie");
        assert_eq!(movie.tmdb_id, 603);
        assert_eq!(movie.quality_profile_id, 4);
        assert_eq!(movie.size_on_disk, 123_456);
        assert!(movie.has_file);

        let minimal: RadarrMovie =
            serde_json::from_str(r#"{"title": "Unknown"}"#).expect("defaults");
        assert_eq!(minimal.id, 0);
        assert!(!minimal.monitored);
        assert!(minimal.root_folder_path.is_empty());
    }

    #[test]
    fn profile_and_root_folder_json_ignore_unknown_fields() {
        let profile: RadarrQualityProfile = serde_json::from_str(
            r#"{"id": 4, "name": "HD-1080p", "upgradeAllowed": true, "cutoff": 7, "items": []}"#,
        )
        .expect("profile");
        assert_eq!(profile.name, "HD-1080p");
        assert!(profile.upgrade_allowed);

        let folder: RadarrRootFolder = serde_json::from_str(
            r#"{"id": 1, "path": "/movies", "accessible": true, "freeSpace": 42, "unmappedFolders": []}"#,
        )
        .expect("folder");
        assert_eq!(folder.path, "/movies");
        assert_eq!(folder.free_space, 42);
    }

    #[test]
    fn queue_json_reads_sizeleft_and_progress_math() {
        let item: RadarrQueueItem = serde_json::from_str(
            r#"{
                "id": 1,
                "movieId": 9,
                "title": "The Matrix",
                "status": "downloading",
                "trackedDownloadState": "downloading",
                "size": 1000.0,
                "sizeleft": 250.0,
                "timeleft": "00:10:00",
                "protocol": "torrent"
            }"#,
        )
        .expect("queue item");
        assert_eq!(item.movie_id, 9);
        assert_eq!(item.size_left, 250.0);
        assert_eq!(item.timeleft, "00:10:00");
        assert_eq!(item.progress_fraction(), 0.75);
        assert_eq!(item.progress_percent(), 75);
    }

    #[test]
    fn queue_progress_is_clamped_for_empty_and_inconsistent_downloads() {
        assert_eq!(RadarrQueueItem::default().progress_fraction(), 0.0);

        let over = RadarrQueueItem {
            size: 100.0,
            size_left: 250.0,
            ..RadarrQueueItem::default()
        };
        assert_eq!(over.progress_fraction(), 0.0);

        let negative = RadarrQueueItem {
            size: 100.0,
            size_left: -5.0,
            ..RadarrQueueItem::default()
        };
        assert_eq!(negative.progress_fraction(), 1.0);

        let not_a_number = RadarrQueueItem {
            size: f64::NAN,
            size_left: f64::NAN,
            ..RadarrQueueItem::default()
        };
        assert_eq!(not_a_number.progress_fraction(), 0.0);
    }

    #[test]
    fn add_movie_request_uses_the_add_options_wire_shape() {
        let request = AddRadarrMovieRequest::new(603, "The Matrix", 4, "/movies");
        let value = serde_json::to_value(&request).expect("json");
        assert_eq!(value["tmdbId"], 603);
        assert_eq!(value["addOptions"]["searchForMovie"].as_bool(), Some(true));
        assert!(value.get("searchForMovie").is_none());

        let parsed: AddRadarrMovieRequest = serde_json::from_value(json!({
            "tmdbId": 603,
            "title": "The Matrix",
            "qualityProfileId": 4,
            "rootFolderPath": "/movies",
            "monitored": true,
            "addOptions": {"searchForMovie": true},
            "unknown": 1
        }))
        .expect("round trip");
        assert_eq!(parsed, request);
    }

    #[test]
    fn management_payloads_match_radarr_shapes() {
        let editor = serde_json::to_value(ToggleMonitoredRequest::new([3, 5], true))
            .expect("editor payload");
        assert_eq!(editor, json!({"movieIds": [3, 5], "monitored": true}));

        let command =
            serde_json::to_value(MoviesSearchCommand::new([3, 5])).expect("command payload");
        assert_eq!(command, json!({"name": "MoviesSearch", "movieIds": [3, 5]}));
    }

    #[tokio::test]
    async fn refuses_an_oversized_declared_body() {
        let bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 65\r\nConnection: close\r\n\r\n";
        let result = decode_bounded::<Value>(response(bytes.to_vec()).await, 64).await;
        assert!(matches!(result, Err(RadarrError::ResponseTooLarge)));
    }

    #[tokio::test]
    async fn refuses_an_oversized_chunked_body() {
        let bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\n[123\r\n4\r\n456]\r\n0\r\n\r\n";
        let result = decode_bounded::<Value>(response(bytes.to_vec()).await, 7).await;
        assert!(matches!(result, Err(RadarrError::ResponseTooLarge)));
    }

    #[tokio::test]
    async fn accepts_a_body_at_the_exact_limit() {
        let body = br#"{"name":"fixture"}"#;
        let mut bytes = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        let parsed: Value = decode_bounded(response(bytes).await, body.len())
            .await
            .expect("exact limit");
        assert_eq!(parsed["name"], "fixture");
    }

    #[tokio::test]
    async fn invalid_json_does_not_expose_the_body() {
        let sentinel = "not-json-secret-sentinel";
        let bytes = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sentinel}",
            sentinel.len()
        )
        .into_bytes();
        let error = decode_bounded::<Value>(response(bytes).await, 64)
            .await
            .expect_err("malformed response");
        assert!(matches!(error, RadarrError::InvalidResponse));
        assert!(!format!("{error:?} {error}").contains(sentinel));
    }

    async fn response(bytes: Vec<u8>) -> Response {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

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
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client")
            .get(format!("http://{address}"))
            .send()
            .await
            .expect("local response headers");
        task.await.expect("fixture finishes");
        response
    }
}
