//! Same-origin access to the Jetfin Jellyfin companion plugin.
//!
//! The plugin advertises whether Sonarr and Radarr are available through
//! Jellyfin (`GET /Jetfin/Services`) and proxies their `/api/v3` APIs under
//! `/Jetfin/Services/{sonarr|radarr}/api/v3/...`. Bridge requests reuse the
//! Jellyfin client's base path, TLS setup, extra headers, redirect policy and
//! `Authorization` metadata, and never carry an `X-Api-Key` header.

use std::{fmt, sync::Arc, time::Duration};

use reqwest::{
    Client as HttpClient, Method, RequestBuilder, Response, StatusCode,
    header::{self, HeaderValue},
};
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::{JellyfinClient, Session, SessionAuthorization};

/// Plugin capability protocol version understood by this client.
pub const SERVICE_BRIDGE_VERSION: u32 = 1;

/// Maximum JSON body accepted for the capability document.
pub const MAX_SERVICE_CAPABILITY_RESPONSE_BYTES: usize = 16 * 1024;

/// Short total timeout for the automatic capability probe. The probe runs off
/// the UI thread and must not make entering Requests or signing in wait long.
pub const SERVICE_CAPABILITY_TIMEOUT: Duration = Duration::from_secs(2);

/// Capability document returned by `GET /Jetfin/Services`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ServiceCapabilities {
    pub version: u32,
    pub sonarr: bool,
    pub radarr: bool,
}

impl ServiceCapabilities {
    /// Whether this client understands the advertised protocol version.
    pub fn supports_version(&self) -> bool {
        self.version == SERVICE_BRIDGE_VERSION
    }

    /// Whether the companion plugin can proxy Sonarr at the supported version.
    pub fn sonarr_available(&self) -> bool {
        self.supports_version() && self.sonarr
    }

    /// Whether the companion plugin can proxy Radarr at the supported version.
    pub fn radarr_available(&self) -> bool {
        self.supports_version() && self.radarr
    }
}

/// Typed failures from the companion capability request and bridge transport.
///
/// No variant carries a server URL, session token, header, or response body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ServiceBridgeError {
    #[error("invalid service bridge configuration")]
    InvalidConfiguration,
    #[error("could not initialize the service bridge HTTP client")]
    ClientInitialization,
    #[error("service bridge request failed")]
    Transport,
    #[error("could not connect to the Jellyfin server")]
    Unreachable,
    #[error("could not establish a verified TLS connection to the Jellyfin server")]
    Tls,
    #[error("service bridge request timed out")]
    Timeout,
    #[error("the server requires you to sign in again (HTTP 401)")]
    Unauthorized,
    #[error("the server denied access to the companion service bridge (HTTP 403)")]
    Forbidden,
    #[error("the companion service bridge returned HTTP {0}")]
    HttpStatus(u16),
    #[error("the companion service bridge returned an invalid response")]
    InvalidResponse,
    #[error("the companion service bridge response exceeded the size limit")]
    ResponseTooLarge,
}

fn transport_error(error: reqwest::Error) -> ServiceBridgeError {
    if error.is_timeout() {
        return ServiceBridgeError::Timeout;
    }
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let text = cause.to_string().to_ascii_lowercase();
        if ["tls", "ssl", "certificate", "handshake", "rustls"]
            .iter()
            .any(|marker| text.contains(marker))
        {
            return ServiceBridgeError::Tls;
        }
        source = cause.source();
    }
    if error.is_connect() {
        ServiceBridgeError::Unreachable
    } else {
        ServiceBridgeError::Transport
    }
}

/// Session-bound authentication for same-origin Radarr/Sonarr bridge clients.
///
/// It holds the Jellyfin client (and therefore its TLS material and HTTP
/// configuration) plus a redacted, zeroizing `Authorization` value. It never
/// stores or emits an API key.
#[derive(Clone)]
pub(crate) struct ServiceBridgeAuth {
    client: Arc<JellyfinClient>,
    authorization: Arc<SessionAuthorization>,
}

impl fmt::Debug for ServiceBridgeAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ServiceBridgeAuth")
            .field("client", &"[REDACTED]")
            .field("authorization", &"[REDACTED]")
            .finish()
    }
}

