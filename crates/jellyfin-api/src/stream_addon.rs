//! External stream addon protocol client (manifest and stream lookups).
//!
//! Security rules match the rest of `jellyfin-api`:
//! - Addon base URLs often embed user config or tokens in the path, so
//!   [`StreamAddonConfig`] holds the URL in [`Zeroizing<String>`] and redacts
//!   it in [`fmt::Debug`].
//! - Plain HTTP to non-loopback hosts is refused unless opted in explicitly via
//!   [`StreamAddonConfig::with_insecure_remote_http`].
//! - Redirects and ambient proxies are disabled; responses are size-bounded.
//! - Errors never carry URLs, query parameters, tokens, or raw response bodies.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Deserializer};
use thiserror::Error;
use zeroize::Zeroizing;

/// Upper bound on JSON payloads read from a stream addon.
pub const MAX_STREAM_ADDON_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on returned streams kept from one addon response.
pub const MAX_STREAM_ADDON_STREAMS: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Typed errors returned by [`StreamAddonClient`]. Never contains secret URLs
/// or response text.
#[derive(Debug, Error)]
pub enum StreamAddonError {
    #[error("invalid stream addon URL")]
    InvalidBaseUrl,
    #[error("plain HTTP to a remote stream addon is refused")]
    InsecureRemoteHttp,
    #[error("invalid IMDb media ID")]
    InvalidMediaId,
    #[error("failed to build HTTP client")]
    ClientBuild,
    #[error("Stream addon request failed")]
    Transport,
    #[error("Stream addon returned HTTP {0}")]
    HttpStatus(u16),
    #[error("Stream addon response exceeded size limit")]
    ResponseTooLarge,
    #[error("Stream addon returned invalid JSON")]
    Decode,
}

/// Validated configuration for one user-configured stream addon.
///
/// The base URL is held in [`Zeroizing<String>`] because many stream addons
/// encode user tokens or debrid keys inside the URL path.
#[derive(Clone)]
pub struct StreamAddonConfig {
    base_url: Zeroizing<String>,
    allow_insecure_remote_http: bool,
}

impl fmt::Debug for StreamAddonConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddonConfig")
            .field("base_url", &"<redacted>")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

impl StreamAddonConfig {
    /// Create a new config refusing plain HTTP to non-loopback hosts.
    pub fn new(raw_url: &str) -> Result<Self, StreamAddonError> {
        Self::build(raw_url, false)
    }

    /// Explicitly permit plain HTTP to a non-loopback host (e.g. a LAN addon).
    pub fn with_insecure_remote_http(raw_url: &str) -> Result<Self, StreamAddonError> {
        Self::build(raw_url, true)
    }

    fn build(raw_url: &str, allow_insecure_remote_http: bool) -> Result<Self, StreamAddonError> {
        let trimmed = raw_url.trim();
        let trimmed = trimmed.strip_suffix("/manifest.json").unwrap_or(trimmed);
        let trimmed = trimmed.trim_end_matches('/');
        let parsed = Url::parse(trimmed).map_err(|_| StreamAddonError::InvalidBaseUrl)?;
        match parsed.scheme() {
            "https" => {}
            "http" => {
                if !allow_insecure_remote_http
                    && !parsed.host_str().is_some_and(crate::is_local_host)
                {
                    return Err(StreamAddonError::InsecureRemoteHttp);
                }
            }
            _ => return Err(StreamAddonError::InvalidBaseUrl),
        }
        if parsed.host_str().is_none() || parsed.fragment().is_some() || parsed.query().is_some() {
            return Err(StreamAddonError::InvalidBaseUrl);
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(StreamAddonError::InvalidBaseUrl);
        }
        Ok(Self {
            base_url: Zeroizing::new(trimmed.to_owned()),
            allow_insecure_remote_http,
        })
    }

    /// Build a typed endpoint URL beneath this addon's base URL.
    fn endpoint(&self, segments: &[&str]) -> Result<Url, StreamAddonError> {
        let mut url = Url::parse(&self.base_url).map_err(|_| StreamAddonError::InvalidBaseUrl)?;
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|()| StreamAddonError::InvalidBaseUrl)?;
            for seg in segments {
                path.push(seg);
            }
        }
        Ok(url)
    }
}

