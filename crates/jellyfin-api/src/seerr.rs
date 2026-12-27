//! Typed foundation for the Jellyseerr / Seerr request API.
//!
//! Seerr has its own JSON API (camelCase fields, numeric media status codes)
//! at `/api/v1`, authenticated with an `X-Api-Key` header, so it shares no
//! DTOs with Jellyfin. This module is pure: it validates the server
//! configuration, models search and request payloads, and bounds response
//! decoding. It performs no I/O.

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

/// Default upper bound for one Seerr JSON response body.
pub const MAX_SEERR_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Connection settings for one Seerr server.
///
/// The API key is kept in zeroizing storage, and `Debug` redacts both the key
/// and the server address. Plain HTTP is accepted only for loopback, private,
/// link-local, or `.localhost` hosts; a public HTTP server needs
/// [`SeerrConfig::new_with_insecure_remote_http`].
#[derive(Clone)]
pub struct SeerrConfig {
    base_url: Url,
    api_key: Zeroizing<String>,
    allow_insecure_remote_http: bool,
}

impl SeerrConfig {
    /// Build a config for `base_url` and `api_key`.
    ///
    /// The URL must be absolute `http`/`https` with a host and without
    /// userinfo, query, or fragment. Plain HTTP to a public host is refused
    /// with [`SeerrError::InsecureRemoteTransport`]; use
    /// [`SeerrConfig::new_with_insecure_remote_http`] to opt in explicitly.
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, SeerrError> {
        let config = Self::parse(base_url, api_key)?;
        config.validate_transport()?;
        Ok(config)
    }

    /// Build a config that explicitly allows plain HTTP to any host.
    ///
    /// Prefer [`SeerrConfig::new`] and HTTPS: the API key travels in a request
    /// header on every call.
    pub fn new_with_insecure_remote_http(
        base_url: &str,
        api_key: impl Into<String>,
    ) -> Result<Self, SeerrError> {
        let mut config = Self::parse(base_url, api_key)?;
        config.allow_insecure_remote_http = true;
        config.validate_transport()?;
        Ok(config)
    }

    fn parse(base_url: &str, api_key: impl Into<String>) -> Result<Self, SeerrError> {
        let base_url = Url::parse(base_url).map_err(|_| SeerrError::InvalidConfiguration)?;
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(SeerrError::InvalidConfiguration);
        }
        let api_key = api_key.into();
        // The key becomes a header value: an empty value or a control
        // character would make every request invalid.
        if api_key.is_empty() || api_key.chars().any(char::is_control) {
            return Err(SeerrError::InvalidConfiguration);
        }
        Ok(Self {
            base_url,
            api_key: Zeroizing::new(api_key),
            allow_insecure_remote_http: false,
        })
    }

    /// The validated server address, including any reverse-proxy path.
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// The API key, for the `X-Api-Key` request header only.
    ///
    /// Never log it, put it in a URL, or write it to a file.
    pub fn api_key(&self) -> &str {
        self.api_key.as_str()
    }

    /// Check the plaintext policy before sending a request.
    ///
    /// This is the same policy as the Jellyfin client: HTTP is allowed for
    /// loopback, private, link-local, and `.localhost` hosts, and refused for
    /// any other host unless the config explicitly opted in.
    pub fn validate_transport(&self) -> Result<(), SeerrError> {
        if self.base_url.scheme() == "http"
            && !crate::is_local_host(self.base_url.host_str().unwrap_or_default())
            && !self.allow_insecure_remote_http
        {
            return Err(SeerrError::InsecureRemoteTransport);
        }
        Ok(())
    }
}