impl ServiceBridgeAuth {
    pub(crate) fn new(client: &JellyfinClient, session: &Session) -> Self {
        Self {
            client: Arc::new(client.clone()),
            authorization: Arc::new(client.session_authorization(session)),
        }
    }

    /// The same reqwest client Jellyfin uses, preserving TLS, mTLS, no-proxy
    /// and no-redirect configuration.
    pub(crate) fn http_client(&self) -> &HttpClient {
        &self.client.http
    }

    /// Base URL of one proxied service, below the configured Jellyfin path.
    pub(crate) fn service_base_url(&self, service: &str) -> Result<Url, ()> {
        let mut url = self.client.config.base_url.clone();
        let mut segments = url.path_segments_mut().map_err(|_| ())?;
        segments.pop_if_empty();
        segments.push("Jetfin");
        segments.push("Services");
        segments.push(service);
        drop(segments);
        Ok(url)
    }

    /// Attach Jellyfin session authorization and the client's configured
    /// headers. No API key header is ever added here.
    pub(crate) fn authenticate(&self, mut request: RequestBuilder) -> RequestBuilder {
        let value = self.authorization.header_value();
        let Ok(mut header_value) = HeaderValue::from_str(value) else {
            // Keep reqwest's invalid-header error instead of sending unauthenticated.
            return request.header(header::AUTHORIZATION, value);
        };
        header_value.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, header_value);
        request = request.header(header::ACCEPT, "application/json");
        for extra in &self.client.config.extra_request_headers {
            request = request.header(extra.name.clone(), extra.value.as_str());
        }
        request
    }
}

impl JellyfinClient {
    /// Ask the companion plugin which proxied services are available.
    ///
    /// Only administrators can call the server endpoint; non-admin sessions
    /// are refused locally without sending a request.
    pub async fn service_capabilities(
        &self,
        session: &Session,
    ) -> Result<ServiceCapabilities, ServiceBridgeError> {
        if !session.user.is_administrator() {
            return Err(ServiceBridgeError::Forbidden);
        }
        let url = self.endpoint(&["Jetfin", "Services"]);
        let request = self
            .add_metadata(
                self.http.request(Method::GET, url),
                Some(&session.access_token),
            )
            .timeout(SERVICE_CAPABILITY_TIMEOUT);
        let response = request.send().await.map_err(transport_error)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(ServiceBridgeError::Unauthorized);
        }
        if status == StatusCode::FORBIDDEN {
            return Err(ServiceBridgeError::Forbidden);
        }
        if !status.is_success() {
            return Err(ServiceBridgeError::HttpStatus(status.as_u16()));
        }
        decode_capabilities(response, MAX_SERVICE_CAPABILITY_RESPONSE_BYTES).await
    }

    /// Build a Radarr client that uses the same-origin companion proxy and
    /// this signed-in Jellyfin session instead of a local Radarr API key.
    pub fn radarr_service_bridge(
        &self,
        session: &Session,
    ) -> Result<crate::radarr::RadarrClient, crate::radarr::RadarrError> {
        crate::radarr::RadarrConfig::for_service_bridge(self, session)
            .and_then(crate::radarr::RadarrClient::new)
    }

    /// Build a Sonarr client that uses the same-origin companion proxy and
    /// this signed-in Jellyfin session instead of a local Sonarr API key.
    pub fn sonarr_service_bridge(
        &self,
        session: &Session,
    ) -> Result<crate::sonarr::SonarrClient, crate::sonarr::SonarrError> {
        crate::sonarr::SonarrConfig::for_service_bridge(self, session)
            .and_then(crate::sonarr::SonarrClient::new)
    }
}