/// Optional addon manifest metadata (`GET /manifest.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamAddonManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub types: Vec<String>,
}

fn deserialize_zeroizing_option_string<'de, D>(
    deserializer: D,
) -> Result<Option<Zeroizing<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(|opt| opt.map(Zeroizing::new))
}

fn deserialize_zeroizing_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, Zeroizing<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    BTreeMap::<String, String>::deserialize(deserializer).map(|map| {
        map.into_iter()
            .map(|(k, v)| (k, Zeroizing::new(v)))
            .collect()
    })
}

/// Optional proxy header hints returned by an addon for HTTP streams.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct StreamAddonProxyHeaders {
    #[serde(deserialize_with = "deserialize_zeroizing_map")]
    pub request: BTreeMap<String, Zeroizing<String>>,
    #[serde(deserialize_with = "deserialize_zeroizing_map")]
    pub response: BTreeMap<String, Zeroizing<String>>,
}

impl fmt::Debug for StreamAddonProxyHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddonProxyHeaders")
            .field("request_count", &self.request.len())
            .field("response_count", &self.response.len())
            .finish()
    }
}

/// Optional playback behavior hints for one stream entry.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamAddonBehaviorHints {
    pub not_web_ready: bool,
    pub filename: Option<String>,
    pub video_size: Option<u64>,
    pub binge_group: Option<String>,
    pub proxy_headers: Option<StreamAddonProxyHeaders>,
}

impl fmt::Debug for StreamAddonBehaviorHints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddonBehaviorHints")
            .field("not_web_ready", &self.not_web_ready)
            .field("has_filename", &self.filename.is_some())
            .field("video_size", &self.video_size)
            .field("has_binge_group", &self.binge_group.is_some())
            .field("proxy_headers", &self.proxy_headers)
            .finish()
    }
}

/// One stream option returned by a stream addon.
///
/// May provide a direct HTTP/HTTPS `url` (ready for `playback-relay` ->
/// `libmpv`) or a raw torrent `info_hash` (for an optional torrent helper).
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamAddonStream {
    pub name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(deserialize_with = "deserialize_zeroizing_option_string")]
    pub url: Option<Zeroizing<String>>,
    #[serde(deserialize_with = "deserialize_zeroizing_option_string")]
    pub info_hash: Option<Zeroizing<String>>,
    pub file_idx: Option<u32>,
    pub behavior_hints: Option<StreamAddonBehaviorHints>,
}

impl fmt::Debug for StreamAddonStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddonStream")
            .field("name", &self.name)
            .field("has_url", &self.url.is_some())
            .field("has_info_hash", &self.info_hash.is_some())
            .field("file_idx", &self.file_idx)
            .finish()
    }
}

impl StreamAddonStream {
    /// Returns `true` when this stream carries a direct HTTP/HTTPS URL.
    pub fn is_direct_http(&self) -> bool {
        self.url
            .as_deref()
            .and_then(|raw| Url::parse(raw.as_str()).ok())
            .is_some_and(|u| matches!(u.scheme(), "https" | "http"))
    }

    /// Returns `true` when this stream carries a BitTorrent info hash.
    pub fn is_torrent(&self) -> bool {
        self.info_hash
            .as_deref()
            .is_some_and(|hash| !hash.trim().is_empty())
    }