impl fmt::Debug for SeerrConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SeerrConfig")
            .field("base_url", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

/// Failure modes of Seerr configuration and response decoding.
///
/// Variants carry no URL, key, or response text, so formatting an error can
/// never leak a secret.
#[derive(Debug, thiserror::Error)]
pub enum SeerrError {
    #[error("invalid Seerr client configuration")]
    InvalidConfiguration,
    #[error("unencrypted HTTP to a remote Seerr server requires explicit opt-in")]
    InsecureRemoteTransport,
    #[error("Seerr returned an invalid response")]
    InvalidResponse,
    #[error("Seerr JSON response exceeded the client size limit")]
    ResponseTooLarge,
}

/// Decode a JSON response body, refusing anything larger than `limit` bytes.
///
/// The size check runs before parsing, so an oversized body is never
/// deserialized. The HTTP layer should already bound the read; this enforces
/// the same limit at the decode boundary.
pub fn decode_bounded<T: DeserializeOwned>(body: &[u8], limit: usize) -> Result<T, SeerrError> {
    if body.len() > limit {
        return Err(SeerrError::ResponseTooLarge);
    }
    serde_json::from_slice(body).map_err(|_| SeerrError::InvalidResponse)
}

/// Decode a JSON response body with [`MAX_SEERR_RESPONSE_BYTES`].
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, SeerrError> {
    decode_bounded(body, MAX_SEERR_RESPONSE_BYTES)
}

/// Availability state of a Seerr media item (`MediaStatus`).
///
/// Seerr sends a number. Codes this client does not know decode as
/// [`SeerrMediaStatus::Unknown`] and serialize back as `1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(from = "i64", into = "i64")]
pub enum SeerrMediaStatus {
    /// Not requested, or a code this client does not know.
    #[default]
    Unknown,
    /// A request exists and waits for approval.
    Pending,
    /// The server is processing the request.
    Processing,
    /// Some seasons or episodes are available.
    PartiallyAvailable,
    /// The media is available.
    Available,
}

impl From<i64> for SeerrMediaStatus {
    fn from(code: i64) -> Self {
        match code {
            2 => Self::Pending,
            3 => Self::Processing,
            4 => Self::PartiallyAvailable,
            5 => Self::Available,
            _ => Self::Unknown,
        }
    }
}

impl From<SeerrMediaStatus> for i64 {
    fn from(status: SeerrMediaStatus) -> Self {
        match status {
            SeerrMediaStatus::Unknown => 1,
            SeerrMediaStatus::Pending => 2,
            SeerrMediaStatus::Processing => 3,
            SeerrMediaStatus::PartiallyAvailable => 4,
            SeerrMediaStatus::Available => 5,
        }
    }
}

/// Availability record Seerr attaches to a search hit or a request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrMediaInfo {
    pub id: i64,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub media_type: Option<String>,
    pub status: SeerrMediaStatus,
}

/// One page of Seerr search or discover results (`/api/v1/search`, `/api/v1/discover/*`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrSearchResponse {
    pub page: u32,
    pub total_pages: u32,
    pub total_results: u32,
    pub results: Vec<SeerrSearchResult>,
}

/// Curated Seerr discovery feeds shown when Discover opens without a search query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeerrDiscoverFeed {
    Trending,
    PopularMovies,
    UpcomingMovies,
    PopularTv,
    UpcomingTv,
}

impl SeerrDiscoverFeed {
    /// Default discovery feed order.
    pub const ALL: [Self; 5] = [
        Self::Trending,
        Self::PopularMovies,
        Self::UpcomingMovies,
        Self::PopularTv,
        Self::UpcomingTv,
    ];

    /// Relative Seerr API path for this feed.
    pub const fn api_path(self) -> &'static str {
        match self {
            Self::Trending => "/api/v1/discover/trending",
            Self::PopularMovies => "/api/v1/discover/movies",
            Self::UpcomingMovies => "/api/v1/discover/movies/upcoming",
            Self::PopularTv => "/api/v1/discover/tv",
            Self::UpcomingTv => "/api/v1/discover/tv/upcoming",
        }
    }

    /// Short section title shown above the row.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::PopularMovies => "Popular Movies",
            Self::UpcomingMovies => "Upcoming Movies",
            Self::PopularTv => "Popular Series",
            Self::UpcomingTv => "Upcoming Series",
        }
    }
}

/// TMDB poster/backdrop size buckets matching nzb360/Seerr clients.
pub const TMDB_POSTER_SIZE: &str = "w500";
pub const TMDB_BACKDROP_SIZE: &str = "w780";