async fn decode_capabilities(
    mut response: Response,
    limit: usize,
) -> Result<ServiceCapabilities, ServiceBridgeError> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(ServiceBridgeError::ResponseTooLarge);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(ServiceBridgeError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ServiceBridgeError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::radarr::{RadarrMovie, ToggleMonitoredRequest};
    use crate::{ClientConfig, UserDto};

    const SECRET_TOKEN: &str = "sentinel-session-token";
    const SECRET_API_KEY: &str = "sentinel-api-key";

    fn session(administrator: bool) -> Session {
        let user: UserDto = serde_json::from_value(json!({
            "Id": "user-1",
            "Name": "Fixture",
            "Policy": { "IsAdministrator": administrator }
        }))
        .expect("user fixture");
        Session {
            access_token: SECRET_TOKEN.to_owned(),
            user,
            server_id: None,
            session_info: None,
        }
    }

    fn client(base_url: &str) -> JellyfinClient {
        let config = ClientConfig::new(base_url, "Jetfin", "test", "device", "1")
            .expect("valid config")
            .with_extra_request_headers([
                crate::ExtraRequestHeader::new("X-Jetfin-Test", "kept").expect("extra header")
            ])
            .expect("extra header set");
        JellyfinClient::new(config).expect("client")
    }

    async fn capture_once(
        response: impl FnOnce(&[u8]) -> Vec<u8> + Send + 'static,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                let read = stream.read(&mut buffer).await.expect("read");
                if read == 0 {
                    break None;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    break Some(index + 4);
                }
            };
            if let Some(header_end) = header_end {
                let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while request.len() < header_end + content_length {
                    let read = stream.read(&mut buffer).await.expect("read body");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
            }
            let response = response(&request);
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
            request
        });
        (format!("http://{address}"), task)
    }

    fn raw_response(status: &str, content_type: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn request_text(request: &[u8]) -> String {
        String::from_utf8_lossy(request).into_owned()
    }

    fn assert_no_api_key(request: &str) {
        let lower = request.to_ascii_lowercase();
        assert!(!lower.contains("x-api-key"), "{request}");
        assert!(!lower.contains(SECRET_API_KEY), "{request}");
    }

    #[tokio::test]
    async fn capability_request_preserves_base_path_headers_and_session_auth() {
        let (base_url, task) = capture_once(|_| {
            raw_response(
                "200 OK",
                "application/json",
                r#"{"version":1,"sonarr":true,"radarr":true,"futureField":7}"#,
            )
        })
        .await;
        let client = client(&format!("{base_url}/jellyfin/"));
        let capabilities = client
            .service_capabilities(&session(true))
            .await
            .expect("capabilities");
        assert_eq!(capabilities.version, 1);
        assert!(capabilities.sonarr_available());
        assert!(capabilities.radarr_available());
        let request = request_text(&task.await.expect("fixture task"));
        assert!(
            request.starts_with("GET /jellyfin/Jetfin/Services HTTP/1.1\r\n"),
            "{request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: mediabrowser "), "{request}");
        assert!(
            lower.contains(&format!("token=\"{SECRET_TOKEN}\"")),
            "{request}"
        );
        assert!(lower.contains("accept: application/json"), "{request}");
        assert!(lower.contains("x-jetfin-test: kept"), "{request}");
        assert_no_api_key(&request);
    }

    #[tokio::test]
    async fn non_admin_capability_probe_is_refused_without_a_request() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let address = listener.local_addr().expect("address");
        let client = client(&format!("http://{address}"));
        let error = client
            .service_capabilities(&session(false))
            .await
            .expect_err("non-admin refused");
        assert_eq!(error, ServiceBridgeError::Forbidden);
        let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(
            accepted.is_err(),
            "no request should be sent for a non-admin"
        );
    }

    #[tokio::test]
    async fn capability_document_rejects_unknown_version_and_large_bodies() {
        let (base_url, task) = capture_once(|_| {
            raw_response(
                "200 OK",
                "application/json",
                r#"{"version":2,"sonarr":true,"radarr":true}"#,
            )
        })
        .await;
        let capabilities = client(&base_url)
            .service_capabilities(&session(true))
            .await
            .expect("valid JSON");
        assert!(!capabilities.supports_version());
        assert!(!capabilities.sonarr_available());
        assert!(!capabilities.radarr_available());
        task.await.expect("fixture task");

        let (base_url, task) = capture_once(|_| {
            raw_response(
                "200 OK",
                "application/json",
                &"x".repeat(MAX_SERVICE_CAPABILITY_RESPONSE_BYTES + 1),
            )
        })
        .await;
        let error = client(&base_url)
            .service_capabilities(&session(true))
            .await
            .expect_err("oversized response");
        assert_eq!(error, ServiceBridgeError::ResponseTooLarge);
        task.await.expect("fixture task");
    }

    #[tokio::test]
    async fn capability_probe_times_out_shortly() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let client = client(&format!("http://{address}"));
        let started = std::time::Instant::now();
        let error = client
            .service_capabilities(&session(true))
            .await
            .expect_err("stalled server times out");
        assert_eq!(error, ServiceBridgeError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(4));
        server.abort();
    }

    #[tokio::test]
    async fn radarr_bridge_preserves_path_query_method_body_and_never_sends_api_key() {
        let (base_url, task) = capture_once(|_| {
            raw_response(
                "200 OK",
                "application/json",
                r#"{"records":[],"totalRecords":0}"#,
            )
        })
        .await;
        let jellyfin = client(&format!("{base_url}/jf"));
        let session = session(true);
        let radarr = jellyfin
            .radarr_service_bridge(&session)
            .expect("bridge client");
        let payload = ToggleMonitoredRequest::new([42], true);
        let request = radarr
            .request(Method::PUT, &["movie", "editor"])
            .expect("bridge request")
            .query(&[("force", "true")])
            .json(&payload);
        let _: serde_json::Value = radarr.send_json(request).await.expect("decoded");
        let raw = request_text(&task.await.expect("fixture task"));
        assert!(
            raw.starts_with(
                "PUT /jf/Jetfin/Services/radarr/api/v3/movie/editor?force=true HTTP/1.1\r\n"
            ),
            "{raw}"
        );
        let lower = raw.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: mediabrowser") && lower.contains("token=\""),
            "{raw}"
        );
        assert!(lower.contains("accept: application/json"), "{raw}");
        assert!(lower.contains("x-jetfin-test: kept"), "{raw}");
        assert!(lower.contains("content-type: application/json"), "{raw}");
        assert!(raw.contains("\"movieIds\":[42]"), "{raw}");
        assert!(raw.contains("\"monitored\":true"), "{raw}");
        assert!(!raw.contains(SECRET_API_KEY), "{raw}");
        assert_no_api_key(&raw);
    }

    #[tokio::test]
    async fn sonarr_bridge_preserves_base_path_and_session_auth_without_api_key() {
        let (base_url, task) =
            capture_once(|_| raw_response("200 OK", "application/json", "[]")).await;
        let jellyfin = client(&format!("{base_url}/jellyfin"));
        let session = session(true);
        let sonarr = jellyfin
            .sonarr_service_bridge(&session)
            .expect("bridge client");
        let series = sonarr.series().await.expect("empty series");
        assert!(series.is_empty());
        let raw = request_text(&task.await.expect("fixture task"));
        assert!(
            raw.starts_with("GET /jellyfin/Jetfin/Services/sonarr/api/v3/series HTTP/1.1\r\n"),
            "{raw}"
        );
        let lower = raw.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: mediabrowser") && lower.contains("token=\""),
            "{raw}"
        );
        assert!(lower.contains("x-jetfin-test: kept"), "{raw}");
        assert!(!raw.contains(SECRET_API_KEY), "{raw}");
        assert_no_api_key(&raw);
    }

    #[tokio::test]
    async fn bridge_does_not_follow_redirects() {
        let (base_url, task) = capture_once(|_| {
            b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec()
        })
        .await;
        let jellyfin = client(&base_url);
        let session = session(true);
        let radarr = jellyfin
            .radarr_service_bridge(&session)
            .expect("bridge client");
        let request = radarr.request(Method::GET, &["movie"]).expect("request");
        let error = radarr
            .send_json::<Vec<RadarrMovie>>(request)
            .await
            .expect_err("redirect refused");
        assert_eq!(error, crate::radarr::RadarrError::HttpStatus(307));
        task.await.expect("fixture task");
    }

    #[tokio::test]
    async fn bridge_debug_redacts_session_token_and_url() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let address = listener.local_addr().expect("address");
        let jellyfin = client(&format!("http://{address}/private-path"));
        let radarr = jellyfin
            .radarr_service_bridge(&session(true))
            .expect("bridge client");
        let debug = format!("{radarr:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(SECRET_TOKEN));
        assert!(!debug.contains("private-path"));
        assert!(!debug.contains("127.0.0.1"));
    }
}