    /// Short user-facing label combining `name` and the first line of
    /// `title`/`description`.
    pub fn display_label(&self) -> String {
        let name = self.name.as_deref().unwrap_or("").trim();
        let detail = self
            .title
            .as_deref()
            .or(self.description.as_deref())
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim();
        match (name.is_empty(), detail.is_empty()) {
            (false, false) => format!("{name} \u{00b7} {detail}"),
            (false, true) => name.to_owned(),
            (true, false) => detail.to_owned(),
            (true, true) => "Stream".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct StreamAddonStreamEnvelope {
    streams: Vec<StreamAddonStream>,
}

/// Read-only HTTP client for a external stream addon.
#[derive(Clone)]
pub struct StreamAddonClient {
    config: StreamAddonConfig,
    http: reqwest::Client,
}

impl fmt::Debug for StreamAddonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddonClient")
            .field("config", &self.config)
            .finish()
    }
}

impl StreamAddonClient {
    pub fn new(config: StreamAddonConfig) -> Result<Self, StreamAddonError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| StreamAddonError::ClientBuild)?;
        Ok(Self { config, http })
    }

    /// Fetch `{base}/manifest.json`.
    pub async fn fetch_manifest(&self) -> Result<StreamAddonManifest, StreamAddonError> {
        let url = self.config.endpoint(&["manifest.json"])?;
        self.get_json(url).await
    }

    /// Fetch `{base}/stream/movie/{imdb_id}.json`.
    pub async fn fetch_movie_streams(
        &self,
        imdb_id: &str,
    ) -> Result<Vec<StreamAddonStream>, StreamAddonError> {
        let id = validate_imdb_id(imdb_id)?;
        let leaf = format!("{id}.json");
        let url = self.config.endpoint(&["stream", "movie", &leaf])?;
        let mut envelope: StreamAddonStreamEnvelope = self.get_json(url).await?;
        envelope.streams.truncate(MAX_STREAM_ADDON_STREAMS);
        Ok(envelope.streams)
    }

    /// Fetch `{base}/stream/series/{imdb_id}:{season}:{episode}.json`.
    pub async fn fetch_series_streams(
        &self,
        imdb_id: &str,
        season: u32,
        episode: u32,
    ) -> Result<Vec<StreamAddonStream>, StreamAddonError> {
        let id = validate_imdb_id(imdb_id)?;
        let leaf = format!("{id}:{season}:{episode}.json");
        let url = self.config.endpoint(&["stream", "series", &leaf])?;
        let mut envelope: StreamAddonStreamEnvelope = self.get_json(url).await?;
        envelope.streams.truncate(MAX_STREAM_ADDON_STREAMS);
        Ok(envelope.streams)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        url: Url,
    ) -> Result<T, StreamAddonError> {
        let mut response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| StreamAddonError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(StreamAddonError::HttpStatus(status.as_u16()));
        }
        if let Some(len) = response.content_length()
            && len as usize > MAX_STREAM_ADDON_RESPONSE_BYTES
        {
            return Err(StreamAddonError::ResponseTooLarge);
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| StreamAddonError::Transport)?
        {
            if body.len().saturating_add(chunk.len()) > MAX_STREAM_ADDON_RESPONSE_BYTES {
                return Err(StreamAddonError::ResponseTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| StreamAddonError::Decode)
    }
}