/// Build a safe `https://image.tmdb.org/t/p/{size}{path}` URL from a Seerr
/// `posterPath` / `backdropPath`. Rejects traversal, queries, and non-path chars.
pub fn tmdb_image_url(path: &str, size: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.len() < 2 || trimmed.len() > 128 || !trimmed.starts_with('/') {
        return None;
    }
    if trimmed.contains("..") || trimmed.contains("//") {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(format!("https://image.tmdb.org/t/p/{size}{trimmed}"))
}

/// One search or discover hit. Movies carry `title`/`releaseDate`; TV carries
/// `name`/`firstAirDate`. `mediaType` stays a string because Seerr also
/// returns kinds such as `person`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrSearchResult {
    pub id: i64,
    pub media_type: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub vote_average: Option<f32>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub media_info: Option<SeerrMediaInfo>,
}

impl SeerrSearchResult {
    /// Display title across movies (`title`) and TV (`name`).
    pub fn display_title(&self) -> &str {
        self.title
            .as_deref()
            .or(self.name.as_deref())
            .unwrap_or("Untitled")
    }

    /// Validated `w500` TMDB poster URL when `poster_path` is present.
    pub fn poster_url(&self) -> Option<String> {
        self.poster_path
            .as_deref()
            .and_then(|p| tmdb_image_url(p, TMDB_POSTER_SIZE))
    }

    /// Validated `w780` TMDB backdrop URL when `backdrop_path` is present.
    pub fn backdrop_url(&self) -> Option<String> {
        self.backdrop_path
            .as_deref()
            .and_then(|p| tmdb_image_url(p, TMDB_BACKDROP_SIZE))
    }
}

/// Media kinds a Seerr request can create.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SeerrMediaType {
    Movie,
    Tv,
}

/// TV season selection in a Seerr request.
///
/// Seerr's `MediaRequest` accepts either the literal string `"all"` or an
/// array of season numbers. An omitted field is not a selection, so a TV
/// request built here always serializes one of the two explicit forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeerrSeasons {
    /// Every season with episodes, chosen by Seerr.
    All,
    /// Only the listed season numbers.
    Seasons(Vec<u32>),
}

impl SeerrSeasons {
    /// Explicit season numbers, or [`SeerrSeasons::All`] when empty.
    ///
    /// Seerr rejects a TV request that selects no seasons, and an empty list
    /// means the caller did not limit the request.
    pub fn from_numbers(seasons: impl IntoIterator<Item = u32>) -> Self {
        let seasons: Vec<u32> = seasons.into_iter().collect();
        if seasons.is_empty() {
            Self::All
        } else {
            Self::Seasons(seasons)
        }
    }
}

impl Serialize for SeerrSeasons {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::All => serializer.serialize_str("all"),
            Self::Seasons(seasons) => seasons.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SeerrSeasons {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            All(String),
            Seasons(Vec<u32>),
        }

        match Wire::deserialize(deserializer)? {
            Wire::All(value) if value == "all" => Ok(Self::All),
            Wire::All(_) => Err(serde::de::Error::custom(
                "expected \"all\" or an array of season numbers",
            )),
            Wire::Seasons(seasons) => Ok(Self::from_numbers(seasons)),
        }
    }
}

/// Body of `POST /api/v1/request`.
///
/// `Serialize` is manual so a TV payload can never omit `seasons`: a missing
/// selection serializes as `"all"`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrRequestPayload {
    pub media_type: SeerrMediaType,
    pub media_id: i64,
    /// TV only: the seasons to request. Movies omit it.
    #[serde(default)]
    pub seasons: Option<SeerrSeasons>,
}

impl SeerrRequestPayload {
    /// A movie request for one Seerr/TMDB media id.
    pub fn movie(media_id: i64) -> Self {
        Self {
            media_type: SeerrMediaType::Movie,
            media_id,
            seasons: None,
        }
    }

    /// A TV request for one Seerr/TMDB media id.
    ///
    /// `None` or an empty list requests every season (`"all"`); a non-empty
    /// list requests exactly those season numbers.
    pub fn tv(media_id: i64, seasons: Option<Vec<u32>>) -> Self {
        Self::tv_seasons(media_id, seasons.unwrap_or_default())
    }

    /// A TV request for every season (`"all"`).
    pub fn tv_all_seasons(media_id: i64) -> Self {
        Self {
            media_type: SeerrMediaType::Tv,
            media_id,
            seasons: Some(SeerrSeasons::All),
        }
    }

    /// A TV request for explicit season numbers.
    ///
    /// An empty list falls back to `"all"` because Seerr rejects a TV request
    /// that selects no seasons.
    pub fn tv_seasons(media_id: i64, seasons: impl IntoIterator<Item = u32>) -> Self {
        Self {
            media_type: SeerrMediaType::Tv,
            media_id,
            seasons: Some(SeerrSeasons::from_numbers(seasons)),
        }
    }
}

impl Serialize for SeerrRequestPayload {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;

        let mut state = serializer.serialize_struct("SeerrRequestPayload", 3)?;
        state.serialize_field("mediaType", &self.media_type)?;
        state.serialize_field("mediaId", &self.media_id)?;
        match (&self.media_type, &self.seasons) {
            (SeerrMediaType::Tv, None) => {
                state.serialize_field("seasons", &SeerrSeasons::All)?;
            }
            (_, Some(seasons)) => state.serialize_field("seasons", seasons)?,
            (_, None) => state.skip_field("seasons")?,
        }
        state.end()
    }
}

/// One season attached to a Seerr TV request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrRequestSeason {
    pub id: i64,
    pub season_number: u32,
    /// Raw Seerr `RequestStatus` code; the API adds values across versions.
    pub status: i64,
}

/// User metadata returned with a Seerr request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrRequestedBy {
    pub display_name: Option<String>,
    pub jellyfin_username: Option<String>,
    pub username: Option<String>,
}

impl SeerrRequestedBy {
    /// Return the first non-empty trimmed display name or username.
    pub fn label(&self) -> Option<&str> {
        [
            self.display_name.as_deref(),
            self.jellyfin_username.as_deref(),
            self.username.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|name| !name.is_empty())
    }
}

/// Movie or series metadata fetched from `/api/v1/movie/{id}` or `/api/v1/tv/{id}`
/// to enrich Seerr request list rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrMediaDetail {
    pub title: Option<String>,
    pub name: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
}

impl SeerrMediaDetail {
    /// Display title across movies (`title`) and TV (`name`).
    pub fn display_title(&self) -> Option<&str> {
        [self.title.as_deref(), self.name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|title| !title.is_empty())
    }

    /// Four-digit release/first-air year when available.
    pub fn year(&self) -> Option<&str> {
        [self.release_date.as_deref(), self.first_air_date.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|date| date.len() >= 4 && date.as_bytes()[..4].iter().all(u8::is_ascii_digit))
            .map(|date| &date[..4])
    }
}

/// The part of a created request (`POST /api/v1/request` response) this
/// client uses. Unknown fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeerrRequestResponse {
    pub id: i64,
    /// Raw Seerr `RequestStatus` code.
    pub status: i64,
    #[serde(rename = "type")]
    pub request_type: Option<String>,
    pub requested_by: Option<SeerrRequestedBy>,
    pub media: Option<SeerrMediaInfo>,
    pub seasons: Vec<SeerrRequestSeason>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    /// Enriched client-side from `/api/v1/movie/{id}` or `/api/v1/tv/{id}`.
    pub title: Option<String>,
    pub year: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
}

impl SeerrRequestResponse {
    /// Resolve `"movie"` or `"tv"` from either the request or its media record.
    pub fn media_kind(&self) -> Option<&str> {
        [
            self.request_type.as_deref(),
            self.media.as_ref().and_then(|m| m.media_type.as_deref()),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|kind| !kind.is_empty())
    }

    /// Validated `w500` TMDB poster URL when enriched with `poster_path`.
    pub fn poster_url(&self) -> Option<String> {
        self.poster_path
            .as_deref()
            .and_then(|p| tmdb_image_url(p, TMDB_POSTER_SIZE))
    }