fn validate_imdb_id(raw: &str) -> Result<&str, StreamAddonError> {
    let id = raw.trim();
    if id.len() < 3
        || id.len() > 24
        || !id.starts_with("tt")
        || !id[2..].bytes().all(|b| b.is_ascii_digit())
    {
        return Err(StreamAddonError::InvalidMediaId);
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock(status: u16, body: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0_u8; 2048];
            let _ = stream.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        });
        (format!("http://{addr}"), task)
    }

    #[test]
    fn config_redacts_url_and_strips_manifest_suffix() {
        let cfg = StreamAddonConfig::new("https://addon.example.com/secret-token/manifest.json")
            .expect("valid https config");
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains("secret-token"));
        assert!(!dbg.contains("addon.example.com"));
        let ep = cfg.endpoint(&["manifest.json"]).expect("endpoint");
        assert_eq!(
            ep.as_str(),
            "https://addon.example.com/secret-token/manifest.json"
        );
    }

    #[test]
    fn config_refuses_remote_plain_http_without_opt_in() {
        assert!(matches!(
            StreamAddonConfig::new("http://203.0.113.10:7000/manifest.json"),
            Err(StreamAddonError::InsecureRemoteHttp)
        ));
        assert!(StreamAddonConfig::with_insecure_remote_http("http://203.0.113.10:7000").is_ok());
        assert!(StreamAddonConfig::new("http://127.0.0.1:7000/manifest.json").is_ok());
    }

    #[test]
    fn config_rejects_query_fragment_and_userinfo() {
        for bad in [
            "https://user:pass@addon.example.com",
            "https://addon.example.com?token=abc",
            "https://addon.example.com#frag",
            "ftp://addon.example.com",
        ] {
            assert!(StreamAddonConfig::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stream_debug_redacts_url_and_info_hash() {
        let stream = StreamAddonStream {
            name: Some("Demo 4K".to_owned()),
            title: Some("Movie.2025.2160p\n18 GB".to_owned()),
            url: Some(Zeroizing::new(
                "https://cdn.example.com/super-secret-stream".to_owned(),
            )),
            info_hash: Some(Zeroizing::new("deadbeef01234567".to_owned())),
            ..StreamAddonStream::default()
        };
        let dbg = format!("{stream:?}");
        assert!(!dbg.contains("super-secret-stream"));
        assert!(!dbg.contains("deadbeef01234567"));
        assert!(stream.is_direct_http());
        assert!(stream.is_torrent());
        assert_eq!(stream.display_label(), "Demo 4K \u{00b7} Movie.2025.2160p");
    }

    #[test]
    fn imdb_id_validation() {
        assert_eq!(validate_imdb_id("tt1254207").expect("ok"), "tt1254207");
        for bad in ["", "12345", "tt", "tt12ab", "../tt12345"] {
            assert!(validate_imdb_id(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn fetches_manifest_and_movie_streams_from_loopback() {
        let (url, task) = spawn_mock(
            200,
            r#"{"id":"org.demo.addon","name":"Demo Addon","version":"1.0.0","types":["movie","series"],"extraField":true}"#,
        )
        .await;
        let client =
            StreamAddonClient::new(StreamAddonConfig::new(&url).expect("cfg")).expect("client");
        let manifest = client.fetch_manifest().await.expect("manifest");
        assert_eq!(manifest.id, "org.demo.addon");
        assert_eq!(manifest.types, vec!["movie", "series"]);
        task.abort();

        let (url2, task2) = spawn_mock(
            200,
            r#"{"streams":[{"name":"Direct 1080p","url":"https://cdn.example.com/video.mp4","behaviorHints":{"notWebReady":false,"videoSize":12345}},{"name":"P2P 4K","infoHash":"0123456789abcdef","fileIdx":0}]}"#,
        )
        .await;
        let client2 =
            StreamAddonClient::new(StreamAddonConfig::new(&url2).expect("cfg")).expect("client");
        let streams = client2
            .fetch_movie_streams("tt1254207")
            .await
            .expect("streams");
        assert_eq!(streams.len(), 2);
        assert!(streams[0].is_direct_http());
        assert!(!streams[1].is_direct_http());
        assert!(streams[1].is_torrent());
        task2.abort();
    }

    #[tokio::test]
    async fn fetches_series_streams_and_maps_http_errors() {
        let (url, task) = spawn_mock(
            200,
            r#"{"streams":[{"name":"Ep 1080p","url":"https://cdn.example.com/s01e02.mkv"}]}"#,
        )
        .await;
        let client =
            StreamAddonClient::new(StreamAddonConfig::new(&url).expect("cfg")).expect("client");
        let streams = client
            .fetch_series_streams("tt0903747", 1, 2)
            .await
            .expect("series streams");
        assert_eq!(streams.len(), 1);
        task.abort();

        let (err_url, err_task) = spawn_mock(503, r#"{"error":"down"}"#).await;
        let err_client =
            StreamAddonClient::new(StreamAddonConfig::new(&err_url).expect("cfg")).expect("client");
        assert!(matches!(
            err_client.fetch_manifest().await,
            Err(StreamAddonError::HttpStatus(503))
        ));
        err_task.abort();
    }

    #[test]
    fn nested_behavior_hints_and_proxy_headers_redact_debug() {
        let mut request = BTreeMap::new();
        request.insert(
            "Authorization".to_owned(),
            Zeroizing::new("Bearer top-secret".to_owned()),
        );
        let hints = StreamAddonBehaviorHints {
            not_web_ready: false,
            filename: Some("secret-release.mkv".to_owned()),
            video_size: Some(42),
            binge_group: Some("group-secret".to_owned()),
            proxy_headers: Some(StreamAddonProxyHeaders {
                request,
                response: BTreeMap::new(),
            }),
        };
        let formatted = format!("{hints:?}");
        assert!(!formatted.contains("top-secret"));
        assert!(!formatted.contains("secret-release.mkv"));
        assert!(!formatted.contains("group-secret"));
        assert!(formatted.contains("request_count: 1"));
    }
}