    /// Validated `w780` TMDB backdrop URL when enriched with `backdrop_path`.
    pub fn backdrop_url(&self) -> Option<String> {
        self.backdrop_path
            .as_deref()
            .and_then(|p| tmdb_image_url(p, TMDB_BACKDROP_SIZE))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SeerrConfig, SeerrError, SeerrMediaStatus, SeerrMediaType, SeerrRequestPayload,
        SeerrRequestResponse, SeerrSearchResponse, SeerrSeasons, decode, decode_bounded,
    };

    const API_KEY: &str = "seerr-test-api-key";

    fn config(base_url: &str) -> Result<SeerrConfig, SeerrError> {
        SeerrConfig::new(base_url, API_KEY)
    }

    #[test]
    fn plain_http_to_public_hosts_is_refused() {
        for url in [
            "http://seerr.example.com",
            "http://seerr.example.com:5055/jellyseerr",
            "http://203.0.113.10:5055",
            "http://8.8.8.8",
            "http://0.0.0.0:5055",
            "http://[2001:db8::1]:5055",
            // A spoofable mDNS name must not receive the API key in cleartext.
            "http://seerr.local:5055",
        ] {
            let result = config(url);
            assert!(
                matches!(result, Err(SeerrError::InsecureRemoteTransport)),
                "{url} should be refused, got {result:?}"
            );
        }
    }

    #[test]
    fn plain_http_to_loopback_and_private_hosts_is_allowed() {
        for url in [
            "http://127.0.0.1:5055",
            "http://127.1.2.3:5055",
            "http://localhost:5055",
            "http://media.localhost:5055",
            "http://[::1]:5055",
            "http://10.0.0.10:5055",
            "http://172.16.4.2:5055",
            "http://192.168.1.20:5055",
            "http://169.254.10.1:5055",
            "http://[fd00::5]:5055",
            "http://[fe80::1]:5055",
        ] {
            assert!(config(url).is_ok(), "{url} should be accepted");
        }
    }

    #[test]
    fn https_is_accepted_for_any_host() {
        for url in [
            "https://seerr.example.com",
            "https://203.0.113.10:8920",
            "https://127.0.0.1:8920/jellyseerr",
        ] {
            assert!(config(url).is_ok(), "{url} should be accepted");
        }
    }

    #[test]
    fn explicit_opt_in_allows_public_plain_http() {
        let config =
            SeerrConfig::new_with_insecure_remote_http("http://203.0.113.10:5055", API_KEY)
                .expect("explicit opt-in");
        assert!(config.validate_transport().is_ok());
        assert_eq!(config.base_url().host_str(), Some("203.0.113.10"));
    }

    #[test]
    fn credentials_query_and_fragment_in_the_base_url_are_refused() {
        for url in [
            "http://user:secret@10.0.0.10:5055",
            "https://user@seerr.example.com",
            "https://seerr.example.com/?api_key=x",
            "https://seerr.example.com/#frag",
            "ftp://10.0.0.10/",
        ] {
            assert!(
                matches!(config(url), Err(SeerrError::InvalidConfiguration)),
                "{url} should be refused"
            );
        }
    }

    #[test]
    fn empty_or_control_character_api_keys_are_refused() {
        for key in ["", "key\nvalue", "key\u{0}value"] {
            assert!(
                matches!(
                    SeerrConfig::new("https://seerr.example.com", key),
                    Err(SeerrError::InvalidConfiguration)
                ),
                "{key:?} should be refused"
            );
        }
    }

    #[test]
    fn debug_redacts_the_api_key_and_base_url() {
        let config =
            SeerrConfig::new("https://seerr.example.com", "super-secret-key").expect("config");
        let debug = format!("{config:?}");
        assert!(!debug.contains("super-secret-key"));
        assert!(!debug.contains("seerr.example.com"));
        assert!(!debug.contains("https://"));
        assert!(debug.contains("[REDACTED]"));
        assert_eq!(config.api_key(), "super-secret-key");
    }

    #[test]
    fn configuration_errors_repeat_neither_url_nor_key() {
        let key = "sentinel-secret-key";
        let error =
            SeerrConfig::new("http://seerr.example.com", key).expect_err("public HTTP refused");
        let text = format!("{error} {error:?}");
        assert!(!text.contains(key));
        assert!(!text.contains("seerr.example.com"));
    }

    #[test]
    fn search_results_round_trip_and_ignore_unknown_fields() {
        let json = r#"{
            "page": 1,
            "totalPages": 3,
            "totalResults": 42,
            "results": [
                {
                    "id": 550,
                    "mediaType": "movie",
                    "title": "Fight Club",
                    "overview": "An insomniac office worker.",
                    "posterPath": "/poster.jpg",
                    "releaseDate": "1999-10-15",
                    "mediaInfo": { "id": 7, "tmdbId": 550, "status": 5, "extra": true },
                    "vendorExtension": { "nested": [1, 2] }
                },
                {
                    "id": 1399,
                    "mediaType": "tv",
                    "name": "Game of Thrones",
                    "firstAirDate": "2011-04-17",
                    "mediaInfo": { "id": 8, "status": 2 }
                }
            ],
            "futureEnvelopeField": "ignored"
        }"#;
        let response: SeerrSearchResponse = serde_json::from_str(json).expect("search fixture");
        assert_eq!(response.page, 1);
        assert_eq!(response.total_pages, 3);
        assert_eq!(response.total_results, 42);
        assert_eq!(response.results.len(), 2);
        assert_eq!(response.results[0].media_type.as_deref(), Some("movie"));
        assert_eq!(
            response.results[0]
                .media_info
                .as_ref()
                .map(|info| info.status),
            Some(SeerrMediaStatus::Available)
        );
        assert_eq!(
            response.results[1]
                .media_info
                .as_ref()
                .map(|info| info.status),
            Some(SeerrMediaStatus::Pending)
        );

        let encoded = serde_json::to_string(&response).expect("serialize search");
        let decoded: SeerrSearchResponse = serde_json::from_str(&encoded).expect("reparse search");
        assert_eq!(decoded, response);
    }

    #[test]
    fn media_status_round_trips_known_codes_and_unknown_codes_collapse() {
        for (code, expected) in [
            (1, SeerrMediaStatus::Unknown),
            (2, SeerrMediaStatus::Pending),
            (3, SeerrMediaStatus::Processing),
            (4, SeerrMediaStatus::PartiallyAvailable),
            (5, SeerrMediaStatus::Available),
            (99, SeerrMediaStatus::Unknown),
        ] {
            let status: SeerrMediaStatus =
                serde_json::from_str(&code.to_string()).expect("status code");
            assert_eq!(status, expected, "code {code}");
        }
        for code in [1, 2, 3, 4, 5] {
            let status: SeerrMediaStatus =
                serde_json::from_str(&code.to_string()).expect("status code");
            assert_eq!(
                serde_json::to_string(&status).expect("serialize status"),
                code.to_string()
            );
        }
    }

    #[test]
    fn request_payloads_round_trip_for_movies_and_tv() {
        let movie = SeerrRequestPayload::movie(550);
        assert_eq!(
            serde_json::to_value(&movie).expect("movie payload"),
            serde_json::json!({ "mediaType": "movie", "mediaId": 550 })
        );

        let tv = SeerrRequestPayload::tv(1399, Some(vec![1, 2]));
        let value = serde_json::to_value(&tv).expect("tv payload");
        assert_eq!(
            value,
            serde_json::json!({ "mediaType": "tv", "mediaId": 1399, "seasons": [1, 2] })
        );
        let decoded: SeerrRequestPayload = serde_json::from_value(value).expect("reparse tv");
        assert_eq!(decoded, tv);
    }

    #[test]
    fn tv_request_payloads_always_select_seasons_explicitly() {
        let all = SeerrRequestPayload::tv(1399, None);
        assert_eq!(
            serde_json::to_value(&all).expect("all seasons"),
            serde_json::json!({ "mediaType": "tv", "mediaId": 1399, "seasons": "all" })
        );
        assert_eq!(all, SeerrRequestPayload::tv_all_seasons(1399));

        let empty = SeerrRequestPayload::tv(1399, Some(Vec::new()));
        assert_eq!(empty, all, "an empty season list means every season");

        let explicit = SeerrRequestPayload::tv(1399, Some(vec![1, 2]));
        assert_eq!(
            serde_json::to_value(&explicit).expect("explicit seasons"),
            serde_json::json!({ "mediaType": "tv", "mediaId": 1399, "seasons": [1, 2] })
        );
        assert_eq!(explicit, SeerrRequestPayload::tv_seasons(1399, [1, 2]));

        let constructed = SeerrRequestPayload {
            media_type: SeerrMediaType::Tv,
            media_id: 1399,
            seasons: None,
        };
        assert_eq!(
            serde_json::to_value(&constructed).expect("tv without a stored selection"),
            serde_json::json!({ "mediaType": "tv", "mediaId": 1399, "seasons": "all" }),
            "serialization never omits seasons for a TV request"
        );
    }

    #[test]
    fn tv_season_selection_deserializes_all_and_numbers() {
        let all: SeerrRequestPayload = serde_json::from_value(serde_json::json!({
            "mediaType": "tv", "mediaId": 1399, "seasons": "all"
        }))
        .expect("all seasons");
        assert_eq!(all.seasons, Some(SeerrSeasons::All));

        let numbers: SeerrRequestPayload = serde_json::from_value(serde_json::json!({
            "mediaType": "tv", "mediaId": 1399, "seasons": [3, 4]
        }))
        .expect("season numbers");
        assert_eq!(numbers.seasons, Some(SeerrSeasons::Seasons(vec![3, 4])));

        let empty: SeerrRequestPayload = serde_json::from_value(serde_json::json!({
            "mediaType": "tv", "mediaId": 1399, "seasons": []
        }))
        .expect("empty list");
        assert_eq!(empty.seasons, Some(SeerrSeasons::All));

        let omitted: SeerrRequestPayload =
            serde_json::from_value(serde_json::json!({ "mediaType": "tv", "mediaId": 1399 }))
                .expect("omitted seasons");
        assert_eq!(omitted.seasons, None);
        assert_eq!(
            serde_json::to_value(&omitted).expect("reserialize"),
            serde_json::json!({ "mediaType": "tv", "mediaId": 1399, "seasons": "all" })
        );

        let invalid = serde_json::from_value::<SeerrRequestPayload>(serde_json::json!({
            "mediaType": "tv", "mediaId": 1399, "seasons": "some"
        }));
        assert!(invalid.is_err(), "only \"all\" is a valid season string");
    }

    #[test]
    fn created_request_response_decodes_and_ignores_unknown_fields() {
        let json = r#"{
            "id": 11,
            "status": 2,
            "media": { "id": 7, "tmdbId": 550, "status": 3 },
            "seasons": [{ "id": 21, "seasonNumber": 1, "status": 2 }],
            "createdAt": "2026-12-21T00:00:00.000Z",
            "requestedBy": { "id": 3 },
            "futureField": null
        }"#;
        let response: SeerrRequestResponse = serde_json::from_str(json).expect("request response");
        assert_eq!(response.id, 11);
        assert_eq!(response.status, 2);
        assert_eq!(
            response.media.as_ref().map(|media| media.status),
            Some(SeerrMediaStatus::Processing)
        );
        assert_eq!(response.seasons.len(), 1);
        assert_eq!(response.seasons[0].season_number, 1);
        assert_eq!(
            response.created_at.as_deref(),
            Some("2026-12-21T00:00:00.000Z")
        );

        let empty: SeerrRequestResponse = serde_json::from_str("{}").expect("empty response");
        assert_eq!(empty, SeerrRequestResponse::default());
    }

    #[test]
    fn oversized_bodies_are_refused_before_parsing() {
        let oversized = vec![b' '; 65];
        let result: Result<SeerrSearchResponse, SeerrError> = decode_bounded(&oversized, 64);
        assert!(matches!(result, Err(SeerrError::ResponseTooLarge)));

        let exact = br#"{"page":1}"#;
        let parsed: SeerrSearchResponse =
            decode_bounded(exact, exact.len()).expect("exact limit is allowed");
        assert_eq!(parsed.page, 1);

        let invalid: Result<SeerrSearchResponse, SeerrError> = decode_bounded(b"{not json", 64);
        assert!(matches!(invalid, Err(SeerrError::InvalidResponse)));

        let default_limit: SeerrSearchResponse =
            decode(br#"{"results":[]}"#).expect("default limit");
        assert!(default_limit.results.is_empty());
    }

    #[test]
    fn discover_feeds_and_tmdb_artwork_urls() {
        use super::{SeerrDiscoverFeed, SeerrSearchResult, tmdb_image_url};

        assert_eq!(SeerrDiscoverFeed::ALL.len(), 5);
        assert_eq!(
            SeerrDiscoverFeed::Trending.api_path(),
            "/api/v1/discover/trending"
        );
        assert_eq!(
            SeerrDiscoverFeed::PopularMovies.api_path(),
            "/api/v1/discover/movies"
        );
        assert_eq!(
            SeerrDiscoverFeed::UpcomingMovies.api_path(),
            "/api/v1/discover/movies/upcoming"
        );
        assert_eq!(
            SeerrDiscoverFeed::PopularTv.api_path(),
            "/api/v1/discover/tv"
        );
        assert_eq!(
            SeerrDiscoverFeed::UpcomingTv.api_path(),
            "/api/v1/discover/tv/upcoming"
        );

        let hit = SeerrSearchResult {
            id: 42,
            title: Some("Spring".to_owned()),
            poster_path: Some("/abc123.jpg".to_owned()),
            backdrop_path: Some("/bg987.jpg".to_owned()),
            vote_average: Some(8.6),
            ..SeerrSearchResult::default()
        };
        assert_eq!(hit.display_title(), "Spring");
        assert_eq!(
            hit.poster_url().as_deref(),
            Some("https://image.tmdb.org/t/p/w500/abc123.jpg")
        );
        assert_eq!(
            hit.backdrop_url().as_deref(),
            Some("https://image.tmdb.org/t/p/w780/bg987.jpg")
        );
        for bad in ["", "abc.jpg", "/../etc/passwd", "/a//b.jpg", "/a?x=1"] {
            assert!(tmdb_image_url(bad, "w500").is_none(), "{bad}");
        }
    }

    #[test]
    fn request_response_and_media_detail_decode_enrichment_fields() {
        let raw_request = br#"{
            "id": 332,
            "status": 2,
            "type": "movie",
            "requestedBy": {
                "displayName": "   ",
                "jellyfinUsername": "krishi",
                "username": "fallback"
            },
            "media": {
                "id": 99,
                "tmdbId": 693134,
                "mediaType": "movie",
                "status": 3
            },
            "createdAt": "2026-12-26T12:00:00.000Z"
        }"#;
        let req: SeerrRequestResponse = decode(raw_request).expect("valid request json");
        assert_eq!(req.id, 332);
        assert_eq!(req.media_kind(), Some("movie"));
        assert_eq!(
            req.requested_by.as_ref().and_then(|u| u.label()),
            Some("krishi")
        );
        assert_eq!(req.media.as_ref().and_then(|m| m.tmdb_id), Some(693134));
        assert!(req.poster_url().is_none());

        let raw_detail = br#"{
            "name": "Dune: Part Three",
            "firstAirDate": "2026-12-18",
            "posterPath": "/dune3.jpg",
            "backdropPath": "/dune3-bg.jpg",
            "overview": "Return to Arrakis."
        }"#;
        let detail: super::SeerrMediaDetail = decode(raw_detail).expect("valid detail json");
        assert_eq!(detail.display_title(), Some("Dune: Part Three"));
        assert_eq!(detail.year(), Some("2026"));
        assert_eq!(detail.poster_path.as_deref(), Some("/dune3.jpg"));
        assert_eq!(detail.backdrop_path.as_deref(), Some("/dune3-bg.jpg"));
        assert_eq!(detail.overview.as_deref(), Some("Return to Arrakis."));
    }
}
